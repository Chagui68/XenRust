//! One dispatcher for every waitable kernel object, as in the NT kernel the Xbox 360 runs: each
//! object is a guest `DISPATCHER_HEADER` (type byte at +0, signal state at +4), handles point at
//! those headers, and every signal and wait happens under one lock. `Ke*` calls on pointers and
//! `Nt*` calls on handles therefore see the same objects.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use xenrust_cpu::GuestMemory;

use crate::objects::status;

/// `DISPATCHER_HEADER.type` values.
pub mod kind {
    pub const NOTIFICATION_EVENT: u8 = 0;
    pub const SYNCHRONIZATION_EVENT: u8 = 1;
    pub const MUTANT: u8 = 2;
    pub const SEMAPHORE: u8 = 5;
    pub const THREAD: u8 = 6;
    pub const NOTIFICATION_TIMER: u8 = 8;
    pub const SYNCHRONIZATION_TIMER: u8 = 9;
}

#[derive(Default)]
struct Waiters {
    /// Blocked threads, longest wait first.
    waiters: Vec<Waiter>,
    next_waiter: u64,
    /// What threads queue for each other's alertable waits, by KTHREAD: a routine and its three
    /// arguments (`NtQueueApcThread`).
    calls: HashMap<u32, VecDeque<[u32; 4]>>,
}

struct Waiter {
    id: u64,
    objs: Vec<u32>,
    wait_all: bool,
    thread: u32,
    /// What a signal gave it: the wait is over even if the object is cleared before the thread
    /// wakes, as in the NT kernel. XAudio's shutdown sets an event and clears it at once.
    taken: Option<u32>,
    /// Its own, so that a signal wakes only the threads it gives something: games signal tens of
    /// thousands of times a second while some 30 threads sleep.
    wake: Arc<Condvar>,
}

#[derive(Default)]
pub struct Dispatcher {
    lock: Mutex<Waiters>,
}

/// Whether `XENRUST_WAIT_REPORT` asks for endless waits to be reported.
pub fn wait_report() -> bool {
    static REPORT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *REPORT.get_or_init(|| std::env::var_os("XENRUST_WAIT_REPORT").is_some())
}

/// Where the calling guest thread is, for a report: LR, r31 and the return addresses up its stack.
pub fn guest_chain(mem: &GuestMemory) -> String {
    let ctx = crate::runtime::current_guest_ctx();
    if ctx.is_null() {
        return String::new();
    }
    // SAFETY: the calling thread's own guest context, alive while it runs guest code.
    let (lr, r31, mut sp) = unsafe { ((*ctx).lr as u32, (*ctx).r[31] as u32, (*ctx).r[1] as u32) };
    let mut out = format!("LR=0x{lr:08X} r31=0x{r31:08X} chain");
    for _ in 0..8 {
        let next = mem.read_be_u32(sp);
        if sp == 0 || next <= sp || next - sp > 0x10_0000 {
            break;
        }
        out += &format!(" {:08X}", mem.read_be_u32(next - 8));
        sp = next;
    }
    out
}

