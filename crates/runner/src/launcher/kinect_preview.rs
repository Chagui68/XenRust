//! Native Xbox 360-styled live Camera & Kinect 360 Skeleton Preview (`xenrust kinect-view`).
//!
//! Runs directly inside `xenrust.exe` / `kinect_sports_native.exe` / `jd2015_native.exe` with no
//! external `cargo` or separate binary needed. Opens the window immediately, initializes Kinect
//! (falling back automatically to the chosen webcam if no Kinect 360 USB is plugged in), and
//! renders mirrored RGB / IR depth + 20-joint skeleton overlay + live FPS, latency, distance,
//! tilt motor and LED controls.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, vec2,
};
use xenrust_kinect::Kinect;
use xenrust_kinect::frame::joint::*;
use xenrust_kinect::joints::project;
use xenrust_kinect::kinect360::{Led, TILT_MAX};
use xenrust_kinect::pose::{HEIGHT, WIDTH};

use super::theme::{
    CARD_BG, ERR_RED, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, WARN_AMBER, XBOX_DARK_GREEN,
    XBOX_GREEN, XBOX_LIME, badge, paint_xbox360_backdrop, secondary_button, xbox_button,
};

const LEDS: [(&str, Led); 6] = [
    ("Verde", Led::Green),
    ("Rojo", Led::Red),
    ("Amarillo", Led::Yellow),
    ("Parpadeo Verde", Led::BlinkGreen),
    ("Parpadeo R/A", Led::BlinkRedYellow),
    ("Apagado", Led::Off),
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

#[derive(Clone)]
struct PreviewConfig {
    prefer_kinect: bool,
    camera_index: u32,
    models_dir: PathBuf,
}

enum ControlCmd {
    TiltDelta(i32),
    TiltZero,
    CycleLed,
    ToggleDepth,
}

#[derive(Default)]
struct SharedPreview {
    rgba: Vec<u8>,
    frame_seq: u64,
    initializing: bool,
    error: Option<String>,
    notice: Option<String>,
    source_label: String,
    has_sensor: bool,
    has_depth: bool,
    show_depth: bool,
    fps: f32,
    latency_ms: f32,
    hip_z_m: Option<f32>,
    motor_tilt_deg: Option<f32>,
    led_idx: usize,
    pending_cmds: Vec<ControlCmd>,
    stop: bool,
}

fn joint_color(joint: usize, state: u32) -> [u8; 3] {
    if state != 2 {
        return [0x90, 0x98, 0x94];
    }
    match joint {
        SHOULDER_L..=HAND_L | HIP_L..=FOOT_L => [0x30, 0xF0, 0xFF],
        SHOULDER_R..=HAND_R | HIP_R..=FOOT_R => [0xFF, 0x48, 0xE0],
        _ => [0xFF, 0xFF, 0xFF],
    }
}

fn set_px(rgba: &mut [u8], x: i32, y: i32, rgb: [u8; 3]) {
    if (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y) {
        let o = (y as usize * WIDTH + x as usize) * 4;
        rgba[o] = rgb[0];
        rgba[o + 1] = rgb[1];
        rgba[o + 2] = rgb[2];
        rgba[o + 3] = 255;
    }
}

fn draw_dot(rgba: &mut [u8], (x, y): (f32, f32), rgb: [u8; 3]) {
    let (cx, cy) = (x.round() as i32, y.round() as i32);
    for dy in -4..=4 {
        for dx in -4..=4 {
            let d2 = dx * dx + dy * dy;
            if d2 <= 16 {
                let col = if d2 >= 10 { [0x0A, 0x12, 0x0E] } else { rgb };
                set_px(rgba, cx + dx, cy + dy, col);
            }
        }
    }
}

fn draw_line(rgba: &mut [u8], (x0, y0): (f32, f32), (x1, y1): (f32, f32), rgb: [u8; 3]) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).clamp(1.0, 2000.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let px = (x0 + (x1 - x0) * t).round() as i32;
        let py = (y0 + (y1 - y0) * t).round() as i32;
        set_px(rgba, px, py, rgb);
        set_px(rgba, px + 1, py, rgb);
    }
}

