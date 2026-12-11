//! MediaPipe BlazePose landmarks to the Kinect's 20 joints in Kinect camera space: metres,
//! origin at the camera, y up, z toward the player, x positive toward the right of a player
//! facing the camera (as the game's own skeletons in xenia-skeleton.csv show).

use crate::frame::Skeleton;
use crate::pose::{HEIGHT, Pose, WIDTH};

/// Webcam focal length in pixels: 60 degrees horizontal field of view at 640 px
/// (320 / tan 30). shortcut: assumed, not measured; adjust with kinect-view.
pub const FOCAL_PX: f32 = 554.0;
/// Where the Kinect's spine joint sits from hip centre to shoulder centre: the mean over 2174
/// skeletons Just Dance 2015 computed in xenia-skeleton.csv.
pub const SPINE_RATIO: f32 = 0.167;
/// MediaPipe visibility from which a joint counts as tracked (2) instead of inferred (1).
pub const VISIBLE: f32 = 0.5;
/// Hip distance limits in metres: a degenerate pose (points collapsed in the image or in the
/// world) must not put the player at the lens or hundreds of metres away.
pub const MIN_Z: f32 = 0.4;
pub const MAX_Z: f32 = 8.0;

const CX: f32 = WIDTH as f32 / 2.0;
const CY: f32 = HEIGHT as f32 / 2.0;
const L_SHOULDER: usize = 11;
const R_SHOULDER: usize = 12;
const L_HIP: usize = 23;
const R_HIP: usize = 24;

/// Camera pixels per world metre at this person, over the shoulders, torso sides and hips (x/y
/// both, so turning or bending shrinks image and world alike): inversely proportional to distance.
pub fn px_per_m(p: &Pose) -> f32 {
    let (mut img, mut world) = (0f32, 0f32);
    for (a, b) in [
        (L_SHOULDER, R_SHOULDER),
        (L_SHOULDER, L_HIP),
        (R_SHOULDER, R_HIP),
        (L_HIP, R_HIP),
    ] {
        let (ia, ib) = (p.image[a], p.image[b]);
        img += ((ia.x - ib.x) * WIDTH as f32).hypot((ia.y - ib.y) * HEIGHT as f32);
        world += (p.world[a][0] - p.world[b][0]).hypot(p.world[a][1] - p.world[b][1]);
    }
    (img / world.max(1e-3)).max(1.0)
}

fn lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// One tracked person as a Kinect skeleton (tracking id 0: the tracker assigns it).
pub fn skeleton_from_pose(p: &Pose) -> Skeleton {
    let z = (FOCAL_PX / px_per_m(p)).clamp(MIN_Z, MAX_Z);
    let u = (p.image[L_HIP].x + p.image[R_HIP].x) * 0.5 * WIDTH as f32;
    let v = (p.image[L_HIP].y + p.image[R_HIP].y) * 0.5 * HEIGHT as f32;
    let hip = [-(u - CX) * z / FOCAL_PX, -(v - CY) * z / FOCAL_PX, z];
    // MediaPipe world (x toward image right, y down, z away) turned into Kinect space.
    let points = p
        .world
        .map(|w| [hip[0] - w[0], hip[1] - w[1], hip[2] + w[2]]);
    skeleton_from_points(&points, &p.image.map(|l| l.visibility))
}

/// The Kinect skeleton for MediaPipe's 33 points already in Kinect space, with their
/// visibilities (the Kinect sensor measures the points; the webcam estimates them).
pub fn skeleton_from_points(points: &[[f32; 3]; 33], visibility: &[f32; 33]) -> Skeleton {
    let one = |i: usize| {
        let state = if visibility[i] >= VISIBLE { 2 } else { 1 };
        (points[i], state)
    };
    let mid = |a: usize, b: usize| {
        let ((pa, sa), (pb, sb)) = (one(a), one(b));
        (lerp(pa, pb, 0.5), sa.min(sb))
    };
    // A hand: between pinky and index, tracked while its wrist is (fingertips rate low in view).
    let hand = |wrist: usize, pinky: usize, index: usize| (mid(pinky, index).0, one(wrist).1);
    let hip_centre = mid(L_HIP, R_HIP);
    let shoulder_centre = mid(L_SHOULDER, R_SHOULDER);
    let spine = (
        lerp(hip_centre.0, shoulder_centre.0, SPINE_RATIO),
        hip_centre.1.min(shoulder_centre.1),
    );
    // In crate::frame::joint order.
    let all = [
        hip_centre,
        spine,
        shoulder_centre,
        mid(7, 8), // head: between the ears
        one(L_SHOULDER),
        one(13),
        one(15),
        hand(15, 17, 19),
        one(R_SHOULDER),
        one(14),
        one(16),
        hand(16, 18, 20),
        one(L_HIP),
        one(25),
        one(27),
        one(31),
        one(R_HIP),
        one(26),
        one(28),
        one(32),
    ];
    Skeleton {
        state: 2,
        tracking_id: 0,
        enrollment: u32::MAX,
        user: u32::MAX,
        position: hip_centre.0,
        joints: all.map(|j| j.0),
        joint_states: all.map(|j| j.1),
    }
}

/// Pixel (u, v) of a Kinect-space point in the camera image as it arrives (not mirrored).
pub fn project(p: [f32; 3]) -> [f32; 2] {
    let z = p[2].max(1e-3);
    [CX - p[0] * FOCAL_PX / z, CY - p[1] * FOCAL_PX / z]
}

