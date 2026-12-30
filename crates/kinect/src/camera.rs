//! Webcam capture, copied from the Just Dance 2015 bridge: 640x480 RGB frames as the camera
//! delivers them (not mirrored), each with the moment it arrived.

use std::error::Error;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType};
use nokhwa::{Buffer, Camera};

use crate::pose::{HEIGHT, WIDTH};

/// What the camera threads share with the reader.
#[derive(Default)]
struct Shared {
    /// The newest frame and when it arrived, until read() takes it.
    newest: Option<(Instant, Result<Buffer, String>)>,
    /// The camera thread that counts: one that hangs in the driver cannot be stopped, so another
    /// takes its turn.
    turn: u32,
    /// Its camera has sent a picture since it was opened.
    delivered: bool,
    /// Its last sign of life.
    heard: Option<Instant>,
}

#[derive(Clone, Default)]
struct Slot(Arc<(Mutex<Shared>, Condvar)>);

impl Slot {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hands over what thread `me` got. False when another one has taken over: `me` is to end.
    fn put(&self, me: u32, frame: Result<Buffer, String>) -> bool {
        let mut s = self.lock();
        if frame.is_ok() && !s.delivered {
            // Also from one given up too early: it may still hold the camera, and then no other
            // thread can open it.
            s.turn = me;
        }
        if s.turn != me {
            return false;
        }
        s.delivered |= frame.is_ok();
        let now = Instant::now();
        s.heard = Some(now);
        s.newest = Some((now, frame));
        self.0.1.notify_one();
        true
    }

    /// Thread `me` is about to open a camera, which takes longer than a picture.
    fn opening(&self, me: u32) {
        let mut s = self.lock();
        if s.turn == me {
            s.delivered = false;
            s.heard = Some(Instant::now());
        }
    }
}

/// How long to wait for a camera.
#[derive(Clone, Copy)]
struct Patience {
    /// For the next picture, and between two looks for a camera that is away.
    picture: Duration,
    /// For the first one of a camera that is being opened.
    opening: Duration,
}

const PATIENCE: Patience = Patience {
    picture: Duration::from_secs(2),
    opening: Duration::from_secs(10),
};

/// The host's cameras, or a test's.
trait Cameras: Clone + Send + 'static {
    type Camera;
    fn list(&self) -> Vec<WebcamInfo>;
    fn open(&self, index: u32) -> Result<Self::Camera, String>;
    fn frame(&self, camera: &mut Self::Camera) -> Result<Buffer, String>;
}

#[derive(Clone)]
struct Host;

impl Cameras for Host {
    type Camera = Camera;

    fn list(&self) -> Vec<WebcamInfo> {
        list_webcams()
    }

    fn open(&self, index: u32) -> Result<Camera, String> {
        open_camera(index)
    }

    fn frame(&self, camera: &mut Camera) -> Result<Buffer, String> {
        camera.frame().map_err(|e| e.to_string())
    }
}

pub struct Webcam {
    slot: Slot,
    patience: Patience,
    /// Starts another camera thread, with this number.
    replace: Box<dyn Fn(u32) + Send>,
    threads: u32,
    /// Threads given up since the last picture.
    given_up: u32,
    /// The last read() failed: the next ones do not wait as long.
    lost: bool,
}

/// One camera frame: 640x480 RGB, and when the camera thread received it (for latency).
pub struct CameraFrame {
    pub rgb: Vec<u8>,
    pub arrived: Instant,
}

/// One camera device reported by the host OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebcamInfo {
    pub index: u32,
    pub name: String,
    /// What the host tells it apart by (its symbolic link on Windows), empty if nothing.
    pub link: String,
}

/// Enumerates connected webcams without starting any capture stream.
pub fn list_webcams() -> Vec<WebcamInfo> {
    let Ok(devs) = nokhwa::query(nokhwa::utils::ApiBackend::Auto) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (fallback_idx, dev) in devs.into_iter().enumerate() {
        let index = match dev.index() {
            CameraIndex::Index(i) => *i,
            CameraIndex::String(_) => fallback_idx as u32,
        };
        let name = dev.human_name();
        out.push(WebcamInfo {
            index,
            name: if name.trim().is_empty() {
                format!("Webcam #{index}")
            } else {
                name
            },
            link: dev.misc(),
        });
    }
    out
}

