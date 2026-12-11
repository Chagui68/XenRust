//! Kinect colour plus Kinect depth: MediaPipe finds the joints in the colour picture and the
//! depth camera measures how far each one is, instead of guessing it from body size. The depth
//! picture also gives the player's real silhouette for the game's depth streams.

use crate::frame::{Skeleton, joint};
use crate::joints::{VISIBLE, skeleton_from_points};
use crate::kinect360::{HEIGHT, WIDTH};
use crate::pose::Pose;

/// Intrinsics of an average Kinect 360 (Nicolas Burrus's calibration), 640x480: focal lengths
/// and centres of the depth (IR) camera and the colour camera, and where the colour camera
/// sits from the depth camera in metres (rotation taken as none). shortcut: per-unit
/// calibration would add a few millimetres of accuracy.
const D_F: [f32; 2] = [594.21, 591.04];
const D_C: [f32; 2] = [339.31, 242.74];
const C_F: [f32; 2] = [529.22, 525.56];
const C_C: [f32; 2] = [328.94, 267.48];
const T: [f32; 3] = [0.019_985, -0.000_744, -0.010_917];
/// A measured joint more than this off where the body model puts it hit something else (an arm
/// behind the back, the wall through a gap): the model's depth is used instead.
const OCCLUDED_M: f32 = 0.35;
/// Neighbouring silhouette pixels differ by less than this (millimetres).
const EDGE_MM: i32 = 60;

/// Depth (millimetres, depth camera picture) seen from the colour camera: each colour pixel
/// gets the nearest depth that lands on it, 0 where none does.
pub fn registered(depth_mm: &[u16]) -> Vec<u16> {
    let mut out = vec![0u16; WIDTH * HEIGHT];
    for (i, &d) in depth_mm.iter().enumerate() {
        if d == 0 {
            continue;
        }
        let z = f32::from(d) / 1000.0;
        let (u, v) = ((i % WIDTH) as f32, (i / WIDTH) as f32);
        let p = [
            (u - D_C[0]) / D_F[0] * z + T[0],
            (v - D_C[1]) / D_F[1] * z + T[1],
            z + T[2],
        ];
        let (cu, cv) = (p[0] / p[2] * C_F[0] + C_C[0], p[1] / p[2] * C_F[1] + C_C[1]);
        if !(0.0..WIDTH as f32).contains(&cu) || !(0.0..HEIGHT as f32).contains(&cv) {
            continue;
        }
        let o = &mut out[cv as usize * WIDTH + cu as usize];
        if *o == 0 || d < *o {
            *o = d;
        }
    }
    out
}

/// Median depth in metres around colour pixel (`u`, `v`), None if nothing was measured there.
fn depth_at(reg: &[u16], u: f32, v: f32) -> Option<f32> {
    let (x, y) = (u as i32, v as i32);
    let mut near: Vec<u16> = (-4..=4)
        .flat_map(|dy| (-4..=4).map(move |dx| (x + dx, y + dy)))
        .filter(|&(x, y)| (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y))
        .map(|(x, y)| reg[y as usize * WIDTH + x as usize])
        .filter(|&d| d != 0)
        .collect();
    if near.is_empty() {
        return None;
    }
    near.sort_unstable();
    Some(f32::from(near[near.len() / 2]) / 1000.0)
}

/// The colour pixel (`u`, `v`) at `z` metres from the depth camera, in Kinect space (depth
/// camera origin, x toward the player's right, y up).
fn kinect_point(u: f32, v: f32, z: f32) -> [f32; 3] {
    let zc = z + T[2];
    let (x, y) = (
        (u - C_C[0]) / C_F[0] * zc - T[0],
        (v - C_C[1]) / C_F[1] * zc - T[1],
    );
    [-x, -y, z]
}

