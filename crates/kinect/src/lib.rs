//! XenRust's native Kinect: webcam to Xbox 360 Kinect skeleton frames.

pub mod camera;
pub mod frame;
pub mod joints;
pub mod pose;
pub mod tracker;

use std::error::Error;
use std::path::Path;
use std::time::{Duration, Instant};

use camera::Webcam;
use frame::SkeletonFrame;
use pose::{Backend, PoseEstimator};
use tracker::Tracker;

/// The native Kinect: camera, pose estimation and tracker, one skeleton frame per camera frame.
pub struct Kinect {
    cam: Webcam,
    pose: PoseEstimator,
    tracker: Tracker,
    start: Instant,
    last_ts_ms: i64,
    last_arrived: Option<Instant>,
}

/// One result: the skeleton frame, the camera image it came from, and how long after the
/// camera delivered that image the skeleton was ready.
pub struct KinectFrame {
    pub skeletons: SkeletonFrame,
    pub rgb: Vec<u8>,
    pub latency: Duration,
}

impl Kinect {
    /// Opens camera `camera` (0 = the laptop's own) and the pose models in `models`, for one
    /// person, with pose estimation on the integrated GPU when DirectML is available.
    pub fn open(camera: u32, models: &Path) -> Result<Self, Box<dyn Error>> {
        // Models first: the camera thread never ends once started.
        let pose = PoseEstimator::new_with_backend(models, 1, Backend::Auto)?;
        let start = Instant::now();
        Ok(Kinect {
            cam: Webcam::open(camera)?,
            pose,
            tracker: Tracker::default(),
            start,
            last_ts_ms: -1,
            last_arrived: None,
        })
    }

    /// Waits for the next camera frame and returns its skeleton frame.
    pub fn next_frame(&mut self) -> Result<KinectFrame, Box<dyn Error>> {
        let frame = self.cam.read()?;
        let since_start = frame
            .arrived
            .saturating_duration_since(self.start)
            .as_millis();
        // Pose tracking needs strictly increasing timestamps.
        let ts_ms = (since_start as i64).max(self.last_ts_ms + 1);
        self.last_ts_ms = ts_ms;
        let dt_s = self.last_arrived.map_or(0.0, |t| {
            frame.arrived.saturating_duration_since(t).as_secs_f32()
        });
        self.last_arrived = Some(frame.arrived);
        let poses = self.pose.process(&frame.rgb, ts_ms)?;
        let skeletons = self.tracker.frame(&poses, dt_s);
        Ok(KinectFrame {
            skeletons,
            rgb: frame.rgb,
            latency: frame.arrived.elapsed(),
        })
    }
}

/// One frame with a person standing still 2.5 m in front of the camera: lets the game start a
/// song with nobody at the webcam (unattended runs, `XENRUST_FAKE_PLAYER`).
pub fn standing_player() -> SkeletonFrame {
    Tracker::default().frame(&[joints::synthetic(2.5, 0.0)], 0.033)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_player_is_one_tracked_skeleton_on_the_floor() {
        let f = standing_player();
        assert_eq!(f.skeletons[0].state, 2);
        assert_ne!(f.skeletons[0].tracking_id, 0);
        assert!(f.skeletons[1..].iter().all(|s| s.state == 0));
        assert!(f.floor[3] > 0.5, "floor below the camera: {:?}", f.floor);
    }

    fn median(mut v: Vec<f32>) -> f32 {
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    }

    /// Needs the webcam: where each frame's time goes (camera interval, waiting plus JPEG
    /// decode in read(), pose) on each pose backend.
    /// `cargo test --release -p xenrust-kinect -- --ignored pipeline_timing --nocapture`
    #[test]
    #[ignore]
    fn pipeline_timing() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models");
        let mut cam = Webcam::open(0).unwrap();
        let start = Instant::now();
        let mut ts = 0;
        for backend in [
            Backend::Auto,
            Backend::DirectMl(Some(0)),
            Backend::DirectMl(Some(1)),
        ] {
            let mut pose = PoseEstimator::new_with_backend(&models, 1, backend).unwrap();
            let (mut interval, mut read, mut process, mut latency) =
                (vec![], vec![], vec![], vec![]);
            let mut last = None;
            for _ in 0..120 {
                let t0 = Instant::now();
                let f = cam.read().unwrap();
                let t1 = Instant::now();
                ts = (f.arrived.duration_since(start).as_millis() as i64).max(ts + 1);
                pose.process(&f.rgb, ts).unwrap();
                let t2 = Instant::now();
                if let Some(l) = last.replace(f.arrived) {
                    interval.push(f.arrived.duration_since(l).as_secs_f32() * 1000.0);
                }
                read.push((t1 - t0).as_secs_f32() * 1000.0);
                process.push((t2 - t1).as_secs_f32() * 1000.0);
                latency.push((t2 - f.arrived).as_secs_f32() * 1000.0);
            }
            println!(
                "{backend:?}: camera every {:.1} ms, read {:.1} ms, pose {:.1} ms, latency {:.1} ms",
                median(interval),
                median(read),
                median(process),
                median(latency)
            );
        }
    }
}
