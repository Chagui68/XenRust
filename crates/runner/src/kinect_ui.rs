//! In-process Xbox 360 Kinect Guide & Kinect Tuner overlay rendered directly onto the 1280x720
//! game frame when the game calls `XamShowNuiGuideUI` (`0x0356`) or `XamShowNuiTroubleshooterUI`
//! (`0x046B`).
//!
//! - **Kinect Guide (`0x0356`)**: 3 tabs — framing Guide, Manual tilt config, and Auto tilt config.
//! - **Kinect Tuner (`0x046B`)**: Automatic tilt configuration only (launched by `Y` on the title
//!   screen or "Troubleshooter" / "Kinect Config" in the pause menu).

use xenrust_kernel::{KinectMotorCmd, KinectPreview, KinectUiMode};
use xenrust_kinect::frame::{Skeleton, SkeletonFrame, joint};

/// Tabs inside the Kinect Guide overlay (`0x0356`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GuideTab {
    #[default]
    Guide,
    Manual,
    Auto,
}

impl GuideTab {
    pub fn next(self) -> Self {
        match self {
            Self::Guide => Self::Manual,
            Self::Manual => Self::Auto,
            Self::Auto => Self::Guide,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Guide => Self::Auto,
            Self::Manual => Self::Guide,
            Self::Auto => Self::Manual,
        }
    }
}

/// Interactive state for the overlay while it is open in `WindowApp`.
#[derive(Debug, Default)]
pub struct KinectOverlayState {
    pub tab: GuideTab,
    pub selected: usize,
    pub hover: Option<(f32, f32)>,
    pub last_pad_buttons: u16,
    pub tick: u64,
    active_mode: KinectUiMode,
}

/// Action produced by a click, key press, or gamepad button inside the overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAction {
    None,
    Close,
    Motor(KinectMotorCmd),
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x as f32
            && px < (self.x + self.w) as f32
            && py >= self.y as f32
            && py < (self.y + self.h) as f32
    }
}

#[derive(Debug, Clone, Copy)]
struct ButtonDef {
    rect: Rect,
    label: &'static str,
    accent: bool,
    kind: ButtonKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    Tab(GuideTab),
    TiltUp,
    TiltLevel,
    TiltDown,
    AutoTune,
    Close,
}

struct Layout {
    card: Rect,
    header: Rect,
    cam: Rect,
    panel: Rect,
    tabs: Vec<ButtonDef>,
    actions: Vec<ButtonDef>,
}

const GREEN: [u8; 4] = [0x5D, 0xC2, 0x1E, 0xFF];
const DEEP_GREEN: [u8; 4] = [0x10, 0x7C, 0x10, 0xFF];
const CARD_BG: [u8; 4] = [0x12, 0x18, 0x14, 0xF2];
const PANEL_BG: [u8; 4] = [0x1A, 0x23, 0x1D, 0xFF];
const BTN_BG: [u8; 4] = [0x24, 0x30, 0x28, 0xFF];
const BTN_SEL: [u8; 4] = [0x2B, 0x6A, 0x1E, 0xFF];
const BORDER: [u8; 4] = [0x3D, 0x52, 0x42, 0xFF];
const WHITE: [u8; 4] = [0xF2, 0xF6, 0xF2, 0xFF];
const SILVER: [u8; 4] = [0xB8, 0xC4, 0xBA, 0xFF];
const ORANGE: [u8; 4] = [0xE8, 0x8A, 0x2C, 0xFF];
const CYAN: [u8; 4] = [0x40, 0xE0, 0xD0, 0xFF];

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

impl KinectOverlayState {
    /// Syncs tab and selection when a new overlay opens (`Guide` vs `Tuner`).
    pub fn sync_mode(&mut self, mode: KinectUiMode) {
        if mode != self.active_mode {
            self.active_mode = mode;
            self.selected = 0;
            self.tab = match mode {
                KinectUiMode::Tuner => GuideTab::Auto,
                KinectUiMode::Guide | KinectUiMode::None => GuideTab::Guide,
            };
        }
    }

    pub fn move_selection(&mut self, mode: KinectUiMode, delta: isize) {
        let count = action_count(mode, self.tab);
        if count == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(count as isize);
        self.selected = next as usize;
    }

    pub fn select_tab(&mut self, mode: KinectUiMode, tab: GuideTab) {
        if mode == KinectUiMode::Guide {
            self.tab = tab;
            self.selected = 0;
        }
    }