pub(crate) fn synthetic(z: f32, du: f32) -> crate::pose::Pose {
    use crate::pose::{HEIGHT, Landmark, Pose, WIDTH};
    // A person facing the camera, mid-hip at the image centre shifted `du` px, `z` m away.
    // MediaPipe world: x toward image right (the person's left), y down.
    let mut world = [[0.0f32; 3]; 33];
    for (i, x, y) in [
        (7, 0.08, -0.7),
        (8, -0.08, -0.7),
        (11, 0.2, -0.5),
        (12, -0.2, -0.5),
        (13, 0.25, -0.25),
        (14, -0.25, -0.25),
        (15, 0.27, 0.0),
        (16, -0.27, 0.0),
        (17, 0.28, 0.08),
        (18, -0.28, 0.08),
        (19, 0.28, 0.08),
        (20, -0.28, 0.08),
        (23, 0.1, 0.0),
        (24, -0.1, 0.0),
        (25, 0.1, 0.45),
        (26, -0.1, 0.45),
        (27, 0.1, 0.85),
        (28, -0.1, 0.85),
        (29, 0.1, 0.85),
        (30, -0.1, 0.85),
        (31, 0.1, 0.85),
        (32, -0.1, 0.85),
    ] {
        world[i] = [x, y, 0.0];
    }
    let image = world.map(|[x, y, _]| Landmark {
        x: (320.0 + du + x * FOCAL_PX / z) / WIDTH as f32,
        y: (240.0 + y * FOCAL_PX / z) / HEIGHT as f32,
        z: 0.0,
        visibility: 0.9,
    });
    Pose { image, world }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::joint;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn centred_person_lands_in_kinect_space() {
        let s = skeleton_from_pose(&synthetic(2.5, 0.0));
        let j = s.joints;
        assert!(
            near(j[joint::HIP_CENTER][0], 0.0)
                && near(j[joint::HIP_CENTER][1], 0.0)
                && near(j[joint::HIP_CENTER][2], 2.5)
        );
        assert!(
            near(j[joint::SHOULDER_L][0], -0.2) && near(j[joint::SHOULDER_R][0], 0.2),
            "player's right is +x"
        );
        assert!(near(j[joint::SHOULDER_CENTER][1], 0.5), "y up");
        assert!(near(j[joint::SPINE][1], 0.167 * 0.5));
        assert!(near(j[joint::FOOT_L][1], -0.85));
        assert_eq!(s.joint_states, [2; 20]);
        assert_eq!(
            (s.state, s.enrollment, s.user),
            (2, 0xFFFF_FFFF, 0xFFFF_FFFF)
        );
    }

    #[test]
    fn distance_follows_body_size() {
        assert!(near(
            skeleton_from_pose(&synthetic(4.0, 0.0)).joints[joint::HIP_CENTER][2],
            4.0
        ));
    }

    #[test]
    fn person_on_image_right_is_on_negative_x() {
        let x = skeleton_from_pose(&synthetic(2.5, 100.0)).joints[joint::HIP_CENTER][0];
        assert!(near(x, -100.0 * 2.5 / FOCAL_PX));
    }

    #[test]
    fn project_inverts_the_camera() {
        let s = skeleton_from_pose(&synthetic(2.5, 60.0));
        let [u, v] = project(s.joints[joint::SHOULDER_L]);
        assert!(
            (u - (320.0 + 60.0 + 0.2 * FOCAL_PX / 2.5)).abs() < 0.5
                && (v - (240.0 - 0.5 * FOCAL_PX / 2.5)).abs() < 0.5
        );
    }

    #[test]
    fn hidden_legs_are_inferred_and_finite() {
        let mut p = synthetic(2.5, 0.0);
        for l in &mut p.image[25..33] {
            l.visibility = 0.1;
        }
        let s = skeleton_from_pose(&p);
        for k in [
            joint::KNEE_L,
            joint::ANKLE_L,
            joint::FOOT_L,
            joint::KNEE_R,
            joint::ANKLE_R,
            joint::FOOT_R,
        ] {
            assert_eq!(s.joint_states[k], 1);
        }
        assert_eq!(s.joint_states[joint::HIP_L], 2);
        assert!(s.joints.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn a_seen_wrist_keeps_its_hand_tracked() {
        // MediaPipe rates fingertips low even on a hand in plain view; Kinect reports the hand.
        let mut p = synthetic(2.5, 0.0);
        p.image[17..=22].iter_mut().for_each(|l| l.visibility = 0.3);
        let s = skeleton_from_pose(&p);
        assert_eq!(
            (s.joint_states[joint::HAND_L], s.joint_states[joint::HAND_R]),
            (2, 2)
        );
        p.image[16].visibility = 0.3;
        assert_eq!(skeleton_from_pose(&p).joint_states[joint::HAND_R], 1);
    }

    #[test]
    fn degenerate_pose_stays_in_play_space() {
        let mut p = synthetic(2.5, 0.0);
        p.world = [[0.0; 3]; 33];
        let near_z = skeleton_from_pose(&p).joints[joint::HIP_CENTER][2];
        let mut p = synthetic(2.5, 0.0);
        for l in &mut p.image {
            (l.x, l.y) = (0.5, 0.5);
        }
        let far_z = skeleton_from_pose(&p).joints[joint::HIP_CENTER][2];
        assert_eq!((near_z, far_z), (MIN_Z, MAX_Z));
    }

    #[test]
    fn degenerate_pose_stays_finite() {
        let mut p = synthetic(2.5, 0.0);
        p.world = [[0.0; 3]; 33];
        assert!(
            skeleton_from_pose(&p)
                .joints
                .iter()
                .flatten()
                .all(|v| v.is_finite())
        );
    }
}