fn spawn_capture_worker(cfg: PreviewConfig, shared: Arc<Mutex<SharedPreview>>, ctx: egui::Context) {
    {
        let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
        st.initializing = true;
        st.error = None;
        st.notice = None;
        st.stop = false;
        st.source_label = if cfg.prefer_kinect {
            "Iniciando Kinect 360 USB / BlazePose ONNX...".into()
        } else {
            format!("Iniciando Webcam #{} / BlazePose ONNX...", cfg.camera_index)
        };
    }
    ctx.request_repaint();

    std::thread::spawn(move || {
        let mut notice: Option<String> = None;
        let opened = if cfg.prefer_kinect {
            match Kinect::open_sensor(&cfg.models_dir) {
                Ok(k) => Ok((k, "Kinect for Xbox 360 (WinUSB)".to_string())),
                Err(sensor_err) => {
                    notice = Some(format!(
                        "Kinect 360 USB no disponible ({sensor_err}). Usando Webcam #{} como respaldo.",
                        cfg.camera_index
                    ));
                    Kinect::open(cfg.camera_index, &cfg.models_dir)
                        .map(|k| (k, format!("Webcam #{} (respaldo)", cfg.camera_index)))
                        .map_err(|cam_err| {
                            format!(
                                "No se pudo abrir ni Kinect 360 ni Webcam #{}.\n• Kinect 360: {sensor_err}\n• Webcam: {cam_err}\n• Modelos ONNX: {}",
                                cfg.camera_index,
                                cfg.models_dir.display()
                            )
                        })
                }
            }
        } else {
            Kinect::open(cfg.camera_index, &cfg.models_dir)
                .map(|k| (k, format!("Webcam #{}", cfg.camera_index)))
                .map_err(|cam_err| {
                    format!(
                        "No se pudo abrir Webcam #{}.\n• Error: {cam_err}\n• Modelos ONNX: {}",
                        cfg.camera_index,
                        cfg.models_dir.display()
                    )
                })
        };

        let (mut kinect, source_label) = match opened {
            Ok(v) => v,
            Err(err_msg) => {
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                st.initializing = false;
                st.error = Some(err_msg);
                st.notice = notice;
                ctx.request_repaint();
                return;
            }
        };

        let mut tilt: i32 = kinect
            .sensor()
            .and_then(|k| k.motor_state().ok())
            .map_or(0, |m| m.tilt_deg.round() as i32);
        let has_sensor = kinect.sensor().is_some();
        if let Some(e) = kinect.sensor().and_then(|k| k.motor_error()) {
            notice = Some(format!("Kinect conectado sin control de motor/LED ({e})."));
        }

        {
            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
            st.initializing = false;
            st.error = None;
            st.notice = notice;
            st.source_label = source_label;
            st.has_sensor = has_sensor;
            st.motor_tilt_deg = has_sensor.then_some(tilt as f32);
        }
        ctx.request_repaint();

        let mut rgba = vec![0u8; WIDTH * HEIGHT * 4];
        let mut second = Instant::now();
        let (mut frames, mut ms_sum) = (0u32, 0.0f32);
        let (mut show_depth, mut led_idx) = (false, 0usize);

        loop {
            let cmds: Vec<ControlCmd> = {
                let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                if st.stop {
                    break;
                }
                std::mem::take(&mut st.pending_cmds)
            };
            for cmd in cmds {
                match cmd {
                    ControlCmd::ToggleDepth => show_depth = !show_depth,
                    ControlCmd::TiltDelta(d) => {
                        if let Some(k) = kinect.sensor() {
                            tilt = (tilt + d).clamp(-TILT_MAX, TILT_MAX);
                            let _ = k.set_tilt(tilt);
                        }
                    }
                    ControlCmd::TiltZero => {
                        if let Some(k) = kinect.sensor() {
                            tilt = 0;
                            let _ = k.set_tilt(0);
                        }
                    }
                    ControlCmd::CycleLed => {
                        if let Some(k) = kinect.sensor() {
                            led_idx = (led_idx + 1) % LEDS.len();
                            let _ = k.set_led(LEDS[led_idx].1);
                        }
                    }
                }
            }

            let frame = match kinect.next_frame() {
                Ok(f) => f,
                Err(e) => {
                    let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
                    st.error = Some(format!("Error leyendo fotograma de cámara: {e}"));
                    ctx.request_repaint();
                    break;
                }
            };

            let has_depth = frame.depth.is_some();
            match &frame.depth {
                Some(d) if show_depth => {
                    for y in 0..HEIGHT {
                        for x in 0..WIDTH {
                            let v = d[(y / 2) * (WIDTH / 2) + x / 2];
                            let mm = u32::from(v >> 3);
                            let grey = if mm == 0 {
                                0u8
                            } else {
                                (255u32.saturating_sub((mm / 32).min(255))) as u8
                            };
                            let o = (y * WIDTH + x) * 4;
                            if v & 7 != 0 {
                                rgba[o] = grey / 2;
                                rgba[o + 1] = grey;
                                rgba[o + 2] = grey / 2;
                            } else {
                                rgba[o] = grey;
                                rgba[o + 1] = grey;
                                rgba[o + 2] = grey;
                            }
                            rgba[o + 3] = 255;
                        }
                    }
                }
                _ => {
                    for y in 0..HEIGHT {
                        for x in 0..WIDTH {
                            let src = (y * WIDTH + (WIDTH - 1 - x)) * 3;
                            let dst = (y * WIDTH + x) * 4;
                            rgba[dst] = frame.rgb[src];
                            rgba[dst + 1] = frame.rgb[src + 1];
                            rgba[dst + 2] = frame.rgb[src + 2];
                            rgba[dst + 3] = 255;
                        }
                    }
                }
            }

            let s = &frame.skeletons.skeletons[0];
            let hip_z_m = if s.state == 2 {
                let at = |j: usize| {
                    let [u, v] = project(s.joints[j]);
                    ((WIDTH - 1) as f32 - u, v)
                };
                for (a, b) in BONES {
                    draw_line(&mut rgba, at(a), at(b), [0xD4, 0xEA, 0xDC]);
                }
                for (j, &state) in s.joint_states.iter().enumerate() {
                    draw_dot(&mut rgba, at(j), joint_color(j, state));
                }
                Some(s.position[2])
            } else {
                None
            };

            frames += 1;
            ms_sum += frame.latency.as_secs_f32() * 1000.0;

            let mut st = shared.lock().unwrap_or_else(|e| e.into_inner());
            st.rgba.clear();
            st.rgba.extend_from_slice(&rgba);
            st.frame_seq = st.frame_seq.wrapping_add(1);
            st.has_depth = has_depth;
            st.show_depth = show_depth && has_depth;
            st.hip_z_m = hip_z_m;
            st.led_idx = led_idx;
            let elapsed = second.elapsed();
            if elapsed >= Duration::from_millis(500) {
                st.fps = frames as f32 / elapsed.as_secs_f32();
                st.latency_ms = ms_sum / frames.max(1) as f32;
                if let Some(Ok(m)) = kinect.sensor().map(|k| k.motor_state()) {
                    st.motor_tilt_deg = Some(m.tilt_deg);
                }
                second = Instant::now();
                frames = 0;
                ms_sum = 0.0;
            }
            drop(st);
            ctx.request_repaint();
        }
    });
}