    pub fn activate_selected(&mut self, mode: KinectUiMode) -> OverlayAction {
        let layout = compute_layout(1280, 720, mode, self.tab);
        let Some(btn) = layout.actions.get(self.selected) else {
            return OverlayAction::None;
        };
        self.trigger_button(mode, btn.kind)
    }

    pub fn handle_click(
        &mut self,
        mode: KinectUiMode,
        frame_w: u32,
        frame_h: u32,
        px: f32,
        py: f32,
    ) -> OverlayAction {
        let layout = compute_layout(frame_w, frame_h, mode, self.tab);
        for btn in &layout.tabs {
            if btn.rect.contains(px, py) {
                return self.trigger_button(mode, btn.kind);
            }
        }
        for (i, btn) in layout.actions.iter().enumerate() {
            if btn.rect.contains(px, py) {
                self.selected = i;
                return self.trigger_button(mode, btn.kind);
            }
        }
        OverlayAction::None
    }

    fn trigger_button(&mut self, mode: KinectUiMode, kind: ButtonKind) -> OverlayAction {
        match kind {
            ButtonKind::Tab(t) => {
                self.select_tab(mode, t);
                OverlayAction::None
            }
            ButtonKind::TiltUp => OverlayAction::Motor(KinectMotorCmd::TiltStep(2)),
            ButtonKind::TiltLevel => OverlayAction::Motor(KinectMotorCmd::Level),
            ButtonKind::TiltDown => OverlayAction::Motor(KinectMotorCmd::TiltStep(-2)),
            ButtonKind::AutoTune => OverlayAction::Motor(KinectMotorCmd::AutoTune),
            ButtonKind::Close => OverlayAction::Close,
        }
    }
}

fn action_count(mode: KinectUiMode, tab: GuideTab) -> usize {
    match (mode, tab) {
        (KinectUiMode::Guide, GuideTab::Guide) => 3,
        (KinectUiMode::Guide, GuideTab::Manual) => 4,
        (KinectUiMode::Guide, GuideTab::Auto) | (KinectUiMode::Tuner, _) => 2,
        (KinectUiMode::None, _) => 0,
    }
}