/// The skeleton of `p` (found in the Kinect's colour picture) with each joint at its measured
/// depth; None when the torso has no depth (too near, too far, or out of the depth camera's view).
pub fn skeleton(p: &Pose, depth_mm: &[u16]) -> Option<Skeleton> {
    let reg = registered(depth_mm);
    let px = |i: usize| (p.image[i].x * WIDTH as f32, p.image[i].y * HEIGHT as f32);
    let measured: [Option<f32>; 33] = std::array::from_fn(|i| {
        let (u, v) = px(i);
        depth_at(&reg, u, v)
    });
    let torso = [11, 12, 23, 24];
    let mut seen: Vec<(f32, f32)> = torso
        .iter()
        .filter_map(|&i| measured[i].map(|z| (z, p.world[i][2])))
        .collect();
    if seen.is_empty() {
        return None;
    }
    seen.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Body model: the torso's measured depth plus MediaPipe's depth of each joint from it.
    // Lower median: a torso joint on the silhouette's edge reads the wall, always behind.
    let (body_z, body_w) = seen[(seen.len() - 1) / 2];
    let points = std::array::from_fn(|i| {
        let model = body_z + (p.world[i][2] - body_w);
        let z = measured[i]
            .filter(|z| (z - model).abs() < OCCLUDED_M)
            .unwrap_or(model);
        let (u, v) = px(i);
        kinect_point(u, v, z)
    });
    Some(skeleton_from_points(
        &points,
        &p.image.map(|l| l.visibility),
    ))
}

/// Depth camera pixel of a Kinect-space point (not mirrored).
fn depth_pixel(p: [f32; 3]) -> (i32, i32) {
    let z = p[2].max(0.1);
    (
        (-p[0] / z * D_F[0] + D_C[0]) as i32,
        (-p[1] / z * D_F[1] + D_C[1]) as i32,
    )
}

/// The game's 320x240 depth picture: every pixel's depth in mm << 3, mirrored like the
/// console's, with player index `slot + 1` in the low 3 bits where `s`'s silhouette is: the
/// depth region connected to the player's torso, cut at the feet so the floor stays out. `up` is
/// up in camera space (the accelerometer's): a tilted camera's own y is not height.
pub fn nui_depth(depth_mm: &[u16], s: Option<&Skeleton>, slot: usize, up: [f32; 3]) -> Vec<u16> {
    let mut mask = vec![false; WIDTH * HEIGHT];
    if let Some(s) = s {
        silhouette(depth_mm, s, up, &mut mask);
    }
    let index = slot as u16 + 1;
    let (w, h) = (WIDTH / 2, HEIGHT / 2);
    let mut out = vec![0u16; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = 2 * y * WIDTH + 2 * x;
            let d = depth_mm[i].min(8191) << 3;
            out[y * w + (w - 1 - x)] = if mask[i] { d | index } else { d };
        }
    }
    out
}

/// A silhouette pixel is at most this far from one of the skeleton's bones: a wall, the floor or
/// furniture touching the player is not the player (a side wall showed up as part of the player).
const BODY_M: f32 = 0.3;

const BONES: [(usize, usize); 19] = [
    (joint::HIP_CENTER, joint::SPINE),
    (joint::SPINE, joint::SHOULDER_CENTER),
    (joint::SHOULDER_CENTER, joint::HEAD),
    (joint::SHOULDER_CENTER, joint::SHOULDER_L),
    (joint::SHOULDER_L, joint::ELBOW_L),
    (joint::ELBOW_L, joint::WRIST_L),
    (joint::WRIST_L, joint::HAND_L),
    (joint::SHOULDER_CENTER, joint::SHOULDER_R),
    (joint::SHOULDER_R, joint::ELBOW_R),
    (joint::ELBOW_R, joint::WRIST_R),
    (joint::WRIST_R, joint::HAND_R),
    (joint::HIP_CENTER, joint::HIP_L),
    (joint::HIP_L, joint::KNEE_L),
    (joint::KNEE_L, joint::ANKLE_L),
    (joint::ANKLE_L, joint::FOOT_L),
    (joint::HIP_CENTER, joint::HIP_R),
    (joint::HIP_R, joint::KNEE_R),
    (joint::KNEE_R, joint::ANKLE_R),
    (joint::ANKLE_R, joint::FOOT_R),
];

