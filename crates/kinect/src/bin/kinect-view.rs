//! Shows what XenRust's native Kinect sees: the webcam mirrored like a mirror with the Kinect
//! skeleton on top (player's left cyan, right magenta, centre white, inferred grey), and
//! skeletons per second, latency and hip distance in the title.
//!
//! With `--kinect`, a Kinect for Xbox 360 on the WinUSB driver (docs/KINECT_USB.md) instead of
//! the webcam: D shows its depth picture (the player green), Up/Down tilt it, L changes the LED.
//!
//! usage: kinect-view [--camera N | --kinect] [--models DIR]

use std::error::Error;
use std::path::PathBuf;
use std::time::Instant;

use minifb::{Key, KeyRepeat, Window, WindowOptions};
use xenrust_kinect::Kinect;
use xenrust_kinect::frame::joint::*;
use xenrust_kinect::joints::project;
use xenrust_kinect::kinect360::{Led, TILT_MAX};
use xenrust_kinect::pose::{HEIGHT, WIDTH};

const LEDS: [Led; 6] = [
    Led::Green,
    Led::Red,
    Led::Yellow,
    Led::BlinkGreen,
    Led::BlinkRedYellow,
    Led::Off,
];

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
    const USAGE: &str = "usage: kinect-view [--camera N | --kinect] [--models DIR]";
    let (mut camera, mut models, mut sensor) = (0u32, PathBuf::from("models"), false);
    let mut explicit_models = false;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if flag == "--help" || flag == "-h" {
            println!("{USAGE}");
            return Ok(());
        }
        if flag == "--kinect" {
            sensor = true;
            continue;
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
            "--models" => {
                models = value.into();
                explicit_models = true;
            }
            _ => return Err(format!("unknown argument {flag}; {USAGE}").into()),
        }
    }
    if !explicit_models
        && !models.join("pose_detector.onnx").is_file()
        && let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for cand in [
            dir.join("models"),
            dir.join("..").join("models"),
            dir.join("..").join("..").join("models"),
        ] {
            if cand.join("pose_detector.onnx").is_file() {
                models = cand;
                break;
            }
        }
    }
    let mut kinect = if sensor {
        Kinect::open_sensor(&models).or_else(|e| {
            eprintln!(
                "kinect-view: Kinect 360 unavailable ({e}); falling back to webcam #{camera}"
            );
            Kinect::open(camera, &models)
        })?
    } else {
        Kinect::open(camera, &models)?
    };
    if let Some(e) = kinect.sensor().and_then(|k| k.motor_error()) {
        eprintln!("kinect-view: no motor or LED ({e})");
    }
    let mut window = Window::new("XenRust Kinect", WIDTH, HEIGHT, WindowOptions::default())?;
    window.set_target_fps(0); // paced by the camera
    let mut buf = vec![0u32; WIDTH * HEIGHT];
    let (mut second, mut printed) = (Instant::now(), Instant::now());
    // Over the current second: frames, latency sum, frames with a person, hip distance sum.
    let (mut frames, mut ms, mut seen, mut z) = (0u32, 0f32, 0u32, 0f32);
    let (mut show_depth, mut tilt, mut led) = (false, 0i32, 0usize);
    if let Some(Ok(m)) = kinect.sensor().map(|k| k.motor_state()) {
        tilt = m.tilt_deg.round() as i32;
    }
    while window.is_open() && !window.is_key_down(Key::Escape) {
        if let Some(k) = kinect.sensor() {
            let pressed = |key| window.is_key_pressed(key, KeyRepeat::No);
            let step = i32::from(pressed(Key::Up)) - i32::from(pressed(Key::Down));
            if step != 0 {
                tilt = (tilt + 2 * step).clamp(-TILT_MAX, TILT_MAX);
                if let Err(e) = k.set_tilt(tilt) {
                    eprintln!("kinect-view: tilt: {e}");
                }
            }
            if pressed(Key::L) {
                led = (led + 1) % LEDS.len();
                if let Err(e) = k.set_led(LEDS[led]) {
                    eprintln!("kinect-view: LED: {e}");
                }
            }
            show_depth ^= pressed(Key::D);
        }
        let f = kinect.next_frame()?;
        match &f.depth {
            // The game's depth picture is already mirrored: near white, far dark, player green.
            Some(d) if show_depth => {
                for (y, row) in buf.chunks_mut(WIDTH).enumerate() {
                    for (x, px) in row.iter_mut().enumerate() {
                        let v = d[(y / 2) * (WIDTH / 2) + x / 2];
                        let mm = u32::from(v >> 3);
                        let grey = if mm == 0 { 0 } else { 255 - (mm / 32).min(255) };
                        *px = if v & 7 != 0 {
                            ((grey / 2) << 16) | (grey << 8) | (grey / 2)
                        } else {
                            (grey << 16) | (grey << 8) | grey
                        };
                    }
                }
            }
            _ => {
                for (y, row) in buf.chunks_mut(WIDTH).enumerate() {
                    for (x, px) in row.iter_mut().enumerate() {
                        let p = &f.rgb[(y * WIDTH + WIDTH - 1 - x) * 3..][..3];
                        *px = u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]);
                    }
                }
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
            let motor = match kinect.sensor().map(|k| k.motor_state()) {
                Some(Ok(m)) => format!(
                    " - motor {:.0}° (pedido {tilt}°) - accel {:.2} {:.2} {:.2} g - D/Arriba/Abajo/L",
                    m.tilt_deg, m.accel[0], m.accel[1], m.accel[2]
                ),
                Some(Err(_)) => " - sin motor - D profundidad".into(),
                None => String::new(),
            };
            let status = format!(
                "XenRust Kinect - {:.0} esqueletos/s - {:.0} ms - cadera a {}{motor}",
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
