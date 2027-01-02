//! The console's pause pose: the left arm held out and down, 45 degrees from the body, with the
//! right arm hanging, until the countdown is over. On an Xbox 360 the system watches for it in
//! every game, so the games themselves don't.

use crate::frame::{Skeleton, SkeletonFrame, joint};

/// How long the pose is held, in milliseconds. Long: a dance or a throw passes through it.
const HOLD_MS: u64 = 3000;
/// The countdown shows after this long, so that passing through the pose doesn't flash it.
const SHOW_MS: u64 = 700;
/// The pose may be lost for this long (a hand not seen for some pictures).
const LOST_MS: u64 = 300;
/// After a press the pose must be gone for this long before it counts again: an arm that sags for a
/// moment would otherwise close the menu it has just opened.
const AGAIN_MS: u64 = 900;
/// After this long without a picture (the camera or the pose model stood still) it begins again.
const GAP_MS: u64 = 1000;
/// A hand further than this (metres) from where the hold began is moving: it begins again.
const STILL_M: f32 = 0.12;

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot(a: V3, b: V3) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}

fn unit(a: V3) -> V3 {
    let l = len(a).max(1e-3);
    a.map(|v| v / l)
}

/// Where the left hand is from the neck if `s` holds the pose. Angles are from the body's own
/// down, so a tilted camera changes nothing.
fn posing(s: &Skeleton) -> Option<V3> {
    let at = |j: usize| s.joints[j];
    let seen = [
        joint::SHOULDER_L,
        joint::ELBOW_L,
        joint::WRIST_L,
        joint::SHOULDER_R,
        joint::WRIST_R,
    ];
    if s.state != 2 || seen.iter().any(|&j| s.joint_states[j] != 2) {
        return None;
    }
    let down = unit(sub(at(joint::HIP_CENTER), at(joint::SHOULDER_CENTER)));
    let across = sub(at(joint::SHOULDER_L), at(joint::SHOULDER_R));
    let along = dot(across, down);
    let out = unit(std::array::from_fn(|i| across[i] - along * down[i]));
    let (shoulder, elbow, wrist) = (
        at(joint::SHOULDER_L),
        at(joint::ELBOW_L),
        at(joint::WRIST_L),
    );
    let arm = sub(wrist, shoulder);
    let straight = len(arm) > 0.92 * (len(sub(elbow, shoulder)) + len(sub(wrist, elbow)));
    let from_down = |v: V3| dot(unit(v), down).clamp(-1.0, 1.0).acos().to_degrees();
    let right = sub(at(joint::WRIST_R), at(joint::SHOULDER_R));
    (straight
        && (30.0..=62.0).contains(&from_down(arm))
        && dot(unit(arm), out) > 0.4
        && from_down(right) < 25.0)
        .then(|| sub(wrist, at(joint::SHOULDER_CENTER)))
}

/// One player's hold: when it began and where the hand was, when it was last seen, and whether it
/// has already paused the game.
#[derive(Clone, Copy)]
struct Hold {
    since: u64,
    last: u64,
    hand: V3,
    /// The time of the first picture without it, since the last one with it.
    lost: Option<u64>,
    done: bool,
}

/// Whether a countdown still shows at time `ms`, when the last frame was of time `last`: it goes
/// out when the camera stops in the middle of it.
pub fn still_shows(last: u64, ms: u64) -> bool {
    ms.saturating_sub(last) < GAP_MS
}

/// Watches every player for the pose.
#[derive(Default)]
pub struct PausePose([Option<Hold>; 6]);