struct KinectPreviewApp {
    cfg: PreviewConfig,
    shared: Arc<Mutex<SharedPreview>>,
    tex: Option<TextureHandle>,
    uploaded_seq: u64,
}

impl Drop for KinectPreviewApp {
    fn drop(&mut self) {
        self.shared.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
    }
}

impl eframe::App for KinectPreviewApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        paint_xbox360_backdrop(ui.painter(), full);

        // Keyboard shortcuts: Esc closes, D toggles depth, Up/Down/Home tilt motor, L cycles LED.
        ctx.input(|i| {
            if i.key_pressed(egui::Key::Escape) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if i.key_pressed(egui::Key::D) {
                st.pending_cmds.push(ControlCmd::ToggleDepth);
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                st.pending_cmds.push(ControlCmd::TiltDelta(2));
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                st.pending_cmds.push(ControlCmd::TiltDelta(-2));
            }
            if i.key_pressed(egui::Key::Home) {
                st.pending_cmds.push(ControlCmd::TiltZero);
            }
            if i.key_pressed(egui::Key::L) {
                st.pending_cmds.push(ControlCmd::CycleLed);
            }
        });

        let (
            initializing,
            error,
            notice,
            source_label,
            has_sensor,
            has_depth,
            show_depth,
            fps,
            latency_ms,
            hip_z_m,
            motor_tilt,
            led_idx,
            frame_seq,
        ) = {
            let st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if st.frame_seq != self.uploaded_seq && st.rgba.len() == WIDTH * HEIGHT * 4 {
                let ci = egui::ColorImage::from_rgba_unmultiplied([WIDTH, HEIGHT], &st.rgba);
                match &mut self.tex {
                    Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                    None => {
                        self.tex = Some(ctx.load_texture(
                            "kinect_live_preview",
                            ci,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
                self.uploaded_seq = st.frame_seq;
            }
            (
                st.initializing,
                st.error.clone(),
                st.notice.clone(),
                st.source_label.clone(),
                st.has_sensor,
                st.has_depth,
                st.show_depth,
                st.fps,
                st.latency_ms,
                st.hip_z_m,
                st.motor_tilt_deg,
                st.led_idx,
                st.frame_seq,
            )
        };

        let mut retry = false;
        let mut toggle_depth = false;
        let mut tilt_delta = 0i32;
        let mut tilt_zero = false;
        let mut cycle_led = false;

        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // Header strip.
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("XenRust — Prueba en vivo de Cámara y Esqueleto")
                            .size(17.5)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        badge(
                            ui,
                            &format!("{fps:.0} FPS · {latency_ms:.0} ms"),
                            XBOX_LIME,
                            XBOX_DARK_GREEN,
                        );
                        if let Some(z) = hip_z_m {
                            badge(
                                ui,
                                &format!("Jugador: {z:.2} m"),
                                XBOX_LIME,
                                Color32::from_rgb(0x16, 0x33, 0x1D),
                            );
                        } else if frame_seq > 0 {
                            badge(
                                ui,
                                "Sin jugador en cuadro",
                                WARN_AMBER,
                                Color32::from_rgb(0x3A, 0x28, 0x0E),
                            );
                        }
                    });
                });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Fuente: {source_label}"))
                            .size(12.0)
                            .color(TEXT_SECONDARY),
                    );
                    if let Some(deg) = motor_tilt {
                        ui.label(
                            RichText::new(format!(
                                "  ·  Motor: {deg:.0}°  ·  LED: {}",
                                LEDS[led_idx].0
                            ))
                            .size(12.0)
                            .color(XBOX_GREEN),
                        );
                    }
                });

                if let Some(n) = &notice {
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(Color32::from_rgba_unmultiplied(0x46, 0x30, 0x0E, 210))
                        .stroke(Stroke::new(1.0, WARN_AMBER))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(n).size(11.8).color(WARN_AMBER));
                        });
                }

                ui.add_space(8.0);
                // Main 4:3 video viewport.
                let avail_w = ui.available_width().max(320.0);
                let avail_h = (ui.available_height() - 48.0).max(240.0);
                let aspect = WIDTH as f32 / HEIGHT as f32;
                let (vw, vh) = if avail_w / avail_h > aspect {
                    (avail_h * aspect, avail_h)
                } else {
                    (avail_w, avail_w / aspect)
                };

                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(vw, vh), Sense::hover());
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(10), CARD_BG);
                    if let Some(err) = &error {
                        let inner = rect.shrink(24.0);
                        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(40.0);
                                ui.label(
                                    RichText::new("No se pudo iniciar la captura")
                                        .size(18.0)
                                        .strong()
                                        .color(ERR_RED),
                                );
                                ui.add_space(10.0);
                                ui.label(RichText::new(err).size(12.5).color(TEXT_PRIMARY));
                                ui.add_space(16.0);
                                if xbox_button(ui, "Reintentar").clicked() {
                                    retry = true;
                                }
                            });
                        });
                    } else if let Some(tex) = &self.tex {
                        egui::Image::new(tex)
                            .corner_radius(CornerRadius::same(10))
                            .paint_at(ui, rect);
                    } else {
                        let c = rect.center();
                        ui.painter().text(
                            Pos2::new(c.x, c.y - 10.0),
                            Align2::CENTER_CENTER,
                            if initializing {
                                "Cargando modelos BlazePose ONNX y abriendo cámara..."
                            } else {
                                "Esperando primer fotograma..."
                            },
                            FontId::proportional(15.0),
                            TEXT_PRIMARY,
                        );
                        ui.painter().text(
                            Pos2::new(c.x, c.y + 16.0),
                            Align2::CENTER_CENTER,
                            "Esto suele tardar 1–3 segundos la primera vez.",
                            FontId::proportional(12.0),
                            TEXT_MUTED,
                        );
                    }
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(10),
                        Stroke::new(1.4, if error.is_some() { ERR_RED } else { XBOX_GREEN }),
                        StrokeKind::Inside,
                    );
                });

                ui.add_space(8.0);
                // Bottom control bar.
                ui.horizontal_wrapped(|ui| {
                    if has_depth
                        && xbox_button(
                            ui,
                            if show_depth {
                                "Ver Cámara RGB (D)"
                            } else {
                                "Ver Profundidad IR (D)"
                            },
                        )
                        .clicked()
                    {
                        toggle_depth = true;
                    }
                    if has_sensor {
                        if secondary_button(ui, "Inclinar +2° (↑)").clicked() {
                            tilt_delta = 2;
                        }
                        if secondary_button(ui, "Nivelar 0° (Home)").clicked() {
                            tilt_zero = true;
                        }
                        if secondary_button(ui, "Inclinar -2° (↓)").clicked() {
                            tilt_delta = -2;
                        }
                        if secondary_button(ui, "Cambiar LED (L)").clicked() {
                            cycle_led = true;
                        }
                    }
                    if error.is_some() && xbox_button(ui, "Reintentar").clicked() {
                        retry = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if secondary_button(ui, "Cerrar (Esc)").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
            });

        if toggle_depth || tilt_delta != 0 || tilt_zero || cycle_led {
            let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if toggle_depth {
                st.pending_cmds.push(ControlCmd::ToggleDepth);
            }
            if tilt_delta != 0 {
                st.pending_cmds.push(ControlCmd::TiltDelta(tilt_delta));
            }
            if tilt_zero {
                st.pending_cmds.push(ControlCmd::TiltZero);
            }
            if cycle_led {
                st.pending_cmds.push(ControlCmd::CycleLed);
            }
        }
        if retry {
            let shared = Arc::clone(&self.shared);
            spawn_capture_worker(self.cfg.clone(), shared, ctx);
        }
    }
}

/// Runs the standalone native Xbox 360 Camera & Skeleton preview window.
pub fn run(
    prefer_kinect: bool,
    camera_index: u32,
    models_dir: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = PreviewConfig {
        prefer_kinect,
        camera_index,
        models_dir,
    };
    let viewport = egui::ViewportBuilder::default()
        .with_title("XenRust — Prueba de Cámara y Esqueleto Kinect")
        .with_inner_size([740.0, 620.0])
        .with_min_inner_size([560.0, 480.0])
        .with_resizable(true);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "XenRust Kinect Preview",
        options,
        Box::new(move |cc| {
            super::apply_xbox360_visuals(&cc.egui_ctx);
            let shared = Arc::new(Mutex::new(SharedPreview::default()));
            spawn_capture_worker(cfg.clone(), Arc::clone(&shared), cc.egui_ctx.clone());
            Ok(Box::new(KinectPreviewApp {
                cfg,
                shared,
                tex: None,
                uploaded_seq: 0,
            }))
        }),
    )
    .map_err(|e| e.to_string().into())
}