/// True when Kinect-space point `p` is within BODY_M of one of `s`'s bones.
fn near_bone(s: &Skeleton, p: [f32; 3]) -> bool {
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    BONES.iter().any(|&(a, b)| {
        let (a, b) = (s.joints[a], s.joints[b]);
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
        let t = (dot(ap, ab) / dot(ab, ab).max(1e-6)).clamp(0.0, 1.0);
        let off = [ap[0] - t * ab[0], ap[1] - t * ab[1], ap[2] - t * ab[2]];
        dot(off, off) < BODY_M * BODY_M
    })
}

/// Marks in `mask` (every 2nd pixel, what the 320x240 picture samples) the depth region
/// connected to `s`'s torso and close to its bones.
fn silhouette(depth_mm: &[u16], s: &Skeleton, up: [f32; 3], mask: &mut [bool]) {
    let height = |p: [f32; 3]| p[0] * up[0] + p[1] * up[1] + p[2] * up[2];
    let feet = [joint::FOOT_L, joint::FOOT_R]
        .into_iter()
        .filter(|&j| s.joint_states[j] == 2)
        .map(|j| height(s.joints[j]))
        .reduce(f32::min);
    let body_z = s.joints[joint::SPINE][2];
    let fits = |i: usize| {
        let d = depth_mm[i];
        let z = f32::from(d) / 1000.0;
        if d == 0 || (z - body_z).abs() > 1.0 {
            return false;
        }
        // Kinect-space point of this pixel (depth_pixel inverted). Up to 1 cm above the foot
        // joints is floor: the floor around the feet made them look huge.
        let x = -((i % WIDTH) as f32 - D_C[0]) / D_F[0] * z;
        let y = -((i / WIDTH) as f32 - D_C[1]) / D_F[1] * z;
        let p = [x, y, z];
        feet.is_none_or(|f| height(p) > f + 0.01) && near_bone(s, p)
    };
    let mut todo: Vec<usize> = [joint::SPINE, joint::SHOULDER_CENTER, joint::HIP_CENTER]
        .into_iter()
        .map(|j| depth_pixel(s.joints[j]))
        .filter(|&(x, y)| (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y))
        .map(|(x, y)| (y as usize & !1) * WIDTH + (x as usize & !1))
        .filter(|&i| fits(i))
        .collect();
    for &i in &todo {
        mask[i] = true;
    }
    while let Some(i) = todo.pop() {
        let (x, y) = (i % WIDTH, i / WIDTH);
        for (nx, ny) in [
            (x.wrapping_sub(2), y),
            (x + 2, y),
            (x, y.wrapping_sub(2)),
            (x, y + 2),
        ] {
            if nx >= WIDTH || ny >= HEIGHT {
                continue;
            }
            let n = ny * WIDTH + nx;
            if !mask[n]
                && fits(n)
                && (i32::from(depth_mm[n]) - i32::from(depth_mm[i])).abs() < EDGE_MM
            {
                mask[n] = true;
                todo.push(n);
            }
        }
    }
}

/// True when the joint was seen (not guessed) by MediaPipe.
pub fn seen(p: &Pose, i: usize) -> bool {
    p.image[i].visibility >= VISIBLE
}

/// Torso length (shoulder centre to hip centre, metres) of a real person, child to adult.
/// MediaPipe took a wreath on the wall for a person: measured, its torso was 0.19 m.
const TORSO_M: std::ops::Range<f32> = 0.28..1.0;