impl PausePose {
    /// Takes the frame of time `ms`. Returns how far the countdown is (0 to 1, 0 while it doesn't
    /// show) and whether it has just ended.
    pub fn update(&mut self, frame: &SkeletonFrame, ms: u64) -> (f32, bool) {
        let (mut shown, mut ended) = (0.0f32, false);
        for (hold, s) in self.0.iter_mut().zip(&frame.skeletons) {
            match (posing(s), hold.as_mut()) {
                (Some(hand), Some(h))
                    if h.done
                        || len(sub(hand, h.hand)) < STILL_M
                            && ms.saturating_sub(h.last) < GAP_MS
                            && h.lost.is_none_or(|lost| ms.saturating_sub(lost) < LOST_MS) =>
                {
                    (h.last, h.lost) = (ms, None);
                }
                (Some(hand), _) => {
                    *hold = Some(Hold {
                        since: ms,
                        last: ms,
                        hand,
                        lost: None,
                        done: false,
                    });
                }
                (None, Some(h)) => {
                    let lost = *h.lost.get_or_insert(ms);
                    if ms.saturating_sub(lost) > if h.done { AGAIN_MS } else { LOST_MS } {
                        *hold = None;
                    }
                }
                (None, None) => {}
            }
            let Some(h) = hold.as_mut().filter(|h| !h.done) else {
                continue;
            };
            let held = h.last.saturating_sub(h.since);
            if held >= HOLD_MS {
                h.done = true;
                ended = true;
            } else if held >= SHOW_MS {
                shown = shown.max((held - SHOW_MS) as f32 / (HOLD_MS - SHOW_MS) as f32);
            }
        }
        (shown, ended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: [f32; 3] = [-0.25, 0.1, 0.0];
    const OUT: [f32; 3] = [0.59, -0.11, 0.0];

    fn player(right: [f32; 3], left: [f32; 3]) -> SkeletonFrame {
        let [a, b, c] = right;
        let [d, e, f] = left;
        crate::hand_at_player([a, b, c, d, e, f])
    }

    /// Feeds `frame` every `step` ms from `from` to `to`; the times at which it paused.
    fn feed(p: &mut PausePose, frame: &SkeletonFrame, from: u64, to: u64, step: u64) -> Vec<u64> {
        (from..to)
            .step_by(step as usize)
            .filter(|&t| p.update(frame, t).1)
            .collect()
    }

    #[test]
    fn the_left_arm_held_out_pauses_once_until_it_is_lowered() {
        let (pose, rest) = (player(DOWN, OUT), player(DOWN, [0.25, 0.1, 0.0]));
        // A Kinect's 30 pictures a second, and a webcam's 7 in a dim room.
        for step in [33, 140] {
            let mut p = PausePose::default();
            let first = feed(&mut p, &pose, 0, 9000, step);
            assert!(first.len() == 1 && first[0] - HOLD_MS < step, "{first:?}");
            assert!(feed(&mut p, &rest, 9000, 10_000, step).is_empty());
            assert_eq!(feed(&mut p, &pose, 10_000, 14_000, step).len(), 1, "again");
        }
    }

    #[test]
    fn an_arm_that_sags_after_the_press_does_not_press_again() {
        let (pose, rest) = (player(DOWN, OUT), player(DOWN, [0.25, 0.1, 0.0]));
        let mut p = PausePose::default();
        assert_eq!(feed(&mut p, &pose, 0, 4000, 33).len(), 1);
        assert!(feed(&mut p, &rest, 4000, 4500, 33).is_empty());
        assert!(feed(&mut p, &pose, 4500, 9000, 33).is_empty());
    }

    #[test]
    fn a_slow_camera_does_not_hide_that_the_arm_went_down() {
        let (pose, rest) = (player(DOWN, OUT), player(DOWN, [0.25, 0.1, 0.0]));
        let mut p = PausePose::default();
        assert!(feed(&mut p, &pose, 0, 2500, 100).is_empty());
        p.update(&rest, 2650);
        assert!(
            feed(&mut p, &pose, 3300, 6200, 100).is_empty(),
            "begun again"
        );
        assert_eq!(feed(&mut p, &pose, 6200, 6500, 100).len(), 1);
        // One picture that misses it is not that.
        let mut p = PausePose::default();
        assert!(feed(&mut p, &pose, 0, 1500, 150).is_empty());
        p.update(&rest, 1500);
        assert_eq!(feed(&mut p, &pose, 1650, 3300, 150), [3000]);
    }

    #[test]
    fn the_countdown_shows_after_a_moment_and_goes_when_the_arm_moves() {
        let (pose, rest) = (player(DOWN, OUT), player(DOWN, [0.25, 0.1, 0.0]));
        let mut p = PausePose::default();
        feed(&mut p, &pose, 0, 600, 33);
        assert_eq!(p.update(&pose, 600), (0.0, false), "not yet");
        feed(&mut p, &pose, 633, 1850, 33);
        let half = p.update(&pose, 1850).0;
        assert!((half - 0.5).abs() < 0.02, "{half}");
        assert!(p.update(&rest, 1950).0 > 0.4, "one picture without it");
        p.update(&rest, 2300);
        assert_eq!(p.update(&rest, 2333), (0.0, false), "the arm is down");
        // A hand on its way through the pose never gets there.
        let mut p = PausePose::default();
        for t in 0..200u64 {
            let x = 0.42 + 0.24 * (t as f32 / 12.0).sin();
            let f = player(DOWN, [x, -0.02 - 0.3 * (x - 0.42), 0.0]);
            assert!(!p.update(&f, t * 33).1, "moving at {t}");
        }
        // Nor does one that waves without ever leaving it.
        let mut p = PausePose::default();
        for t in 0..200u64 {
            let angle = (46.0 + 14.0 * (t as f32 / 12.0).sin()).to_radians();
            let hand = [0.2 + 0.55 * angle.sin(), -0.5 + 0.55 * angle.cos(), 0.0];
            let f = player(DOWN, hand);
            assert!(posing(&f.skeletons[0]).is_some(), "still the pose at {t}");
            assert!(!p.update(&f, t * 33).1, "waving at {t}");
        }
    }

    #[test]
    fn a_time_without_pictures_is_not_a_hold() {
        let pose = player(DOWN, OUT);
        let mut p = PausePose::default();
        assert!(feed(&mut p, &pose, 0, 300, 33).is_empty());
        assert!(feed(&mut p, &pose, 5000, 7900, 33).is_empty());
        assert_eq!(feed(&mut p, &pose, 7900, 8100, 33).len(), 1);
    }

    #[test]
    fn a_countdown_goes_out_when_the_camera_stops() {
        // A slow camera sends a picture every 150 ms; one may be stamped after the clock was read.
        for (last, ms, shows) in [(5000, 5150, true), (5010, 5000, true), (5000, 6000, false)] {
            assert_eq!(still_shows(last, ms), shows, "{last}, {ms}");
        }
    }

    #[test]
    fn other_poses_are_not_the_pause_pose() {
        let up = [-0.3, -0.95, -0.2];
        for (what, right, left) in [
            ("both arms down", DOWN, [0.25, 0.1, 0.0]),
            ("the left arm straight out", DOWN, [0.76, -0.5, 0.0]),
            ("the left arm forward", DOWN, [0.2, -0.1, -0.4]),
            ("the left hand up", DOWN, [0.3, -0.95, -0.2]),
            ("a hand on the hip", DOWN, [0.35, -0.1, 0.0]),
            ("the right hand up too", up, OUT),
            ("both arms out", [-0.59, -0.11, 0.0], OUT),
            ("the right arm out", [-0.59, -0.11, 0.0], [0.25, 0.1, 0.0]),
        ] {
            assert_eq!(posing(&player(right, left).skeletons[0]), None, "{what}");
        }
        let mut guessed = player(DOWN, OUT).skeletons[0];
        assert!(posing(&guessed).is_some());
        guessed.joint_states[joint::WRIST_L] = 1;
        assert_eq!(posing(&guessed), None, "a guessed hand");
    }
}