/// Opens camera `index` at 640x480 30 FPS in the first pixel format it offers there,
/// else at whatever it offers (frames are then resized).
fn open_camera(index: u32) -> Result<Camera, String> {
    let wanted = [FrameFormat::MJPEG, FrameFormat::YUYV, FrameFormat::NV12].map(|f| {
        RequestedFormatType::Closest(CameraFormat::new_from(WIDTH as u32, HEIGHT as u32, f, 30))
    });
    let mut last = None;
    for req in wanted
        .into_iter()
        .chain([RequestedFormatType::AbsoluteHighestFrameRate])
    {
        match Camera::new(
            CameraIndex::Index(index),
            RequestedFormat::new::<RgbFormat>(req),
        ) {
            Ok(mut cam) => {
                cam.open_stream().map_err(|e| e.to_string())?;
                return Ok(cam);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(format!(
        "unable to open camera index {index}: {}",
        last.expect("tried at least once")
    ))
}

/// The camera to look for when it is gone.
#[derive(Clone)]
struct Wanted {
    camera: WebcamInfo,
    /// The links of the others that were there with it.
    others: Vec<String>,
}

impl Wanted {
    fn new(index: u32, list: Vec<WebcamInfo>) -> Self {
        let (mut own, others): (Vec<_>, Vec<_>) = list.into_iter().partition(|c| c.index == index);
        let others = others.into_iter().map(|c| c.link);
        Wanted {
            camera: own.pop().unwrap_or(WebcamInfo {
                index,
                name: format!("Webcam #{index}"),
                link: String::new(),
            }),
            others: others.filter(|l| !l.is_empty()).collect(),
        }
    }

    /// Its index now: while it is away, its old one may be another camera. In another USB port it
    /// has another link, so then by its name, but not one of the others of the same model.
    fn find(&self, list: &[WebcamInfo]) -> Option<u32> {
        let mine = &self.camera;
        list.iter()
            .find(|c| !c.link.is_empty() && c.link == mine.link)
            .or_else(|| {
                list.iter()
                    .find(|c| c.name == mine.name && !self.others.contains(&c.link))
            })
            .map(|c| c.index)
    }
}

/// The camera thread `me`: takes every frame as it comes in and looks for the camera when it is
/// gone. Ends only when another thread has taken over.
// shortcut: no camera is ever dropped. nokhwa 0.10.11's MediaFoundationDevice::drop shuts Media
// Foundation and COM down before its source reader is released, which crashes at exit when a
// window (--preview) pumps messages. Drop them if nokhwa fixes the order.
fn take_frames<C: Cameras>(
    cameras: &C,
    slot: &Slot,
    me: u32,
    mut camera: Option<C::Camera>,
    wanted: &Wanted,
    patience: Patience,
) {
    let mut failing: Option<Instant> = None;
    loop {
        if camera.is_none() || failing.is_some_and(|t| t.elapsed() >= patience.picture) {
            failing = None; // the next try after as long again
            slot.opening(me);
            if let Some(index) = wanted.find(&cameras.list())
                && let Ok(back) = cameras.open(index)
            {
                std::mem::forget(camera.replace(back));
            }
        }
        let Some(open) = &mut camera else {
            if !slot.put(me, Err("the camera is away".into())) {
                return;
            }
            std::thread::sleep(patience.picture);
            continue;
        };
        let frame = cameras.frame(open);
        let failed = frame.is_err();
        if !slot.put(me, frame) {
            std::mem::forget(camera);
            return;
        }
        if failed {
            failing.get_or_insert_with(Instant::now);
            std::thread::sleep(Duration::from_millis(30)); // a dead camera must not spin
        } else {
            failing = None;
        }
    }
}

impl Webcam {
    /// Opens camera `index` on a thread of its own, which takes every frame as it comes in
    /// and keeps only the newest. When pose estimation is slower than the camera (Xenia
    /// busy), the driver otherwise queues ~4 frames and the game gets the motion ~130 ms late.
    pub fn open(index: u32) -> Result<Self, Box<dyn Error>> {
        Self::open_with(Host, index, PATIENCE)
    }

    fn open_with<C: Cameras>(
        cameras: C,
        index: u32,
        patience: Patience,
    ) -> Result<Self, Box<dyn Error>> {
        let slot = Slot::default();
        let (opened, result) = mpsc::channel();
        let (s, c) = (slot.clone(), cameras.clone());
        std::thread::spawn(move || {
            let wanted = Wanted::new(index, c.list());
            let camera = match c.open(index) {
                Ok(camera) => camera,
                Err(e) => return opened.send(Err(e)).unwrap_or(()),
            };
            s.opening(0);
            opened.send(Ok(wanted.clone())).unwrap_or(());
            take_frames(&c, &s, 0, Some(camera), &wanted, patience);
        });
        let wanted = result.recv().map_err(|_| "camera thread ended")??;
        let s = slot.clone();
        let replace = Box::new(move |me| {
            let (c, s, wanted) = (cameras.clone(), s.clone(), wanted.clone());
            std::thread::spawn(move || take_frames(&c, &s, me, None, &wanted, patience));
        });
        Ok(Webcam {
            slot,
            patience,
            replace,
            threads: 1,
            given_up: 0,
            lost: false,
        })
    }

    /// Waits for a frame not read yet. A camera that is lost may give no error: the driver call
    /// then never returns, so a thread that is silent for too long is replaced by a new one.
    fn next(&mut self) -> Result<(Instant, Buffer), String> {
        let slot = self.slot.clone();
        let mut s = slot.lock();
        loop {
            let wait = if self.lost {
                Duration::from_millis(30)
            } else {
                self.patience.picture
            };
            let waited = slot.0.1.wait_timeout_while(s, wait, |s| s.newest.is_none());
            s = waited.unwrap_or_else(|e| e.into_inner()).0;
            if let Some((arrived, frame)) = s.newest.take() {
                self.lost = frame.is_err();
                if !self.lost {
                    self.given_up = 0;
                }
                return frame.map(|f| (arrived, f));
            }
            let patience = if s.delivered {
                self.patience.picture
            } else {
                // Longer each time: a camera that opens but never sends must not leave a thread
                // behind every few seconds.
                self.patience.opening * (1 << self.given_up.min(3))
            };
            let silent = s.heard.map_or(Duration::ZERO, |t| t.elapsed());
            if silent >= patience {
                s.turn = self.threads;
                s.delivered = false;
                s.heard = Some(Instant::now());
                (self.replace)(self.threads);
                self.threads += 1;
                self.given_up += 1;
            } else if !self.lost && !s.delivered {
                continue; // it was just opened, and cameras can be slow to start
            }
            self.lost = true;
            return Err("it sends no pictures".into());
        }
    }

    /// Newest frame as 640x480 RGB (blocks until the camera delivers one not read yet).
    pub fn read(&mut self) -> Result<CameraFrame, Box<dyn Error>> {
        let (arrived, frame) = self.next()?;
        let img = frame.decode_image::<RgbFormat>()?;
        let (w, h) = (img.width() as usize, img.height() as usize);
        let rgb = if (w, h) == (WIDTH, HEIGHT) {
            img.into_raw()
        } else {
            resize(img.as_raw(), w, h)
        };
        Ok(CameraFrame { rgb, arrived })
    }
}

/// Bilinear resize to 640x480 with pixel-centre alignment, like cv2.INTER_LINEAR.
fn resize(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; WIDTH * HEIGHT * 3];
    let coord = |d: usize, from: usize, to: usize| {
        let s = ((d as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, (from - 1) as f32);
        let i = (s as usize).min(from.saturating_sub(2));
        (i, s - i as f32)
    };
    for y in 0..HEIGHT {
        let (y0, fy) = coord(y, h, HEIGHT);
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..WIDTH {
            let (x0, fx) = coord(x, w, WIDTH);
            let x1 = (x0 + 1).min(w - 1);
            for c in 0..3 {
                let p = |xx: usize, yy: usize| f32::from(src[(yy * w + xx) * 3 + c]);
                let top = p(x0, y0) + (p(x1, y0) - p(x0, y0)) * fx;
                let bot = p(x0, y1) + (p(x1, y1) - p(x0, y1)) * fx;
                out[(y * WIDTH + x) * 3 + c] = (top + (bot - top) * fy).round() as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_keeps_flat_colour_and_edges() {
        let (w, h) = (1280, 720);
        let mut src = vec![0u8; w * h * 3];
        src.as_chunks_mut::<3>().0.fill([10, 200, 99]);
        let out = resize(&src, w, h);
        assert_eq!(out.len(), WIDTH * HEIGHT * 3);
        assert!(out.as_chunks::<3>().0.iter().all(|p| *p == [10, 200, 99]));
        // a tiny source (2x2) must not index out of bounds
        assert_eq!(
            resize(&[0, 0, 0, 255, 255, 255, 0, 0, 0, 255, 255, 255], 2, 2)[..3],
            [0, 0, 0]
        );
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Does {
        /// Sends pictures of this grey.
        Send(u8),
        Fail,
        /// Gives neither a picture nor an error.
        Hang,
    }

    /// Cameras without hardware: those plugged in, and what each opened one does.
    #[derive(Clone, Default)]
    struct Pretend(Arc<Mutex<PretendState>>);

    #[derive(Default)]
    struct PretendState {
        plugged: Vec<WebcamInfo>,
        /// By the order they were opened in.
        opened: Vec<Does>,
        /// What the next one opened does; None: it cannot be opened.
        next: Option<Does>,
        /// The threads that have looked for a camera.
        looked: std::collections::HashSet<std::thread::ThreadId>,
    }

    impl Cameras for Pretend {
        type Camera = usize;

        fn list(&self) -> Vec<WebcamInfo> {
            let mut s = self.0.lock().unwrap();
            s.looked.insert(std::thread::current().id());
            s.plugged.clone()
        }

        fn open(&self, index: u32) -> Result<usize, String> {
            let mut s = self.0.lock().unwrap();
            let mine = |c: &WebcamInfo| c.index == index && c.name == "Cam";
            assert!(s.plugged.iter().any(mine), "not plugged in, or another one");
            let does = s.next.ok_or("busy")?;
            s.opened.push(does);
            Ok(s.opened.len() - 1)
        }

        fn frame(&self, camera: &mut usize) -> Result<Buffer, String> {
            loop {
                std::thread::sleep(Duration::from_millis(5));
                let does = self.0.lock().unwrap().opened[*camera];
                match does {
                    Does::Send(grey) => {
                        let res = nokhwa::utils::Resolution::new(WIDTH as u32, HEIGHT as u32);
                        let rgb = vec![grey; WIDTH * HEIGHT * 3];
                        return Ok(Buffer::new(res, &rgb, FrameFormat::RAWRGB));
                    }
                    Does::Fail => return Err("lost".into()),
                    Does::Hang => {}
                }
            }
        }
    }

    const QUICK: Patience = Patience {
        picture: Duration::from_millis(300),
        opening: Duration::from_millis(1000),
    };

    fn info(index: u32, name: &str, link: &str) -> WebcamInfo {
        WebcamInfo {
            index,
            name: name.into(),
            link: link.into(),
        }
    }

    impl Pretend {
        fn with_one(does: Does) -> (Self, Webcam) {
            let cameras = Pretend::default();
            cameras.plug(Some(does));
            let cam = Webcam::open_with(cameras.clone(), 0, QUICK).expect("opened");
            (cameras, cam)
        }

        /// Plugs the camera in (None: pulls it out), for the next one opened to do `does`. It
        /// comes back under another number each time, and another camera takes its first one.
        fn plug(&self, does: Option<Does>) {
            let mut s = self.0.lock().unwrap();
            let index = s.opened.len() as u32;
            s.plugged = vec![info(u32::from(index == 0), "Other", "usb2")];
            s.plugged.extend(does.map(|_| info(index, "Cam", "usb1")));
            s.next = does;
        }

        fn set(&self, camera: usize, does: Does) {
            self.0.lock().unwrap().opened[camera] = does;
        }
    }

    /// Reads until it gets pictures of `grey`, or until it gets an error (None).
    fn read_until(cam: &mut Webcam, grey: Option<u8>) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            match (cam.read(), grey) {
                (Ok(f), Some(g)) if f.rgb[0] == g => return,
                (Err(_), None) => return,
                _ => {}
            }
        }
        panic!("never got {grey:?}");
    }

    #[test]
    fn a_camera_that_fails_or_goes_silent_comes_back_each_time() {
        for lost in [Does::Fail, Does::Hang] {
            let (cameras, mut cam) = Pretend::with_one(Does::Send(1));
            read_until(&mut cam, Some(1));
            for time in 0..2u8 {
                cameras.plug(None);
                cameras.set(time.into(), lost);
                read_until(&mut cam, None);
                // Away for a while: it is said at once each time, and one thread looks for it.
                let mut waits = [Duration::ZERO; 20];
                for wait in &mut waits {
                    let start = Instant::now();
                    assert!(cam.read().is_err());
                    *wait = start.elapsed();
                    std::thread::sleep(Duration::from_millis(30));
                }
                waits.sort();
                assert!(waits[10] < QUICK.picture / 2, "{waits:?}");
                let looked = cameras.0.lock().unwrap().looked.len();
                assert!(looked <= usize::from(time) + 2, "{looked} threads");
                cameras.plug(Some(Does::Send(time + 2)));
                read_until(&mut cam, Some(time + 2));
            }
            // The first one wakes up at last: its pictures are not shown.
            cameras.set(0, Does::Send(9));
            for _ in 0..20 {
                assert_eq!(cam.read().expect("a picture").rgb[0], 3);
            }
        }
    }

    #[test]
    fn a_camera_that_only_stalled_is_taken_back() {
        let (cameras, mut cam) = Pretend::with_one(Does::Send(1));
        read_until(&mut cam, Some(1));
        // Still open there, so nobody else can open it.
        cameras.0.lock().unwrap().next = None;
        cameras.set(0, Does::Hang);
        read_until(&mut cam, None);
        std::thread::sleep(QUICK.picture * 2);
        cameras.set(0, Does::Send(2));
        read_until(&mut cam, Some(2));
        for _ in 0..20 {
            assert_eq!(cam.read().expect("a picture").rgb[0], 2);
        }
    }

    #[test]
    fn a_camera_that_is_slow_to_start_is_not_lost() {
        let (cameras, mut cam) = Pretend::with_one(Does::Hang);
        // The second time it is opened again, after it failed.
        for time in 0..2u8 {
            let slow = cameras.clone();
            std::thread::spawn(move || {
                while slow.0.lock().unwrap().opened.len() <= time.into() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(QUICK.picture * 2);
                slow.set(time.into(), Does::Send(time + 1));
            });
            if time == 0 {
                assert_eq!(cam.read().expect("a picture").rgb[0], 1);
            } else {
                cameras.plug(Some(Does::Hang));
                cameras.set(0, Does::Fail);
                read_until(&mut cam, Some(2));
            }
            let opened = cameras.0.lock().unwrap().opened.len();
            assert_eq!(opened, usize::from(time) + 1);
        }
    }

    #[test]
    fn a_camera_that_opens_but_never_sends_leaves_few_threads_behind() {
        let (cameras, mut cam) = Pretend::with_one(Does::Hang);
        let start = Instant::now();
        while start.elapsed() < QUICK.opening * 6 {
            assert!(cam.read().is_err());
        }
        // After 1 and 1 + 2 times the patience for opening; the next one after 1 + 2 + 4.
        let opened = cameras.0.lock().unwrap().opened.len();
        assert_eq!(opened, 3);
    }

    #[test]
    fn the_same_camera_is_found_again_and_not_another() {
        let mine = || info(0, "Cam", "usb1");
        let twin = |index| info(index, "Cam", "usb2");
        let wanted = Wanted::new(0, vec![mine(), twin(1), info(2, "Other", "usb3")]);
        assert_eq!(wanted.find(&[twin(0), info(1, "Cam", "usb1")]), Some(1));
        assert_eq!(wanted.find(&[twin(0), info(1, "Other", "usb3")]), None);
        let elsewhere = info(1, "Cam", "usb4");
        assert_eq!(wanted.find(&[twin(0), elsewhere]), Some(1), "another port");
        // Without a name it is called by its index, which can change.
        let wanted = Wanted::new(1, vec![twin(0), info(1, "Webcam #1", "usb1")]);
        assert_eq!(wanted.find(&[info(0, "Webcam #0", "usb1")]), Some(0));
        // A host that has no links.
        let wanted = Wanted::new(0, vec![info(0, "Cam", ""), info(1, "Other", "")]);
        let list = [info(0, "Other", ""), info(1, "Cam", "")];
        assert_eq!(wanted.find(&list), Some(1));
    }

    /// Needs a webcam: a reader slower than the camera (Xenia busy) must get the newest
    /// frame, not one that waited in a queue. Waiting in read() ~0 ms every time means
    /// queued, old frames.
    #[test]
    #[ignore]
    fn slow_reader_gets_fresh_frames() {
        let mut cam = Webcam::open(0).unwrap();
        for _ in 0..10 {
            cam.read().unwrap();
        }
        let mut waits: Vec<f32> = (0..60)
            .map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(45));
                let t = std::time::Instant::now();
                cam.read().unwrap();
                t.elapsed().as_secs_f32() * 1000.0
            })
            .collect();
        waits.sort_by(f32::total_cmp);
        println!(
            "read() wait ms: p10 {:.1} median {:.1} p90 {:.1}",
            waits[6], waits[30], waits[54]
        );
        // Frames already waiting: read back to back until one has to be waited for.
        let backlog = (0..30)
            .take_while(|_| {
                let t = std::time::Instant::now();
                cam.read().unwrap();
                t.elapsed().as_millis() < 10
            })
            .count();
        println!("frames waiting: {backlog} (~{} ms old)", backlog * 33);
        assert!(backlog <= 1, "the camera hands over queued frames");
    }
}
