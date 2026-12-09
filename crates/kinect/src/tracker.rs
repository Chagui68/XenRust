//! Frame to frame: which tracking id the player has, and where the floor is.

use crate::frame::{SkeletonFrame, joint};
use crate::joints::skeleton_from_pose;
use crate::pose::Pose;

/// Gravity normal of a level camera: up, like the floor normal (Kinect Adventures takes it as
/// (-x, y, z) of the accelerometer, y > 0 when level). The game levels each skeleton with it
/// before the hand cursor; pointing down turned them upside down and froze the cursor.
pub const GRAVITY: [f32; 4] = [0.0, 1.0, 0.0, 0.0];
/// Time constant of the floor height smoothing, in seconds.
pub const FLOOR_TAU_S: f32 = 1.0;
/// How long nobody must be seen before the player's tracking id is released. Pose tracking
/// drops a frame or two on fast moves; the game must not see a new player for that.
pub const LOST_AFTER_S: f32 = 0.5;

#[derive(Default)]
pub struct Tracker {
    /// Id of the player in view; None once nobody was seen for LOST_AFTER_S.
    tracking_id: Option<u32>,
    last_id: u32,
    missing_s: f32,
    /// Floor height below the camera (plane d), once someone was seen.
    floor_d: Option<f32>,
}

impl Tracker {
    /// The skeleton frame for these poses, `dt_s` seconds after the previous one.
    pub fn frame(&mut self, poses: &[Pose], dt_s: f32) -> SkeletonFrame {
        let mut f = SkeletonFrame {
            gravity: GRAVITY,
            ..Default::default()
        };
        // shortcut: only poses[0], in slot 0; with 2 players, one slot and id per person.
        if let Some(p) = poses.first() {
            self.missing_s = 0.0;
            let mut s = skeleton_from_pose(p);
            s.tracking_id = *self.tracking_id.get_or_insert_with(|| {
                self.last_id += 1;
                self.last_id
            });
            // Only feet the camera sees: with the legs out of frame MediaPipe guesses them.
            let lowest = [joint::FOOT_L, joint::FOOT_R]
                .into_iter()
                .filter(|&j| s.joint_states[j] == 2)
                .map(|j| s.joints[j][1])
                .reduce(f32::min);
            if let Some(y) = lowest {
                let d = self.floor_d.get_or_insert(-y);
                *d += (-y - *d) * (dt_s / FLOOR_TAU_S).min(1.0);
            }
            f.skeletons[0] = s;
        } else {
            self.missing_s += dt_s;
            if self.missing_s > LOST_AFTER_S {
                self.tracking_id = None;
            }
        }
        if let Some(d) = self.floor_d {
            f.floor = [0.0, 1.0, 0.0, d];
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::joints::synthetic;

    #[test]
    fn nobody_gives_empty_slots_and_keeps_floor() {
        let mut t = Tracker::default();
        let f = t.frame(&[], 0.033);
        assert!(f.skeletons.iter().all(|s| s.state == 0));
        assert_eq!((f.floor, f.gravity), ([0.0; 4], GRAVITY));
        let seen = t.frame(&[synthetic(2.5, 0.0)], 0.033).floor;
        assert!((seen[3] - 0.85).abs() < 0.01);
        assert_eq!(t.frame(&[], 0.033).floor, seen);
    }

    #[test]
    fn gravity_normal_points_up_like_the_floor_normal() {
        let f = Tracker::default().frame(&[synthetic(2.5, 0.0)], 0.033);
        let dot: f32 = (0..3).map(|i| f.gravity[i] * f.floor[i]).sum();
        assert!(dot > 0.99, "gravity {:?} floor {:?}", f.gravity, f.floor);
    }

    #[test]
    fn id_holds_while_seen_and_changes_after_leaving() {
        let mut t = Tracker::default();
        let p = [synthetic(2.5, 0.0)];
        let a = t.frame(&p, 0.033).skeletons[0].tracking_id;
        assert_eq!(t.frame(&p, 0.033).skeletons[0].tracking_id, a);
        t.frame(&[], 0.3);
        t.frame(&[], 0.3);
        let b = t.frame(&p, 0.033).skeletons[0].tracking_id;
        assert!(a != 0 && b != 0 && b != a);
    }

    #[test]
    fn brief_loss_keeps_the_id() {
        // MediaPipe drops a frame or two when the player moves fast; the game must not see
        // a new player for that.
        let mut t = Tracker::default();
        let p = [synthetic(2.5, 0.0)];
        let a = t.frame(&p, 0.033).skeletons[0].tracking_id;
        assert_eq!(t.frame(&[], 0.033).skeletons[0].state, 0);
        t.frame(&[], 0.033);
        assert_eq!(t.frame(&p, 0.033).skeletons[0].tracking_id, a);
    }

    #[test]
    fn floor_ignores_guessed_feet() {
        // Laptop on a desk: legs out of frame, MediaPipe guesses the feet.
        let mut t = Tracker::default();
        let mut guessed = synthetic(2.5, 0.0);
        for l in &mut guessed.image[25..33] {
            l.visibility = 0.1;
        }
        assert_eq!(t.frame(&[guessed.clone()], 0.033).floor, [0.0; 4]);
        let seen = t.frame(&[synthetic(2.5, 0.0)], 0.033).floor;
        for w in &mut guessed.world {
            w[1] += 0.3;
        }
        assert_eq!(t.frame(&[guessed], 1.0).floor, seen);
    }

    #[test]
    fn floor_moves_smoothly() {
        let mut t = Tracker::default();
        t.frame(&[synthetic(2.5, 0.0)], 0.033);
        let mut lower = synthetic(2.5, 0.0);
        for w in &mut lower.world {
            w[1] += 0.1;
        }
        let d = t.frame(&[lower], 0.1).floor[3];
        assert!(
            (d - (0.85 + 0.1 * 0.1)).abs() < 0.005,
            "a tenth of the way in 0.1 s"
        );
    }
}
