//! XenRust's native Kinect: webcam to Xbox 360 Kinect skeleton frames.

pub mod camera;
pub mod depth;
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

/// One frame with a person standing 2.5 m in front of the camera, swaying 1 cm sideways with
/// `phase` (radians): lets the game start a song with nobody at the webcam (unattended runs,
/// `XENRUST_FAKE_PLAYER`). The game pauses a song whose dancer misses every move and resumes by
/// itself: a frozen skeleton pauses about 4 s in, this sway (2.2 px is 1 cm at 2.5 m) about 24 s.
pub fn standing_player(phase: f32) -> SkeletonFrame {
    Tracker::default().frame(&[joints::synthetic(2.5, 2.2 * phase.sin())], 0.033)
}

/// One line on what the game gets from the camera (`--webcam` runs): distance, floor, and where
/// each hand is from its shoulder in Kinect space; the menu cursor needs a hand well in front.
pub fn describe(f: &SkeletonFrame) -> String {
    use frame::joint::{HAND_L, HAND_R, SHOULDER_L, SHOULDER_R};
    let Some(s) = f.skeletons.iter().find(|s| s.state == 2) else {
        return "nobody in view".into();
    };
    let floor = if f.floor[3] > 0.0 {
        format!("floor {:.2} m below the camera", f.floor[3])
    } else {
        "no floor (feet not seen)".into()
    };
    let hand = |name: &str, h: usize, sh: usize| {
        let (hj, sj) = (s.joints[h], s.joints[sh]);
        let seen = if s.joint_states[h] == 2 {
            ""
        } else {
            " (guessed)"
        };
        format!(
            "{name} hand {:+.2} m in front, {:+.2} m above its shoulder{seen}",
            sj[2] - hj[2],
            hj[1] - sj[1]
        )
    };
    format!(
        "player {:.1} m away, {floor}; {}; {}",
        s.position[2],
        hand("right", HAND_R, SHOULDER_R),
        hand("left", HAND_L, SHOULDER_L)
    )
}

/// The standing player with the right hand up in front of the chest, circling once per
/// `2 * PI` of `phase` (`XENRUST_FAKE_PLAYER=hand`): the gesture that takes the menu cursor.
pub fn hand_up_player(phase: f32) -> SkeletonFrame {
    let mut pose = joints::synthetic(2.5, 0.0);
    let (x, y) = (-0.25 + 0.2 * phase.cos(), -0.45 + 0.2 * phase.sin());
    // MediaPipe right arm: elbow 14, wrist 16, hand points 18/20/22; x < 0 is the person's right.
    for (i, dx, dy, z) in [
        (14, -0.05, 0.25, -0.1),
        (16, 0.0, 0.0, -0.3),
        (18, 0.0, -0.08, -0.33),
        (20, 0.0, -0.08, -0.33),
        (22, 0.02, -0.05, -0.33),
    ] {
        let (wx, wy) = (x + dx, y + dy);
        pose.world[i] = [wx, wy, z];
        pose.image[i].x = (320.0 + wx * joints::FOCAL_PX / 2.5) / pose::WIDTH as f32;
        pose.image[i].y = (240.0 + wy * joints::FOCAL_PX / 2.5) / pose::HEIGHT as f32;
    }
    Tracker::default().frame(&[pose], 0.033)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_player_is_one_tracked_skeleton_on_the_floor() {
        let f = standing_player(0.0);
        assert_eq!(f.skeletons[0].state, 2);
        assert_ne!(f.skeletons[0].tracking_id, 0);
        assert!(f.skeletons[1..].iter().all(|s| s.state == 0));
        assert!(f.floor[3] > 0.5, "floor below the camera: {:?}", f.floor);
    }

    #[test]
    fn the_standing_player_sways_so_the_game_never_sees_a_frozen_skeleton() {
        // A bit-identical skeleton every frame pauses the song about 4 s in.
        let x =
            |phase: f32| standing_player(phase).skeletons[0].joints[frame::joint::HIP_CENTER][0];
        let sway = (x(std::f32::consts::FRAC_PI_2) - x(-std::f32::consts::FRAC_PI_2)).abs();
        assert!((0.01..0.05).contains(&sway), "sway {sway} m");
    }

    #[test]
    fn describe_says_where_each_hand_is_from_its_shoulder() {
        let line = describe(&hand_up_player(0.0));
        assert!(
            line.starts_with("player 2.5 m away, floor 0.85 m below"),
            "{line}"
        );
        assert!(
            line.contains("right hand +0.33 m in front, +0.03 m above"),
            "{line}"
        );
        assert_eq!(describe(&SkeletonFrame::default()), "nobody in view");
    }

    #[test]
    fn the_fake_hand_circles_in_front_of_the_right_shoulder() {
        use frame::joint::{HAND_R, SHOULDER_R};
        let hands: Vec<[f32; 3]> = (0..4)
            .map(|q| {
                let s = hand_up_player(q as f32 * std::f32::consts::FRAC_PI_2).skeletons[0];
                assert!(
                    s.joints[HAND_R][2] < s.joints[SHOULDER_R][2] - 0.2,
                    "in front"
                );
                s.joints[HAND_R]
            })
            .collect();
        let span = |i: usize| {
            hands.iter().map(|h| h[i]).fold(f32::MIN, f32::max)
                - hands.iter().map(|h| h[i]).fold(f32::MAX, f32::min)
        };
        assert!(span(0) > 0.3 && span(1) > 0.3, "circles: {hands:?}");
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
