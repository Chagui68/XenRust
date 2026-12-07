//! Shows what XenRust's native Kinect sees: the webcam mirrored like a mirror with the Kinect
//! skeleton on top (player's left cyan, right magenta, centre white, inferred grey), and
//! skeletons per second, latency and hip distance in the title.
//!
//! usage: kinect-view [--camera N] [--models DIR]

use std::error::Error;
use std::path::PathBuf;
use std::time::Instant;

use minifb::{Key, Window, WindowOptions};
use xenrust_kinect::Kinect;
use xenrust_kinect::frame::joint::*;
use xenrust_kinect::joints::project;
use xenrust_kinect::pose::{HEIGHT, WIDTH};

const BONES: [(usize, usize); 19] = [
    (HIP_CENTER, SPINE),
    (SPINE, SHOULDER_CENTER),
    (SHOULDER_CENTER, HEAD),
    (SHOULDER_CENTER, SHOULDER_L),
    (SHOULDER_L, ELBOW_L),
    (ELBOW_L, WRIST_L),
    (WRIST_L, HAND_L),
    (SHOULDER_CENTER, SHOULDER_R),
    (SHOULDER_R, ELBOW_R),
    (ELBOW_R, WRIST_R),
    (WRIST_R, HAND_R),
    (HIP_CENTER, HIP_L),
    (HIP_L, KNEE_L),
    (KNEE_L, ANKLE_L),
    (ANKLE_L, FOOT_L),
    (HIP_CENTER, HIP_R),
    (HIP_R, KNEE_R),
    (KNEE_R, ANKLE_R),
    (ANKLE_R, FOOT_R),
];

fn colour(joint: usize, state: u32) -> u32 {
    match joint {
        _ if state != 2 => 0x80_80_80,
        SHOULDER_L..=HAND_L | HIP_L..=FOOT_L => 0x00_ff_ff,
        SHOULDER_R..=HAND_R | HIP_R..=FOOT_R => 0xff_00_ff,
        _ => 0xff_ff_ff,
    }
}

fn set(buf: &mut [u32], x: f32, y: f32, c: u32) {
    let (x, y) = (x as i64, y as i64);
    if (0..WIDTH as i64).contains(&x) && (0..HEIGHT as i64).contains(&y) {
        buf[y as usize * WIDTH + x as usize] = c;
    }
}

fn dot(buf: &mut [u32], (x, y): (f32, f32), c: u32) {
    for dy in -3..=3i32 {
        for dx in -3..=3i32 {
            if dx * dx + dy * dy <= 9 {
                set(buf, x + dx as f32, y + dy as f32, c);
            }
        }
    }
}

fn line(buf: &mut [u32], (x0, y0): (f32, f32), (x1, y1): (f32, f32), c: u32) {
    // Capped: a joint far off screen must not cost millions of steps.
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).clamp(1.0, 2000.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        set(buf, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, c);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    const USAGE: &str = "usage: kinect-view [--camera N] [--models DIR]";
    let (mut camera, mut models) = (0u32, PathBuf::from("models"));
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if flag == "--help" || flag == "-h" {
            println!("{USAGE}");
            return Ok(());
        }
        let value = args
            .next()
            .ok_or(format!("{flag}: missing value; {USAGE}"))?;
        match flag.as_str() {
            "--camera" => {
                camera = value
                    .parse()
                    .map_err(|e| format!("--camera {value}: {e}"))?
            }
            "--models" => models = value.into(),
            _ => return Err(format!("unknown argument {flag}; {USAGE}").into()),
        }
    }
    let mut kinect = Kinect::open(camera, &models)?;
    let mut window = Window::new("XenRust Kinect", WIDTH, HEIGHT, WindowOptions::default())?;
    window.set_target_fps(0); // paced by the camera
    let mut buf = vec![0u32; WIDTH * HEIGHT];
    let (mut second, mut printed) = (Instant::now(), Instant::now());
    // Over the current second: frames, latency sum, frames with a person, hip distance sum.
    let (mut frames, mut ms, mut seen, mut z) = (0u32, 0f32, 0u32, 0f32);
    while window.is_open() && !window.is_key_down(Key::Escape) {
        let f = kinect.next_frame()?;
        for (y, row) in buf.chunks_mut(WIDTH).enumerate() {
            for (x, px) in row.iter_mut().enumerate() {
                let p = &f.rgb[(y * WIDTH + WIDTH - 1 - x) * 3..][..3];
                *px = u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]);
            }
        }
        let s = &f.skeletons.skeletons[0];
        if s.state == 2 {
            let at = |j: usize| {
                let [u, v] = project(s.joints[j]);
                ((WIDTH - 1) as f32 - u, v)
            };
            for (a, b) in BONES {
                line(&mut buf, at(a), at(b), 0xc0_c0_c0);
            }
            for (j, &state) in s.joint_states.iter().enumerate() {
                dot(&mut buf, at(j), colour(j, state));
            }
            seen += 1;
            z += s.position[2];
        }
        frames += 1;
        ms += f.latency.as_secs_f32() * 1000.0;
        if second.elapsed().as_secs_f32() >= 1.0 {
            let status = format!(
                "XenRust Kinect - {:.0} esqueletos/s - {:.0} ms - cadera a {}",
                frames as f32 / second.elapsed().as_secs_f32(),
                ms / frames as f32,
                if seen > 0 {
                    format!("{:.2} m", z / seen as f32)
                } else {
                    "(nadie)".into()
                },
            );
            window.set_title(&status);
            if printed.elapsed().as_secs() >= 10 {
                println!("{status}");
                printed = Instant::now();
            }
            (second, frames, ms, seen, z) = (Instant::now(), 0, 0.0, 0, 0.0);
        }
        window.update_with_buffer(&buf, WIDTH, HEIGHT)?;
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("kinect-view: {e}");
        std::process::exit(1);
    }
}