impl Dispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    fn notify_obj(&self, blocked: &mut Waiters, mem: &GuestMemory, obj: u32) {
        for w in &mut blocked.waiters {
            if w.taken.is_none() && w.objs.contains(&obj) {
                w.taken = take(mem, &w.objs, w.wait_all, w.thread);
                if w.taken.is_some() {
                    w.wake.notify_one();
                }
            }
        }
    }

    /// Writes a fresh header: type, signal state, and an empty wait list pointing at itself.
    pub fn init(&self, mem: &GuestMemory, obj: u32, kind: u8, signal: i32) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        write_header(mem, obj, kind, signal);
        self.notify_obj(&mut g, mem, obj);
    }

    pub fn init_semaphore(&self, mem: &GuestMemory, obj: u32, count: i32, limit: i32) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        write_header(mem, obj, kind::SEMAPHORE, count);
        mem.write_be_u32(obj + SEMAPHORE_LIMIT, limit as u32);
        self.notify_obj(&mut g, mem, obj);
    }

    /// `owner` 0 leaves the mutant free (signal 1); otherwise that thread holds it once.
    pub fn init_mutant(&self, mem: &GuestMemory, obj: u32, owner: u32) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        write_header(mem, obj, kind::MUTANT, if owner == 0 { 1 } else { 0 });
        mem.write_be_u32(obj + MUTANT_OWNER, owner);
        self.notify_obj(&mut g, mem, obj);
    }

    /// Signals the object and returns its previous signal state.
    pub fn set(&self, mem: &GuestMemory, obj: u32) -> i32 {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let prev = signal(mem, obj);
        set_signal(mem, obj, 1);
        self.notify_obj(&mut g, mem, obj);
        prev
    }

    pub fn reset(&self, mem: &GuestMemory, obj: u32) -> i32 {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let prev = signal(mem, obj);
        set_signal(mem, obj, 0);
        prev
    }

    /// Adds `count`, capped at the semaphore's limit; returns the previous count.
    pub fn release_semaphore(&self, mem: &GuestMemory, obj: u32, count: i32) -> i32 {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let prev = signal(mem, obj);
        let limit = mem.read_be_u32(obj + SEMAPHORE_LIMIT) as i32;
        let next = prev.saturating_add(count);
        set_signal(mem, obj, if limit > 0 { next.min(limit) } else { next });
        self.notify_obj(&mut g, mem, obj);
        prev
    }

    /// Drops one hold if `thread` owns the mutant; returns the previous signal state.
    pub fn release_mutant(&self, mem: &GuestMemory, obj: u32, thread: u32) -> i32 {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let prev = signal(mem, obj);
        if mem.read_be_u32(obj + MUTANT_OWNER) == thread && prev < 1 {
            set_signal(mem, obj, prev + 1);
            if prev + 1 == 1 {
                mem.write_be_u32(obj + MUTANT_OWNER, 0);
            }
            self.notify_obj(&mut g, mem, obj);
        }
        prev
    }

    /// Waits until one object (`wait_all` false) or every object is signaled, consuming what
    /// it takes. Returns the index of the object taken, `SUCCESS` for wait-all, or `TIMEOUT`.
    pub fn wait(
        &self,
        mem: &GuestMemory,
        objs: &[u32],
        wait_all: bool,
        thread: u32,
        timeout: Option<Duration>,
    ) -> u32 {
        self.wait_or_call(mem, objs, wait_all, thread, timeout, false)
    }

    /// Queues a call, its routine and three arguments, for the alertable waits of `thread`.
    pub fn queue_call(&self, thread: u32, call: [u32; 4]) {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        g.calls.entry(thread).or_default().push_back(call);
        for w in g.waiters.iter().filter(|w| w.thread == thread) {
            w.wake.notify_one();
        }
    }

    /// The next call queued for `thread`.
    pub fn take_call(&self, thread: u32) -> Option<[u32; 4]> {
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        g.calls.get_mut(&thread)?.pop_front()
    }

    /// [`Self::wait`], ended by a call queued for `thread` too if it is `alertable`: `USER_APC`,
    /// and the call is still to be taken. Without objects it is a sleep.
    pub fn wait_or_call(
        &self,
        mem: &GuestMemory,
        objs: &[u32],
        wait_all: bool,
        thread: u32,
        timeout: Option<Duration>,
        alertable: bool,
    ) -> u32 {
        // XENRUST_WAIT_REPORT: an endless wait says, once, who waits on what (finds deadlocks).
        if timeout.is_none() && wait_report() {
            let first = Some(Duration::from_secs(5));
            let r = self.wait_or_call(mem, objs, wait_all, thread, first, alertable);
            if r != status::TIMEOUT {
                return r;
            }
            let ctx = crate::runtime::current_guest_ctx();
            let kinds: Vec<String> = objs
                .iter()
                .map(|&o| format!("{o:08X}(type {})", mem.read_u8(o)))
                .collect();
            eprintln!(
                "[wait] {} waits >5 s on {kinds:?} (all={wait_all}), {}",
                std::thread::current().name().unwrap_or("?"),
                guest_chain(mem)
            );
            // XENRUST_WAIT_DUMP=r30:120,40F34E90:40,@r1+54:60 — words at a register of the waiter
            // (plus an offset), an address, or (`@`) the pointer stored there.
            for spec in std::env::var("XENRUST_WAIT_DUMP")
                .unwrap_or_default()
                .split(',')
            {
                let Some((at, len)) = spec.split_once(':') else {
                    continue;
                };
                let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok();
                let (deref, place) = at.strip_prefix('@').map_or((false, at), |p| (true, p));
                let (place, off) = place.split_once('+').unwrap_or((place, "0"));
                let base = match place
                    .strip_prefix('r')
                    .and_then(|n| n.parse::<usize>().ok())
                {
                    // SAFETY: as above.
                    Some(n) if n < 32 && !ctx.is_null() => unsafe { (*ctx).r[n] as u32 },
                    _ => hex(place).unwrap_or(0),
                }
                .wrapping_add(hex(off).unwrap_or(0));
                let base = match deref {
                    true if mem.is_committed(base) => mem.read_be_u32(base),
                    true => 0,
                    false => base,
                };
                let words: Vec<String> = (0..hex(len).unwrap_or(0) / 4)
                    .map(|i| base.wrapping_add(i * 4))
                    .take_while(|&a| mem.is_committed(a))
                    .map(|a| format!("{:08X}", mem.read_be_u32(a)))
                    .collect();
                eprintln!("[wait]   {at}={base:08X}: {}", words.join(" "));
            }
        }
        let deadline = timeout.and_then(|t| Instant::now().checked_add(t));
        let mut g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut me: Option<(u64, Arc<Condvar>)> = None;
        loop {
            let place =
                (me.as_ref()).and_then(|(id, _)| g.waiters.iter().position(|w| w.id == *id));
            // Guest code may also flip a header in memory without calling us, so look again and
            // never sleep long.
            let over = (place.and_then(|i| g.waiters[i].taken))
                .or_else(|| take(mem, objs, wait_all, thread))
                .or_else(|| {
                    let called = alertable && g.calls.get(&thread).is_some_and(|c| !c.is_empty());
                    called.then_some(status::USER_APC)
                })
                .or_else(|| {
                    deadline
                        .is_some_and(|d| Instant::now() >= d)
                        .then_some(status::TIMEOUT)
                });
            if let Some(result) = over {
                if let Some(i) = place {
                    g.waiters.remove(i);
                }
                return result;
            }
            let (_, wake) = me.get_or_insert_with(|| {
                let (id, wake) = (g.next_waiter, Arc::new(Condvar::new()));
                g.next_waiter += 1;
                g.waiters.push(Waiter {
                    id,
                    objs: objs.to_vec(),
                    wait_all,
                    thread,
                    taken: None,
                    wake: wake.clone(),
                });
                (id, wake)
            });
            let slice = deadline.map_or(POLL, |d| {
                d.saturating_duration_since(Instant::now()).min(POLL)
            });
            g = wake
                .wait_timeout(g, slice)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

const SIGNAL_STATE: u32 = 4;
const WAIT_LIST: u32 = 8;
const SEMAPHORE_LIMIT: u32 = 0x10;
const MUTANT_OWNER: u32 = 0x18;
const POLL: Duration = Duration::from_millis(10);

pub(crate) fn write_header(mem: &GuestMemory, obj: u32, kind: u8, signal: i32) {
    mem.write_u8(obj, kind);
    set_signal(mem, obj, signal);
    mem.write_be_u32(obj + WAIT_LIST, obj + WAIT_LIST);
    mem.write_be_u32(obj + WAIT_LIST + 4, obj + WAIT_LIST);
}

fn signal(mem: &GuestMemory, obj: u32) -> i32 {
    mem.read_be_u32(obj + SIGNAL_STATE) as i32
}

fn set_signal(mem: &GuestMemory, obj: u32, v: i32) {
    mem.write_be_u32(obj + SIGNAL_STATE, v as u32);
}

/// Null or unmapped objects count as signaled so a bad pointer cannot hang a thread forever.
fn is_signaled(mem: &GuestMemory, obj: u32, thread: u32) -> bool {
    if obj == 0 || !mem.is_committed(obj) {
        return true;
    }
    let s = signal(mem, obj);
    match mem.read_u8(obj) {
        kind::MUTANT => s > 0 || mem.read_be_u32(obj + MUTANT_OWNER) == thread,
        _ => s > 0,
    }
}

/// Ends a wait if its objects allow it now, consuming what it takes.
fn take(mem: &GuestMemory, objs: &[u32], wait_all: bool, thread: u32) -> Option<u32> {
    if wait_all {
        if !objs.iter().all(|&o| is_signaled(mem, o, thread)) {
            return None;
        }
        objs.iter().for_each(|&o| consume(mem, o, thread));
        return Some(status::SUCCESS);
    }
    let i = objs.iter().position(|&o| is_signaled(mem, o, thread))?;
    consume(mem, objs[i], thread);
    Some(i as u32)
}

fn consume(mem: &GuestMemory, obj: u32, thread: u32) {
    if obj == 0 || !mem.is_committed(obj) {
        return;
    }
    match mem.read_u8(obj) {
        kind::SYNCHRONIZATION_EVENT | kind::SYNCHRONIZATION_TIMER => set_signal(mem, obj, 0),
        kind::SEMAPHORE => set_signal(mem, obj, signal(mem, obj) - 1),
        kind::MUTANT => {
            set_signal(mem, obj, signal(mem, obj) - 1);
            mem.write_be_u32(obj + MUTANT_OWNER, thread);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const NOW: Option<Duration> = Some(Duration::ZERO);

    fn objects(n: usize) -> (Arc<GuestMemory>, Vec<u32>) {
        let mem = GuestMemory::new().expect("guest memory");
        let objs = (0..n)
            .map(|_| mem.alloc_system(0x20, 16).expect("object"))
            .collect();
        (Arc::new(mem), objs)
    }

    #[test]
    fn wait_any_returns_the_index_of_the_signaled_object() {
        let (mem, o) = objects(2);
        let d = Dispatcher::new();
        d.init(&mem, o[0], kind::NOTIFICATION_EVENT, 0);
        d.init(&mem, o[1], kind::NOTIFICATION_EVENT, 0);
        assert_eq!(d.wait(&mem, &o, false, 1, NOW), status::TIMEOUT);
        d.set(&mem, o[1]);
        assert_eq!(d.wait(&mem, &o, false, 1, NOW), 1);
    }

    #[test]
    fn a_waiter_gets_the_signal_even_if_it_is_taken_back_at_once() {
        // XAudio's shutdown: KeSetEvent, then the guest clears the header itself.
        let (mem, o) = objects(1);
        let d = Arc::new(Dispatcher::new());
        for kind in [kind::NOTIFICATION_EVENT, kind::SYNCHRONIZATION_EVENT] {
            d.init(&mem, o[0], kind, 0);
            let waiter = std::thread::spawn({
                let (mem, d, obj) = (mem.clone(), d.clone(), o[0]);
                move || d.wait(&mem, &[obj], false, 1, Some(Duration::from_secs(2)))
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            while d.lock.lock().unwrap().waiters.is_empty() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(
                !d.lock.lock().unwrap().waiters.is_empty(),
                "waiter registered for event type {kind}"
            );
            d.set(&mem, o[0]);
            mem.write_be_u32(o[0] + SIGNAL_STATE, 0);
            assert_eq!(waiter.join().expect("waiter"), 0, "event type {kind}");
        }
    }

    #[test]
    fn wait_all_needs_every_object() {
        let (mem, o) = objects(2);
        let d = Dispatcher::new();
        d.init(&mem, o[0], kind::SYNCHRONIZATION_EVENT, 1);
        d.init(&mem, o[1], kind::SYNCHRONIZATION_EVENT, 0);
        assert_eq!(d.wait(&mem, &o, true, 1, NOW), status::TIMEOUT);
        assert_eq!(
            d.wait(&mem, &o[..1], false, 1, NOW),
            0,
            "a failed wait-all consumed o[0]"
        );
        d.set(&mem, o[0]);
        d.set(&mem, o[1]);
        assert_eq!(d.wait(&mem, &o, true, 1, NOW), status::SUCCESS);
        assert_eq!(d.wait(&mem, &o[..1], false, 1, NOW), status::TIMEOUT);
    }

    #[test]
    fn a_synchronization_event_releases_one_wait_and_a_notification_event_all() {
        let (mem, o) = objects(2);
        let d = Dispatcher::new();
        d.init(&mem, o[0], kind::SYNCHRONIZATION_EVENT, 1);
        d.init(&mem, o[1], kind::NOTIFICATION_EVENT, 1);
        assert_eq!(d.wait(&mem, &o[..1], false, 1, NOW), 0);
        assert_eq!(d.wait(&mem, &o[..1], false, 1, NOW), status::TIMEOUT);
        assert_eq!(d.wait(&mem, &o[1..], false, 1, NOW), 0);
        assert_eq!(d.wait(&mem, &o[1..], false, 1, NOW), 0);
        assert_eq!(d.reset(&mem, o[1]), 1);
        assert_eq!(d.wait(&mem, &o[1..], false, 1, NOW), status::TIMEOUT);
    }

    #[test]
    fn a_mutant_is_recursive_for_its_owner_and_blocks_others() {
        let (mem, o) = objects(1);
        let d = Dispatcher::new();
        d.init_mutant(&mem, o[0], 0);
        assert_eq!(d.wait(&mem, &o, false, 7, NOW), 0);
        assert_eq!(d.wait(&mem, &o, false, 7, NOW), 0);
        assert_eq!(d.wait(&mem, &o, false, 8, NOW), status::TIMEOUT);
        d.release_mutant(&mem, o[0], 7);
        assert_eq!(d.wait(&mem, &o, false, 8, NOW), status::TIMEOUT);
        d.release_mutant(&mem, o[0], 7);
        assert_eq!(d.wait(&mem, &o, false, 8, NOW), 0);
    }

    #[test]
    fn a_semaphore_counts_down_and_stops_at_its_limit() {
        let (mem, o) = objects(1);
        let d = Dispatcher::new();
        d.init_semaphore(&mem, o[0], 1, 2);
        assert_eq!(d.release_semaphore(&mem, o[0], 5), 1);
        assert_eq!(d.wait(&mem, &o, false, 1, NOW), 0);
        assert_eq!(d.wait(&mem, &o, false, 1, NOW), 0);
        assert_eq!(d.wait(&mem, &o, false, 1, NOW), status::TIMEOUT);
    }

    #[test]
    fn an_infinite_wait_wakes_when_another_thread_signals() {
        let (mem, o) = objects(1);
        let d = Arc::new(Dispatcher::new());
        d.init(&mem, o[0], kind::SYNCHRONIZATION_EVENT, 0);
        let (d2, mem2, obj) = (Arc::clone(&d), Arc::clone(&mem), o[0]);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            d2.set(&mem2, obj);
        });
        assert_eq!(d.wait(&mem, &o, false, 1, None), 0);
        setter.join().unwrap();
    }

    #[test]
    fn a_signal_wakes_its_waiter_at_once() {
        // Not at its next look 10 ms later: two threads that take turns 200 times.
        let (mem, o) = objects(2);
        let d = Arc::new(Dispatcher::new());
        for &obj in &o {
            d.init(&mem, obj, kind::SYNCHRONIZATION_EVENT, 0);
        }
        let start = Instant::now();
        let other = std::thread::spawn({
            let (mem, d, o) = (mem.clone(), d.clone(), o.clone());
            move || {
                for _ in 0..200 {
                    d.wait(&mem, &o[..1], false, 1, None);
                    d.set(&mem, o[1]);
                }
            }
        });
        for _ in 0..200 {
            d.set(&mem, o[0]);
            d.wait(&mem, &o[1..], false, 2, None);
        }
        other.join().expect("the other thread");
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn single_and_multi_waiters_wake_on_their_own_objects() {
        let (mem, o) = objects(4);
        let d = Arc::new(Dispatcher::new());
        for &obj in &o {
            d.init(&mem, obj, kind::SYNCHRONIZATION_EVENT, 0);
        }
        let d1 = Arc::clone(&d);
        let m1 = Arc::clone(&mem);
        let o0 = o[0];
        let t1 = std::thread::spawn(move || d1.wait(&m1, &[o0], false, 1, None));

        let d2 = Arc::clone(&d);
        let m2 = Arc::clone(&mem);
        let pair = [o[1], o[2]];
        let t2 = std::thread::spawn(move || d2.wait(&m2, &pair, false, 2, None));

        std::thread::sleep(Duration::from_millis(15));
        d.set(&mem, o[2]);
        d.set(&mem, o[0]);
        assert_eq!(t1.join().unwrap(), 0);
        assert_eq!(t2.join().unwrap(), 1, "multi-waiter woke on o[2] (index 1)");
    }
}