fn compute_layout(w: u32, h: u32, mode: KinectUiMode, tab: GuideTab) -> Layout {
    let (wi, hi) = (w as i32, h as i32);
    let card_w = (wi * 82 / 100).clamp(560, 1060).min(wi - 24);
    let card_h = (hi * 82 / 100).clamp(360, 600).min(hi - 24);
    let cx = (wi - card_w) / 2;
    let cy = (hi - card_h) / 2;
    let card = Rect {
        x: cx,
        y: cy,
        w: card_w,
        h: card_h,
    };
    let header_h = 56;
    let header = Rect {
        x: cx,
        y: cy,
        w: card_w,
        h: header_h,
    };
    let pad = 20;
    let body_y = cy + header_h + pad;
    let body_h = card_h - header_h - pad * 2;
    let cam_w = ((card_w - pad * 3) * 56 / 100).max(240);
    let cam_h = (cam_w * 3 / 4).min(body_h - 44);
    let cam = Rect {
        x: cx + pad,
        y: body_y,
        w: cam_w,
        h: cam_h,
    };
    let panel_x = cam.x + cam.w + pad;
    let panel = Rect {
        x: panel_x,
        y: body_y,
        w: (cx + card_w - pad) - panel_x,
        h: body_h,
    };

    let mut tabs = Vec::new();
    if mode == KinectUiMode::Guide {
        let tab_w = 112;
        let tab_h = 34;
        let gap = 8;
        let start_x = cx + card_w - pad - (tab_w * 3 + gap * 2);
        let tab_y = cy + (header_h - tab_h) / 2;
        for (i, (label, t)) in [
            ("1 GUIDE", GuideTab::Guide),
            ("2 MANUAL", GuideTab::Manual),
            ("3 AUTO", GuideTab::Auto),
        ]
        .into_iter()
        .enumerate()
        {
            tabs.push(ButtonDef {
                rect: Rect {
                    x: start_x + i as i32 * (tab_w + gap),
                    y: tab_y,
                    w: tab_w,
                    h: tab_h,
                },
                label,
                accent: tab == t,
                kind: ButtonKind::Tab(t),
            });
        }
    }

    let btn_h = 40;
    let btn_gap = 10;
    let bx = panel.x + 14;
    let bw = (panel.w - 28).max(120);
    let make_buttons = |defs: &[(&'static str, bool, ButtonKind)]| -> Vec<ButtonDef> {
        let total_h = defs.len() as i32 * btn_h + (defs.len().saturating_sub(1)) as i32 * btn_gap;
        let start_y = panel.y + panel.h - 14 - total_h;
        defs.iter()
            .enumerate()
            .map(|(i, &(label, accent, kind))| ButtonDef {
                rect: Rect {
                    x: bx,
                    y: start_y + i as i32 * (btn_h + btn_gap),
                    w: bw,
                    h: btn_h,
                },
                label,
                accent,
                kind,
            })
            .collect()
    };

    let actions = match (mode, tab) {
        (KinectUiMode::Guide, GuideTab::Guide) => make_buttons(&[
            (
                "MANUAL TILT CONFIG",
                false,
                ButtonKind::Tab(GuideTab::Manual),
            ),
            ("AUTO TILT CONFIG", true, ButtonKind::Tab(GuideTab::Auto)),
            ("RESUME GAME (ESC)", false, ButtonKind::Close),
        ]),
        (KinectUiMode::Guide, GuideTab::Manual) => make_buttons(&[
            ("TILT UP  (+2 DEG)", false, ButtonKind::TiltUp),
            ("LEVEL SENSOR (0 DEG)", false, ButtonKind::TiltLevel),
            ("TILT DOWN (-2 DEG)", false, ButtonKind::TiltDown),
            ("RESUME GAME (ESC)", false, ButtonKind::Close),
        ]),
        (KinectUiMode::Guide, GuideTab::Auto) | (KinectUiMode::Tuner, _) => make_buttons(&[
            ("RUN AUTO TILT (ENTER)", true, ButtonKind::AutoTune),
            ("RESUME GAME (ESC)", false, ButtonKind::Close),
        ]),
        (KinectUiMode::None, _) => Vec::new(),
    };

    Layout {
        card,
        header,
        cam,
        panel,
        tabs,
        actions,
    }
}

/// Draws the pause pose's countdown (`percent` of it done) at the bottom of a game frame.
pub fn render_pause_countdown(rgba: &mut [u8], w: u32, h: u32, percent: u8) {
    if rgba.len() < (w as usize) * (h as usize) * 4 {
        return;
    }
    let (w, h) = (w as i32, h as i32);
    let mut canvas = Canvas { rgba, w, h };
    let card = Rect {
        x: (w - 360) / 2,
        y: h - 130,
        w: 360,
        h: 80,
    };
    canvas.fill_rect(card, CARD_BG);
    canvas.stroke_rect(card, 2, GREEN);
    let text = Rect { h: 44, ..card };
    canvas.draw_text_centered(text, 3, "HOLD TO PAUSE", WHITE);
    let bar = Rect {
        x: card.x + 20,
        y: card.y + 48,
        w: card.w - 40,
        h: 16,
    };
    canvas.stroke_rect(bar, 2, WHITE);
    let done = Rect {
        w: bar.w * i32::from(percent.min(100)) / 100,
        ..bar
    };
    canvas.fill_rect(done, GREEN);
}

/// Composites the Kinect Guide or Kinect Tuner overlay onto a 1280x720 (or arbitrary) RGBA8 frame.
pub fn render_overlay(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    mode: KinectUiMode,
    state: &KinectOverlayState,
    preview: &KinectPreview,
    skel_frame: &SkeletonFrame,
) {
    if mode == KinectUiMode::None || rgba.len() < (w as usize) * (h as usize) * 4 {
        return;
    }
    let mut canvas = Canvas {
        rgba,
        w: w as i32,
        h: h as i32,
    };

    // Dim the live game frame behind the Xbox 360 system UI.
    for px in canvas.rgba.as_chunks_mut::<4>().0 {
        px[0] = (u16::from(px[0]) * 64 / 255) as u8;
        px[1] = (u16::from(px[1]) * 64 / 255) as u8;
        px[2] = (u16::from(px[2]) * 64 / 255) as u8;
        px[3] = 255;
    }

    let layout = compute_layout(w, h, mode, state.tab);
    canvas.fill_rect(layout.card, CARD_BG);
    canvas.stroke_rect(layout.card, 2, GREEN);
    canvas.fill_rect(layout.header, DEEP_GREEN);

    let title = match mode {
        KinectUiMode::Guide => "KINECT GUIDE",
        KinectUiMode::Tuner => "KINECT TUNER  -  AUTO CONFIG",
        KinectUiMode::None => "",
    };
    canvas.draw_text(layout.header.x + 20, layout.header.y + 18, 3, title, WHITE);

    // Header tabs (Kinect Guide only).
    for btn in &layout.tabs {
        let hovered = state
            .hover
            .is_some_and(|(hx, hy)| btn.rect.contains(hx, hy));
        let bg = if btn.accent {
            GREEN
        } else if hovered {
            BTN_SEL
        } else {
            [0x0B, 0x4E, 0x0B, 0xFF]
        };
        let fg = if btn.accent {
            [0x0A, 0x14, 0x0A, 0xFF]
        } else {
            WHITE
        };
        canvas.fill_rect(btn.rect, bg);
        canvas.stroke_rect(btn.rect, 1, if btn.accent { WHITE } else { BORDER });
        canvas.draw_text_centered(btn.rect, 2, btn.label, fg);
    }

    // Left panel: mirrored live camera feed + green framing zone + skeleton.
    draw_camera_panel(&mut canvas, layout.cam, preview, skel_frame);

    // Camera footer readout bar.
    let player = skel_frame.skeletons.iter().find(|s| s.state == 2);
    let foot_y = layout.cam.y + layout.cam.h + 10;
    let player_txt = match player {
        Some(s) => format!("PLAYER: {:.2}M", s.position[2]),
        None => "PLAYER: NONE".into(),
    };
    canvas.draw_text(
        layout.cam.x,
        foot_y,
        2,
        &player_txt,
        if player.is_some() { GREEN } else { ORANGE },
    );
    let tilt_txt = match (preview.has_motor, preview.tilt_deg) {
        (true, Some(d)) => format!("TILT: {d:+.0} DEG"),
        (true, None) => "TILT: READING".into(),
        (false, _) => "NO MOTOR".into(),
    };
    canvas.draw_text(layout.cam.x + 210, foot_y, 2, &tilt_txt, WHITE);
    let light_txt = if preview.rgb.is_empty() {
        "CAM: SIM"
    } else if preview.brightness < 30 {
        "LIGHT: LOW"
    } else {
        "LIGHT: OK"
    };
    canvas.draw_text(
        layout.cam.x + layout.cam.w - 120,
        foot_y,
        2,
        light_txt,
        if !preview.rgb.is_empty() && preview.brightness < 30 {
            ORANGE
        } else {
            SILVER
        },
    );

    // Right panel: mode-specific status, checklist/gauge, and interactive buttons.
    canvas.fill_rect(layout.panel, PANEL_BG);
    canvas.stroke_rect(layout.panel, 1, BORDER);

    let px = layout.panel.x + 16;
    let py = layout.panel.y + 16;
    let pw = layout.panel.w - 32;
    match (mode, state.tab) {
        (KinectUiMode::Guide, GuideTab::Guide) => {
            canvas.draw_text(px, py, 2, "PLAY SPACE CHECKLIST", GREEN);
            let dist_ok = player.is_some_and(|s| (1.6..=3.4).contains(&s.position[2]));
            let framed_ok = player.is_some_and(is_well_framed);
            let light_ok = preview.rgb.is_empty() || preview.brightness >= 30;
            let checks = [
                (
                    player.is_some(),
                    if player.is_some() {
                        "PLAYER DETECTED"
                    } else {
                        "STEP IN FRONT OF SENSOR"
                    },
                ),
                (
                    dist_ok,
                    if dist_ok {
                        "DISTANCE GOOD (1.8-3.2M)"
                    } else {
                        "STAND 2-3M FROM KINECT"
                    },
                ),
                (
                    framed_ok,
                    if framed_ok {
                        "HEAD AND FEET FRAMED"
                    } else {
                        "ADJUST TILT FOR HEAD/FEET"
                    },
                ),
                (
                    light_ok,
                    if light_ok {
                        "ROOM LIGHTING OK"
                    } else {
                        "TOO DARK - ADD LIGHT"
                    },
                ),
                (
                    preview.has_motor,
                    if preview.has_motor {
                        "KINECT 360 SENSOR READY"
                    } else {
                        "WEBCAM / NO TILT MOTOR"
                    },
                ),
            ];
            for (i, (ok, text)) in checks.into_iter().enumerate() {
                let y = py + 32 + i as i32 * 30;
                let badge = if ok { "[OK]" } else { "[--]" };
                let col = if ok { GREEN } else { ORANGE };
                canvas.draw_text(px, y, 2, badge, col);
                canvas.draw_text(px + 54, y, 2, text, WHITE);
            }
            canvas.draw_wrapped(
                px,
                py + 196,
                pw,
                2,
                "KEYS: ARROWS/ENTER, 1-3 TABS, PGUP/PGDN TILT, ESC CLOSE",
                SILVER,
            );
        }
        (KinectUiMode::Guide, GuideTab::Manual) => {
            canvas.draw_text(px, py, 2, "MANUAL TILT CONFIG", GREEN);
            draw_tilt_gauge(
                &mut canvas,
                Rect {
                    x: px,
                    y: py + 30,
                    w: pw,
                    h: 92,
                },
                preview,
            );
            let hint = if preview.has_motor {
                "USE TILT BUTTONS OR PGUP/PGDN/HOME TO FRAME HEAD AND FEET."
            } else {
                "MOTOR CONTROL NEEDS A REAL KINECT 360 (--KINECT)."
            };
            canvas.draw_wrapped(px, py + 136, pw, 2, hint, SILVER);
        }
        (KinectUiMode::Guide, GuideTab::Auto) | (KinectUiMode::Tuner, _) => {
            canvas.draw_text(px, py, 2, "AUTOMATIC KINECT TUNER", GREEN);
            draw_tilt_gauge(
                &mut canvas,
                Rect {
                    x: px,
                    y: py + 30,
                    w: pw,
                    h: 92,
                },
                preview,
            );
            let status_hdr = if preview.tuner_running {
                let dots = match (state.tick / 10) % 4 {
                    0 => "",
                    1 => ".",
                    2 => "..",
                    _ => "...",
                };
                format!("TUNING IN PROGRESS{dots}")
            } else {
                "STATUS:".into()
            };
            canvas.draw_text(
                px,
                py + 138,
                2,
                &status_hdr,
                if preview.tuner_running { CYAN } else { GREEN },
            );
            let msg = if preview.tuner_status.is_empty() {
                "STAND 2-3M AWAY. PRESS ENTER TO AUTO-CENTER THE SENSOR."
            } else {
                &preview.tuner_status
            };
            canvas.draw_wrapped(px, py + 164, pw, 2, msg, WHITE);
            if let Some(s) = player {
                let framing = if is_well_framed(s) {
                    "FRAMING: CENTERED"
                } else {
                    "FRAMING: ADJUSTING"
                };
                canvas.draw_text(px, py + 236, 2, framing, SILVER);
            }
        }
        (KinectUiMode::None, _) => {}
    }

    // Action buttons.
    for (i, btn) in layout.actions.iter().enumerate() {
        let hovered = state
            .hover
            .is_some_and(|(hx, hy)| btn.rect.contains(hx, hy));
        let selected = i == state.selected || hovered;
        let bg = if selected {
            BTN_SEL
        } else if btn.accent {
            DEEP_GREEN
        } else {
            BTN_BG
        };
        let border = if selected { GREEN } else { BORDER };
        canvas.fill_rect(btn.rect, bg);
        canvas.stroke_rect(btn.rect, if selected { 2 } else { 1 }, border);
        canvas.draw_text_centered(btn.rect, 2, btn.label, WHITE);
    }
}

fn is_well_framed(s: &Skeleton) -> bool {
    let head = s.joints[joint::HEAD];
    let fl = s.joints[joint::FOOT_L];
    let fr = s.joints[joint::FOOT_R];
    let z = s.position[2].max(0.2);
    let head_deg = head[1].atan2(z).to_degrees();
    let foot_deg = ((fl[1] + fr[1]) * 0.5).atan2(z).to_degrees();
    let center = (head_deg + foot_deg) * 0.5;
    center.abs() < 6.0 && head_deg < 20.0 && foot_deg > -20.0
}

fn draw_tilt_gauge(canvas: &mut Canvas<'_>, r: Rect, preview: &KinectPreview) {
    canvas.fill_rect(r, [0x10, 0x16, 0x12, 0xFF]);
    canvas.stroke_rect(r, 1, BORDER);

    let deg = preview.tilt_deg.unwrap_or(0.0).clamp(-31.0, 31.0);
    let readout = match (preview.has_motor, preview.tilt_deg) {
        (true, Some(d)) => format!("ANGLE: {d:+.0} DEG  (RANGE -31..+31)"),
        (true, None) => "ANGLE: READING MOTOR...".into(),
        (false, _) => "ANGLE: N/A (NO KINECT MOTOR)".into(),
    };
    canvas.draw_text(r.x + 12, r.y + 12, 2, &readout, WHITE);

    let bar = Rect {
        x: r.x + 16,
        y: r.y + 48,
        w: (r.w - 32).max(40),
        h: 14,
    };
    canvas.fill_rect(bar, [0x22, 0x2D, 0x25, 0xFF]);
    // Center tick (0 deg).
    let mid_x = bar.x + bar.w / 2;
    canvas.fill_rect(
        Rect {
            x: mid_x - 1,
            y: bar.y - 4,
            w: 3,
            h: bar.h + 8,
        },
        SILVER,
    );
    // Current angle indicator.
    let norm = (deg + 31.0) / 62.0;
    let marker_x = bar.x + (norm * bar.w as f32).round() as i32;
    canvas.fill_rect(
        Rect {
            x: marker_x - 5,
            y: bar.y - 5,
            w: 10,
            h: bar.h + 10,
        },
        if preview.has_motor { GREEN } else { ORANGE },
    );
    canvas.draw_text(bar.x, bar.y + 20, 1, "-31", SILVER);
    canvas.draw_text(mid_x - 4, bar.y + 20, 1, "0", SILVER);
    canvas.draw_text(bar.x + bar.w - 18, bar.y + 20, 1, "+31", SILVER);
}

fn draw_camera_panel(
    canvas: &mut Canvas<'_>,
    r: Rect,
    preview: &KinectPreview,
    skel_frame: &SkeletonFrame,
) {
    canvas.fill_rect(r, [0x0A, 0x0E, 0x0B, 0xFF]);
    if preview.width > 0
        && preview.height > 0
        && preview.rgb.len() >= preview.width * preview.height * 3
    {
        let rw = r.w.max(1) as usize;
        let rh = r.h.max(1) as usize;
        for dy in 0..rh {
            let sy = dy * preview.height / rh;
            let py = r.y + dy as i32;
            if py < 0 || py >= canvas.h {
                continue;
            }
            for dx in 0..rw {
                // Mirror horizontally so moving right moves right on screen like Xbox 360.
                let sx = preview.width - 1 - (dx * preview.width / rw);
                let px = r.x + dx as i32;
                if px < 0 || px >= canvas.w {
                    continue;
                }
                let src = (sy * preview.width + sx) * 3;
                let dst = (py as usize * canvas.w as usize + px as usize) * 4;
                canvas.rgba[dst] = preview.rgb[src];
                canvas.rgba[dst + 1] = preview.rgb[src + 1];
                canvas.rgba[dst + 2] = preview.rgb[src + 2];
                canvas.rgba[dst + 3] = 255;
            }
        }
    } else {
        // Subtle diagnostic grid when no live camera RGB is streaming (e.g. simulated player).
        for gx in (r.x + 40..r.x + r.w).step_by(40) {
            canvas.fill_rect(
                Rect {
                    x: gx,
                    y: r.y,
                    w: 1,
                    h: r.h,
                },
                [0x18, 0x26, 0x1C, 0xFF],
            );
        }
        for gy in (r.y + 40..r.y + r.h).step_by(40) {
            canvas.fill_rect(
                Rect {
                    x: r.x,
                    y: gy,
                    w: r.w,
                    h: 1,
                },
                [0x18, 0x26, 0x1C, 0xFF],
            );
        }
        canvas.draw_text_centered(r, 2, "NO CAMERA VIDEO (SKELETON ONLY)", SILVER);
    }

    // Ideal player framing box (head to feet target zone).
    let guide = Rect {
        x: r.x + r.w * 20 / 100,
        y: r.y + r.h * 10 / 100,
        w: r.w * 60 / 100,
        h: r.h * 80 / 100,
    };
    canvas.stroke_rect(guide, 1, [0x5D, 0xC2, 0x1E, 0xC0]);

    // Project tracked skeleton onto the mirrored camera viewport.
    for s in &skel_frame.skeletons {
        if s.state != 2 {
            continue;
        }
        let proj = |p: [f32; 3]| -> Option<(i32, i32)> {
            let z = p[2];
            if z <= 0.1 {
                return None;
            }
            // Kinect space: +x is player's right -> mirrored screen +x!
            let nx = 0.5 + (p[0] / z) * (529.22 / 640.0);
            let ny = 0.5 - (p[1] / z) * (525.56 / 480.0);
            let x = r.x + (nx * r.w as f32).round() as i32;
            let y = r.y + (ny * r.h as f32).round() as i32;
            Some((x, y))
        };
        for &(a, b) in &BONES {
            if let (Some((x0, y0)), Some((x1, y1))) = (proj(s.joints[a]), proj(s.joints[b])) {
                let col = if s.joint_states[a] == 2 && s.joint_states[b] == 2 {
                    GREEN
                } else {
                    ORANGE
                };
                canvas.draw_line_clipped(r, x0, y0, x1, y1, col);
            }
        }
        for (idx, &j) in s.joints.iter().enumerate() {
            if let Some((x, y)) = proj(j) {
                let col = if s.joint_states[idx] == 2 {
                    CYAN
                } else {
                    ORANGE
                };
                canvas.fill_rect_clipped(
                    r,
                    Rect {
                        x: x - 3,
                        y: y - 3,
                        w: 7,
                        h: 7,
                    },
                    col,
                );
            }
        }
    }

    canvas.stroke_rect(r, 2, GREEN);
}

struct Canvas<'a> {
    rgba: &'a mut [u8],
    w: i32,
    h: i32,
}