/// True when the skeleton, measured with depth, is the size of a person.
pub fn is_person(s: &Skeleton) -> bool {
    let (a, b) = (
        s.joints[joint::SHOULDER_CENTER],
        s.joints[joint::HIP_CENTER],
    );
    TORSO_M.contains(&(0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::joints::synthetic;

    /// A flat wall `wall` mm away with a box-shaped person at `body` mm covering the depth
    /// pixels where the synthetic pose stands (x 220..420, y 60..460).
    fn scene(wall: u16, body: u16) -> Vec<u16> {
        let mut d = vec![wall; WIDTH * HEIGHT];
        for y in 60..460 {
            for x in 220..420 {
                d[y * WIDTH + x] = body;
            }
        }
        d
    }

    #[test]
    fn registration_lands_depth_near_its_colour_pixel() {
        let reg = registered(&vec![2000; WIDTH * HEIGHT]);
        // The colour camera is 2.5 cm beside the depth camera: centre depth lands near centre.
        let at = |u: usize, v: usize| reg[v * WIDTH + u];
        assert_eq!(at(320, 260), 2000);
        assert_eq!(
            at(0, 0),
            0,
            "the colour camera sees wider than the depth camera"
        );
    }

    #[test]
    fn joints_take_their_measured_depth() {
        let p = synthetic(2.5, 0.0);
        let s = skeleton(&p, &scene(4000, 2100)).unwrap();
        let hip = s.joints[joint::HIP_CENTER];
        assert!(
            (hip[2] - 2.1).abs() < 0.02,
            "measured, not 2.5 m from body size: {hip:?}"
        );
        assert!(hip[0].abs() < 0.1 && hip[1].abs() < 0.15, "{hip:?}");
        let (l, r) = (s.joints[joint::SHOULDER_L], s.joints[joint::SHOULDER_R]);
        assert!(l[0] < r[0], "player's right is +x: {l:?} {r:?}");
    }

    #[test]
    fn a_joint_over_the_background_keeps_the_body_depth() {
        let p = synthetic(2.5, 0.0);
        // Only the torso is measured; the hands fall on the wall 4 m away.
        let mut d = vec![4000; WIDTH * HEIGHT];
        for y in 60..330 {
            for x in 270..370 {
                d[y * WIDTH + x] = 2100;
            }
        }
        let s = skeleton(&p, &d).unwrap();
        assert!(
            (s.joints[joint::HAND_R][2] - 2.1).abs() < 0.1,
            "{:?}",
            s.joints[joint::HAND_R]
        );
        assert!(
            skeleton(&p, &vec![0; WIDTH * HEIGHT]).is_none(),
            "nothing measured"
        );
    }

    #[test]
    fn silhouette_is_the_body_region_mirrored_with_its_player_index() {
        let p = synthetic(2.5, 0.0);
        let mut d = scene(4000, 2100);
        let s = skeleton(&p, &d).unwrap();
        // A hand out past the body box on the depth picture's right, at body depth, and a side
        // wall at the same depth touching it: the hand is the player, the wall is not.
        let (hx, hy) = depth_pixel(s.joints[joint::HAND_L]);
        let (hx, hy) = (hx as usize, hy as usize);
        assert!(hx < 420, "the hand starts inside the body box: {hx}");
        for y in hy - 10..hy + 10 {
            for x in 420..450 {
                d[y * WIDTH + x] = 2100;
            }
        }
        for y in 0..HEIGHT {
            for x in 450..WIDTH {
                d[y * WIDTH + x] = 2100;
            }
        }
        let out = nui_depth(&d, Some(&s), 0, [0.0, 1.0, 0.0]);
        assert_eq!(out.len(), 320 * 240);
        let at = |x: usize, y: usize| out[(y / 2) * 320 + 319 - x / 2];
        let chest = out[120 * 320 + 160];
        assert_eq!((chest & 7, chest >> 3), (1, 2100), "player 1 at 2.1 m");
        let wall = out[10 * 320 + 160];
        assert_eq!(
            (wall & 7, wall >> 3),
            (0, 4000),
            "background keeps its depth, no index"
        );
        // Mirrored: the hand at depth column 430 lands at column 319 - 215, not 215.
        assert_eq!(at(430, hy) & 7, 1, "the hand past the body box");
        assert_eq!(out[(hy / 2) * 320 + 215] & 7, 0);
        assert_eq!(
            (at(600, 100) & 7, at(600, 100) >> 3),
            (0, 2100),
            "a side wall touching the player keeps its depth without the player's index"
        );
        assert!(
            nui_depth(&d, None, 0, [0.0, 1.0, 0.0])
                .iter()
                .all(|v| v & 7 == 0),
            "nobody: no index"
        );
    }

    #[test]
    fn a_tilted_camera_keeps_the_floor_around_the_feet_out_of_the_silhouette() {
        // The Kinect pitched 12 degrees down (Kinect Config), a player 2.5 m away.
        let t = 12f32.to_radians();
        let up = [0.0, t.cos(), -t.sin()];
        let cam = |p: [f32; 3]| {
            [
                p[0],
                p[1] * t.cos() + p[2] * t.sin(),
                -p[1] * t.sin() + p[2] * t.cos(),
            ]
        };
        let world = crate::joints::skeleton_from_pose(&synthetic(2.5, 0.0));
        let foot = world.joints[joint::FOOT_L];
        let mut s = world;
        for j in &mut s.joints {
            *j = cam(*j);
        }
        // Depth picture: floor at the feet's height, a wall 4 m away, and the body as a torso
        // box and a narrow legs box on an upright plane at the player's distance (the feet
        // stand on the floor, so their depth meets the floor's).
        let px = |j: usize| depth_pixel(s.joints[j]);
        let (hip, head) = (px(joint::HIP_CENTER), px(joint::HEAD));
        let (sl, sr, fl) = (
            px(joint::SHOULDER_L),
            px(joint::SHOULDER_R),
            px(joint::FOOT_L),
        );
        let body_z = world.joints[joint::HIP_CENTER][2];
        let mut d = vec![0u16; WIDTH * HEIGHT];
        for v in 0..HEIGHT as i32 {
            for u in 0..WIDTH as i32 {
                let r = [-(u as f32 - D_C[0]) / D_F[0], -(v as f32 - D_C[1]) / D_F[1]];
                let down = r[1] * t.cos() - t.sin();
                let upright = |zw: f32| zw / (r[1] * t.sin() + t.cos());
                let floor = if down < 0.0 { foot[1] / down } else { f32::MAX };
                let torso = (sr.0.min(sl.0) - 10..sr.0.max(sl.0) + 10).contains(&u)
                    && (head.1 - 10..hip.1).contains(&v);
                let legs = (hip.0 - 28..hip.0 + 28).contains(&u) && (hip.1..fl.1).contains(&v);
                // The feet (the legs' last rows) rest on the floor: their depth is the floor's,
                // so the floor around them touches the player as in a real picture.
                let z = if legs && v >= fl.1 - 24 {
                    floor
                } else if torso || legs {
                    upright(body_z).min(floor)
                } else {
                    upright(4.0).min(floor)
                };
                d[v as usize * WIDTH + u as usize] = (z * 1000.0) as u16;
            }
        }
        let out = nui_depth(&d, Some(&s), 0, up);
        let at = |p: [f32; 3]| {
            let (x, y) = depth_pixel(p);
            out[(y as usize / 2) * 320 + 319 - x as usize / 2]
        };
        assert_eq!(at(s.joints[joint::SPINE]) & 7, 1, "the body is the player");
        // Floor 0.25 m behind and 0.1 m outside the foot: near the foot bone, and higher than
        // the foot along the tilted camera's own y.
        let behind = cam([foot[0] + 0.1 * foot[0].signum(), foot[1], foot[2] + 0.25]);
        assert_eq!(
            at(behind) & 7,
            0,
            "the floor around the feet is not the player"
        );
    }

    #[test]
    fn a_person_sized_thing_is_a_person_and_a_wreath_is_not() {
        let p = synthetic(2.5, 0.0);
        let s = skeleton(&p, &scene(4000, 2100)).unwrap();
        assert!(is_person(&s));
        // The same shape a third the size on a wall 1.9 m away: a decoration, not a player.
        let mut small = p.clone();
        for l in &mut small.image {
            l.x = 0.5 + (l.x - 0.5) * 0.3;
            l.y = 0.5 + (l.y - 0.5) * 0.3;
        }
        let wall = skeleton(&small, &vec![1900; WIDTH * HEIGHT]).unwrap();
        assert!(!is_person(&wall), "{:?}", wall.joints[joint::SPINE]);
    }

    /// Live: one Kinect frame to generated/scratch/kinect_snapshot.ppm. Left: the colour picture
    /// MediaPipe gets, with its joints (green seen, red guessed). Right: depth registered to the
    /// colour picture (near bright, no reading blue), same joints.
    /// `cargo test --release -p xenrust-kinect -- --ignored kinect_snapshot --nocapture`
    #[test]
    #[ignore]
    fn kinect_snapshot() {
        use crate::kinect360::Kinect360;
        use crate::pose::{Backend, PoseEstimator};
        use std::time::Duration;
        let k = Kinect360::open().unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut est =
            PoseEstimator::new_with_backend(&root.join("models"), 1, Backend::from_env()).unwrap();
        let (mut last, mut got, mut seen) = (None, None, 0);
        for i in 0..60 {
            let (rgb, t, d) = k.next(last, Duration::from_secs(1)).unwrap();
            last = Some(t);
            let poses = est.process(&rgb, i * 33).unwrap();
            seen += usize::from(!poses.is_empty());
            if let Some(d) = d {
                got = Some((rgb, d, poses));
            }
        }
        let (rgb, d, poses) = got.unwrap();
        println!("person found in {seen} of 60 frames");
        let reg = registered(&d);
        let mut img = vec![0u8; 2 * WIDTH * HEIGHT * 3];
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let (i, o) = (y * WIDTH + x, (y * 2 * WIDTH + x) * 3);
                img[o..o + 3].copy_from_slice(&rgb[i * 3..i * 3 + 3]);
                let px = match reg[i] {
                    0 => [0, 0, 120],
                    mm => [(255 - (u32::from(mm) / 20).min(235)) as u8; 3],
                };
                img[o + WIDTH * 3..o + WIDTH * 3 + 3].copy_from_slice(&px);
            }
        }
        if let Some(p) = poses.first() {
            for (i, l) in p.image.iter().enumerate() {
                let (u, v) = (l.x * WIDTH as f32, l.y * HEIGHT as f32);
                let c = if seen_joint(p, i) {
                    [0, 255, 0]
                } else {
                    [255, 0, 0]
                };
                for dy in -2..=2 {
                    for dx in -2..=2 {
                        let (x, y) = (u as i32 + dx, v as i32 + dy);
                        if (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y) {
                            for panel in [0, WIDTH] {
                                let o = (y as usize * 2 * WIDTH + x as usize + panel) * 3;
                                img[o..o + 3].copy_from_slice(&c);
                            }
                        }
                    }
                }
            }
            for i in [11, 12, 23, 24, 15, 16] {
                let (u, v) = (p.image[i].x * WIDTH as f32, p.image[i].y * HEIGHT as f32);
                println!(
                    "joint {i}: pixel ({u:.0}, {v:.0}) depth {:?}",
                    depth_at(&reg, u, v)
                );
            }
            println!("hip: {:?}", skeleton(p, &d).map(|s| s.position));
        }
        let path = root.join("generated/scratch/kinect_snapshot.ppm");
        let mut out = format!("P6 {} {} 255\n", 2 * WIDTH, HEIGHT).into_bytes();
        out.extend_from_slice(&img);
        std::fs::write(&path, out).unwrap();
        println!("wrote {}", path.display());
    }

    fn seen_joint(p: &Pose, i: usize) -> bool {
        seen(p, i)
    }
}
