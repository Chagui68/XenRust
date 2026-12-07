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