impl Canvas<'_> {
    #[inline]
    fn put(&mut self, x: i32, y: i32, col: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let off = (y as usize * self.w as usize + x as usize) * 4;
        if col[3] == 255 {
            self.rgba[off..off + 4].copy_from_slice(&col);
        } else {
            let a = u16::from(col[3]);
            let inv = 255 - a;
            for c in 0..3 {
                self.rgba[off + c] =
                    ((u16::from(self.rgba[off + c]) * inv + u16::from(col[c]) * a) / 255) as u8;
            }
            self.rgba[off + 3] = 255;
        }
    }

    fn fill_rect(&mut self, r: Rect, col: [u8; 4]) {
        let x0 = r.x.max(0);
        let y0 = r.y.max(0);
        let x1 = (r.x + r.w).min(self.w);
        let y1 = (r.y + r.h).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                self.put(x, y, col);
            }
        }
    }

    fn fill_rect_clipped(&mut self, clip: Rect, r: Rect, col: [u8; 4]) {
        let x0 = r.x.max(clip.x).max(0);
        let y0 = r.y.max(clip.y).max(0);
        let x1 = (r.x + r.w).min(clip.x + clip.w).min(self.w);
        let y1 = (r.y + r.h).min(clip.y + clip.h).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                self.put(x, y, col);
            }
        }
    }

    fn stroke_rect(&mut self, r: Rect, t: i32, col: [u8; 4]) {
        self.fill_rect(
            Rect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: t,
            },
            col,
        );
        self.fill_rect(
            Rect {
                x: r.x,
                y: r.y + r.h - t,
                w: r.w,
                h: t,
            },
            col,
        );
        self.fill_rect(
            Rect {
                x: r.x,
                y: r.y,
                w: t,
                h: r.h,
            },
            col,
        );
        self.fill_rect(
            Rect {
                x: r.x + r.w - t,
                y: r.y,
                w: t,
                h: r.h,
            },
            col,
        );
    }

    fn draw_line_clipped(&mut self, clip: Rect, x0: i32, y0: i32, x1: i32, y1: i32, col: [u8; 4]) {
        let dx = (x1 - x0).abs();
        let dy = (y1 - y0).abs();
        let steps = dx.max(dy).max(1);
        for s in 0..=steps {
            let x = x0 + (x1 - x0) * s / steps;
            let y = y0 + (y1 - y0) * s / steps;
            if x >= clip.x && x < clip.x + clip.w && y >= clip.y && y < clip.y + clip.h {
                self.put(x, y, col);
                self.put(x + 1, y, col);
                self.put(x, y + 1, col);
            }
        }
    }

    fn draw_text(&mut self, x: i32, y: i32, scale: i32, text: &str, col: [u8; 4]) {
        let adv = 6 * scale;
        let mut cx = x;
        for ch in text.chars() {
            let rows = glyph(ch.to_ascii_uppercase());
            for (ry, &bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if (bits >> (4 - rx)) & 1 != 0 {
                        self.fill_rect(
                            Rect {
                                x: cx + rx * scale,
                                y: y + ry as i32 * scale,
                                w: scale,
                                h: scale,
                            },
                            col,
                        );
                    }
                }
            }
            cx += adv;
        }
    }

    fn draw_text_centered(&mut self, r: Rect, scale: i32, text: &str, col: [u8; 4]) {
        let tw = (text.chars().count() as i32) * 6 * scale - scale;
        let th = 7 * scale;
        let x = r.x + (r.w - tw) / 2;
        let y = r.y + (r.h - th) / 2;
        self.draw_text(x, y, scale, text, col);
    }

    fn draw_wrapped(&mut self, x: i32, y: i32, max_w: i32, scale: i32, text: &str, col: [u8; 4]) {
        let max_chars = (max_w / (6 * scale)).max(8) as usize;
        let mut cy = y;
        let mut line = String::new();
        for word in text.split_whitespace() {
            if !line.is_empty() && line.len() + 1 + word.len() > max_chars {
                self.draw_text(x, cy, scale, &line, col);
                cy += 10 * scale;
                line.clear();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        if !line.is_empty() {
            self.draw_text(x, cy, scale, &line, col);
        }
    }
}

/// Crisp 5x7 uppercase bitmap font covering ASCII A-Z, 0-9, and UI punctuation.
fn glyph(c: char) -> [u8; 7] {
    match c {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x0E],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x04],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_supports_tabs_and_manual_and_auto_actions_while_tuner_is_auto_only() {
        let mut st = KinectOverlayState::default();
        st.sync_mode(KinectUiMode::Guide);
        assert_eq!(st.tab, GuideTab::Guide);
        // Switching to Manual exposes tilt up/level/down + close.
        st.select_tab(KinectUiMode::Guide, GuideTab::Manual);
        assert_eq!(
            st.activate_selected(KinectUiMode::Guide),
            OverlayAction::Motor(KinectMotorCmd::TiltStep(2))
        );
        st.move_selection(KinectUiMode::Guide, 1);
        assert_eq!(
            st.activate_selected(KinectUiMode::Guide),
            OverlayAction::Motor(KinectMotorCmd::Level)
        );
        st.move_selection(KinectUiMode::Guide, 1);
        assert_eq!(
            st.activate_selected(KinectUiMode::Guide),
            OverlayAction::Motor(KinectMotorCmd::TiltStep(-2))
        );
        st.move_selection(KinectUiMode::Guide, 1);
        assert_eq!(
            st.activate_selected(KinectUiMode::Guide),
            OverlayAction::Close
        );

        // Switching to Tuner locks to automatic configuration only.
        st.sync_mode(KinectUiMode::Tuner);
        assert_eq!(st.tab, GuideTab::Auto);
        st.select_tab(KinectUiMode::Tuner, GuideTab::Manual);
        assert_eq!(st.tab, GuideTab::Auto, "tuner is auto-only");
        assert_eq!(
            st.activate_selected(KinectUiMode::Tuner),
            OverlayAction::Motor(KinectMotorCmd::AutoTune)
        );
        st.move_selection(KinectUiMode::Tuner, 1);
        assert_eq!(
            st.activate_selected(KinectUiMode::Tuner),
            OverlayAction::Close
        );
    }

    #[test]
    fn the_pause_countdown_fills_its_bar_and_leaves_the_game_visible() {
        for (w, h) in [(1280u32, 720u32), (640, 480), (100, 50)] {
            let at = |rgba: &[u8], x: u32, y: u32| {
                let o = ((y * w + x) * 4) as usize;
                [rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3]]
            };
            let mut rgba = vec![200u8; (w * h * 4) as usize];
            render_pause_countdown(&mut rgba, w, h, 50);
            assert_eq!(at(&rgba, 0, 0), [200; 4], "{w}x{h}: only a card");
            if w < 640 {
                continue; // smaller than the card: it is cut off
            }
            let y = h - 130 + 56;
            assert_eq!(at(&rgba, w / 2 - 10, y), GREEN, "{w}x{h}: half done");
            assert_ne!(at(&rgba, w / 2 + 10, y), GREEN, "{w}x{h}: half left");
        }
    }

    #[test]
    fn overlay_renders_without_panicking_and_dims_background_around_card() {
        let mut rgba = vec![200u8; 1280 * 720 * 4];
        let mut st = KinectOverlayState::default();
        st.sync_mode(KinectUiMode::Guide);
        let preview = KinectPreview {
            rgb: vec![80u8; 640 * 480 * 3],
            width: 640,
            height: 480,
            has_motor: true,
            tilt_deg: Some(6.0),
            tuner_status: "6 degrees frames the player".into(),
            tuner_running: false,
            brightness: 110,
        };
        let skel = xenrust_kinect::standing_player(0.0);
        render_overlay(
            &mut rgba,
            1280,
            720,
            KinectUiMode::Guide,
            &st,
            &preview,
            &skel,
        );
        // Top-left corner outside the card is dimmed (~50), while inside the header is Xbox green.
        assert!(rgba[0] < 80, "corner dimmed: {}", rgba[0]);
        let layout = compute_layout(1280, 720, KinectUiMode::Guide, GuideTab::Guide);
        let hdr_off = ((layout.header.y + 4) as usize * 1280 + (layout.header.x + 4) as usize) * 4;
        assert_eq!(&rgba[hdr_off..hdr_off + 4], &DEEP_GREEN);

        // Clicking the 2nd tab ("2 MANUAL") switches to Manual tab.
        let tab_btn = layout.tabs[1].rect;
        let act = st.handle_click(
            KinectUiMode::Guide,
            1280,
            720,
            (tab_btn.x + 10) as f32,
            (tab_btn.y + 10) as f32,
        );
        assert_eq!(act, OverlayAction::None);
        assert_eq!(st.tab, GuideTab::Manual);
    }
}
