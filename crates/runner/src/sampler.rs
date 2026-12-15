//! A sampling profiler for the recompiled game: `XENRUST_SAMPLE_CPU=12-18` reads every thread's
//! instruction pointer once a millisecond between seconds 12 and 18 of the run, then prints the
//! guest functions that used the CPU, per thread.
//!
//! Every thread is sampled, waiting or not: a thread's share in game code is the share of time it
//! ran game code. "runtime" is the rest of this executable (kernel calls, the interpreter
//! fallback), "system" is other DLLs and the OS, mostly waits.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// Seconds `from-to` of `XENRUST_SAMPLE_CPU`.
fn window(spec: &str) -> Option<(u64, u64)> {
    let (a, b) = spec.split_once('-')?;
    let (a, b): (u64, u64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (a < b).then_some((a, b))
}

/// The guest function whose compiled code holds `rip`: the last one starting at or below it.
/// `starts` holds `(host address, guest address)` sorted by host address; game code ends at `end`.
fn guest_fn_at(starts: &[(usize, u32)], end: usize, rip: usize) -> Option<u32> {
    if rip >= end {
        return None;
    }
    let i = starts.partition_point(|&(host, _)| host <= rip);
    Some(starts.get(i.checked_sub(1)?)?.1)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    /// A guest function, by address.
    Guest(u32),
    /// An instruction outside the game's code.
    Host(usize),
}

/// Starts the sampler when `XENRUST_SAMPLE_CPU` asks for it. `fns` gives each guest function's
/// address and the address of its compiled code.
pub fn start(fns: impl Iterator<Item = (u32, usize)>) {
    let Some((from, to)) = std::env::var("XENRUST_SAMPLE_CPU")
        .ok()
        .as_deref()
        .and_then(window)
    else {
        return;
    };
    let mut starts: Vec<(usize, u32)> = fns.map(|(guest, host)| (host, guest)).collect();
    starts.sort_unstable();
    // shortcut: the last function is taken to end 64 KiB after its start; good enough to rank.
    let end = starts.last().map_or(0, |s| s.0 + 0x1_0000);
    let t0 = Instant::now();
    let _ = std::thread::Builder::new()
        .name("xenrust-sampler".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(from));
            let mut threads = win::Threads::default();
            let mut hits: HashMap<(u32, Place), u64> = HashMap::new();
            let mut round = 0u32;
            while t0.elapsed() < Duration::from_secs(to) {
                if round.is_multiple_of(100) {
                    threads.refresh();
                }
                round += 1;
                for (tid, rip) in threads.sample() {
                    let place =
                        guest_fn_at(&starts, end, rip).map_or(Place::Host(rip), Place::Guest);
                    *hits.entry((tid, place)).or_default() += 1;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let names = threads.names();
            println!("{}", report(&hits, &names, (from, to), &mut threads));
        });
}

/// Per thread, most time in game code first: the share of samples in game code, in this
/// executable's own code ("runtime") and elsewhere ("system"), then the hottest places.
fn report(
    hits: &HashMap<(u32, Place), u64>,
    names: &HashMap<u32, String>,
    w: (u64, u64),
    threads: &mut win::Threads,
) -> String {
    // (in game code, in this executable, name), with host places merged by symbol.
    let mut per_thread: HashMap<u32, HashMap<(u8, String), u64>> = HashMap::new();
    for (&(tid, place), &n) in hits {
        let key = match place {
            Place::Guest(f) => (0, format!("0x{f:08X}")),
            Place::Host(rip) if threads.in_exe(rip) => (1, threads.symbol(rip)),
            Place::Host(rip) => (2, threads.symbol(rip)),
        };
        *per_thread.entry(tid).or_default().entry(key).or_default() += n;
    }
    let share = |v: &HashMap<(u8, String), u64>, kind: u8| -> u64 {
        v.iter().filter(|e| e.0.0 == kind).map(|e| e.1).sum()
    };
    let mut rows: Vec<_> = per_thread.into_iter().collect();
    rows.sort_by_key(|(_, v)| std::cmp::Reverse(share(v, 0)));
    let mut out = format!("CPU samples, seconds {}-{}:", w.0, w.1);
    for (tid, v) in rows.into_iter().take(64) {
        let total = v.values().sum::<u64>().max(1);
        let pct = |n: u64| 100.0 * n as f64 / total as f64;
        let name = names.get(&tid).map_or("?", String::as_str);
        let _ = write!(
            out,
            "
  thread {tid} {name}: game {:.0}%, runtime {:.0}%, system {:.0}%",
            pct(share(&v, 0)),
            pct(share(&v, 1)),
            pct(share(&v, 2))
        );
        let mut top: Vec<_> = v.iter().collect();
        top.sort_by_key(|e| std::cmp::Reverse(*e.1));
        for ((kind, place), &n) in top.into_iter().take(12) {
            let kind = ["game", "runtime", "system"][usize::from(*kind)];
            let _ = write!(
                out,
                "
    {:5.1}% {kind} {place}",
                pct(n)
            );
        }
    }
    out
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        CONTEXT, CONTEXT_CONTROL_AMD64, GetThreadContext, SYMBOL_INFOW, SYMOPT_DEFERRED_LOADS,
        SYMOPT_UNDNAME, SymFromAddrW, SymInitializeW, SymSetOptions,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription,
        OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    /// Handles to this process's other threads.
    #[derive(Default)]
    pub struct Threads {
        open: HashMap<u32, HANDLE>,
        exe: Option<(usize, usize)>,
        symbols: bool,
    }

    // SAFETY: the handles are plain kernel handles, usable from any thread.
    unsafe impl Send for Threads {}

    impl Threads {
        /// Opens the threads started since the last call.
        pub fn refresh(&mut self) {
            // SAFETY: Toolhelp walks a snapshot this function owns and closes.
            unsafe {
                let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
                if snap == INVALID_HANDLE_VALUE {
                    return;
                }
                let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
                let mut e: THREADENTRY32 = std::mem::zeroed();
                e.dwSize = size_of::<THREADENTRY32>() as u32;
                let mut ok = Thread32First(snap, &mut e) != 0;
                while ok {
                    let tid = e.th32ThreadID;
                    if e.th32OwnerProcessID == pid && tid != me && !self.open.contains_key(&tid) {
                        let access = THREAD_SUSPEND_RESUME
                            | THREAD_GET_CONTEXT
                            | THREAD_QUERY_LIMITED_INFORMATION;
                        let h = OpenThread(access, 0, tid);
                        if !h.is_null() {
                            self.open.insert(tid, h);
                        }
                    }
                    ok = Thread32Next(snap, &mut e) != 0;
                }
                CloseHandle(snap);
            }
        }

        /// `(thread id, instruction pointer)` of each open thread.
        pub fn sample(&self) -> Vec<(u32, usize)> {
            let mut out = Vec::with_capacity(self.open.len());
            for (&tid, &h) in &self.open {
                // SAFETY: the thread is resumed before anything else happens, so a lock it holds
                // (the heap's included) never blocks this thread.
                let rip = unsafe {
                    if SuspendThread(h) == u32::MAX {
                        continue;
                    }
                    let mut c: CONTEXT = std::mem::zeroed();
                    c.ContextFlags = CONTEXT_CONTROL_AMD64;
                    let ok = GetThreadContext(h, &mut c) != 0;
                    ResumeThread(h);
                    ok.then_some(c.Rip as usize)
                };
                if let Some(rip) = rip {
                    out.push((tid, rip));
                }
            }
            out
        }

        /// Whether `rip` is in this executable's image.
        pub fn in_exe(&mut self, rip: usize) -> bool {
            let (base, size) = *self.exe.get_or_insert_with(|| {
                // SAFETY: the PE headers of the running image are mapped and well formed.
                unsafe {
                    let base = GetModuleHandleW(std::ptr::null()).cast::<u8>();
                    let pe = base.add(base.add(0x3C).cast::<u32>().read_unaligned() as usize);
                    // `OptionalHeader.SizeOfImage`: 24 bytes of file header, then offset 56.
                    let size = pe.add(24 + 56).cast::<u32>().read_unaligned();
                    (base as usize, size as usize)
                }
            });
            rip.wrapping_sub(base) < size
        }

        /// The symbol holding `rip`, from the executable's PDB or a DLL's exports.
        pub fn symbol(&mut self, rip: usize) -> String {
            #[repr(C)]
            struct Info {
                head: SYMBOL_INFOW,
                name: [u16; 255],
            }
            // SAFETY: dbghelp is used from this thread only; `Info` leaves room for the name.
            unsafe {
                if !self.symbols {
                    SymSetOptions(SYMOPT_UNDNAME | SYMOPT_DEFERRED_LOADS);
                    // The PDB sits next to the executable, which dbghelp does not search itself.
                    let dir: Vec<u16> = std::env::current_exe()
                        .ok()
                        .and_then(|e| Some(e.parent()?.as_os_str().encode_wide().collect()))
                        .unwrap_or_default();
                    let dir: Vec<u16> = dir.into_iter().chain([0]).collect();
                    SymInitializeW(GetCurrentProcess(), dir.as_ptr(), 1);
                    self.symbols = true;
                }
                let mut info: Info = std::mem::zeroed();
                info.head.SizeOfStruct = size_of::<SYMBOL_INFOW>() as u32;
                info.head.MaxNameLen = 256;
                let mut off = 0u64;
                if SymFromAddrW(GetCurrentProcess(), rip as u64, &mut off, &mut info.head) == 0 {
                    return format!("0x{rip:X}");
                }
                let p = std::ptr::addr_of!(info.head.Name).cast::<u16>();
                let len = (info.head.NameLen as usize).min(256);
                String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
            }
        }

        /// The name each thread was given.
        pub fn names(&self) -> HashMap<u32, String> {
            let mut out = HashMap::new();
            for (&tid, &h) in &self.open {
                // SAFETY: Windows allocates the description; it is read, then freed once.
                unsafe {
                    let mut p = std::ptr::null_mut();
                    if GetThreadDescription(h, &mut p) >= 0 && !p.is_null() {
                        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
                        out.insert(
                            tid,
                            String::from_utf16_lossy(std::slice::from_raw_parts(p, len)),
                        );
                        LocalFree(p.cast());
                    }
                }
            }
            out
        }
    }
}

#[cfg(not(windows))]
mod win {
    use std::collections::HashMap;

    /// No sampler outside Windows.
    #[derive(Default)]
    pub struct Threads;

    impl Threads {
        pub fn refresh(&mut self) {}
        pub fn sample(&self) -> Vec<(u32, usize)> {
            Vec::new()
        }
        pub fn in_exe(&mut self, _: usize) -> bool {
            false
        }
        pub fn names(&self) -> HashMap<u32, String> {
            HashMap::new()
        }
        pub fn symbol(&mut self, rip: usize) -> String {
            format!("0x{rip:X}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_belongs_to_the_function_starting_below_it() {
        let starts = [
            (0x1000, 0x8200_0000),
            (0x1100, 0x8200_0040),
            (0x1300, 0x8200_0100),
        ];
        assert_eq!(guest_fn_at(&starts, 0x1400, 0x0FFF), None);
        assert_eq!(guest_fn_at(&starts, 0x1400, 0x1000), Some(0x8200_0000));
        assert_eq!(guest_fn_at(&starts, 0x1400, 0x10FF), Some(0x8200_0000));
        assert_eq!(guest_fn_at(&starts, 0x1400, 0x1200), Some(0x8200_0040));
        assert_eq!(guest_fn_at(&starts, 0x1400, 0x13FF), Some(0x8200_0100));
        assert_eq!(guest_fn_at(&starts, 0x1400, 0x1400), None);
    }

    #[test]
    fn the_window_is_two_second_marks() {
        assert_eq!(window("12-18"), Some((12, 18)));
        assert_eq!(window("0-5"), Some((0, 5)));
        assert_eq!(window("18-12"), None);
        assert_eq!(window("12"), None);
    }
}
