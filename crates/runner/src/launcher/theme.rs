//! Authentic Xbox 360 Dashboard / NXE visual primitives for `egui`:
//! brushed dark charcoal-slate surfaces, luminous emerald swoosh curves, subtle Guide orb rings,
//! glossy cards with specular top highlights, metallic dividers, vector icons, and Xbox 360
//! controller button badges (`A`, `B`, `X`, `Y`).

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Mesh, Pos2, Rect, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, pos2, vec2,
};

// Core Xbox 360 + XenRust brand palette.
pub const XBOX_GREEN: Color32 = Color32::from_rgb(0x6C, 0xD6, 0x24);
pub const XBOX_LIME: Color32 = Color32::from_rgb(0x9C, 0xF0, 0x4E);
pub const XBOX_DEEP: Color32 = Color32::from_rgb(0x10, 0x7C, 0x10);
pub const XBOX_DARK_GREEN: Color32 = Color32::from_rgb(0x17, 0x33, 0x1B);
pub const RUST_ORANGE: Color32 = Color32::from_rgb(0xE8, 0x6A, 0x2C);
pub const WARN_AMBER: Color32 = Color32::from_rgb(0xF0, 0xA8, 0x30);
pub const ERR_RED: Color32 = Color32::from_rgb(0xE2, 0x4C, 0x4B);
pub const XBOX_BLUE: Color32 = Color32::from_rgb(0x28, 0x8C, 0xE8);
pub const XBOX_YELLOW: Color32 = Color32::from_rgb(0xE8, 0xC2, 0x20);

pub const BG_TOP: Color32 = Color32::from_rgb(0x13, 0x1B, 0x18);
pub const BG_MID: Color32 = Color32::from_rgb(0x0B, 0x10, 0x0E);
pub const BG_BOT: Color32 = Color32::from_rgb(0x07, 0x0A, 0x09);

pub const SIDEBAR_BG: Color32 = Color32::from_rgba_premultiplied(15, 22, 19, 245);
pub const SIDEBAR_BORDER: Color32 = Color32::from_rgb(0x28, 0x42, 0x31);
pub const CARD_BG: Color32 = Color32::from_rgba_premultiplied(20, 29, 25, 232);
pub const CARD_BG_ALT: Color32 = Color32::from_rgba_premultiplied(25, 36, 31, 238);
pub const CARD_BORDER: Color32 = Color32::from_rgb(0x2B, 0x43, 0x35);
pub const CARD_HIGHLIGHT: Color32 = Color32::from_rgba_premultiplied(16, 16, 16, 16);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xF2, 0xF7, 0xF3);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xA6, 0xB8, 0xAC);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x6D, 0x80, 0x74);

/// Paints the Xbox 360 NXE/Dashboard background: vertical brushed charcoal gradient,
/// luminous emerald sphere halo, concentric Xbox Guide rings, and the iconic curved green
/// Xbox 360 dashboard horizon swoosh.
pub fn paint_xbox360_backdrop(painter: &egui::Painter, rect: Rect) {
    // 1. Vertical gradient backdrop.
    let mut bg = Mesh::default();
    let mid_y = rect.top() + rect.height() * 0.45;
    bg.colored_vertex(rect.left_top(), BG_TOP);
    bg.colored_vertex(rect.right_top(), BG_TOP);
    bg.colored_vertex(pos2(rect.right(), mid_y), BG_MID);
    bg.colored_vertex(pos2(rect.left(), mid_y), BG_MID);
    bg.colored_vertex(rect.right_bottom(), BG_BOT);
    bg.colored_vertex(rect.left_bottom(), BG_BOT);
    bg.add_triangle(0, 1, 2);
    bg.add_triangle(0, 2, 3);
    bg.add_triangle(3, 2, 4);
    bg.add_triangle(3, 4, 5);
    painter.add(Shape::mesh(bg));

    // 2. Soft emerald Xbox 360 Guide orb radial glow in the upper-right stage.
    paint_radial_glow(
        painter,
        pos2(
            rect.left() + rect.width() * 0.78,
            rect.top() + rect.height() * 0.10,
        ),
        rect.width() * 0.52,
        0.60,
        Color32::from_rgba_unmultiplied(0x5D, 0xC2, 0x1E, 48),
    );
    // Secondary subtle glow near the top-left Xbox brand mark.
    paint_radial_glow(
        painter,
        pos2(rect.left() + 120.0, rect.top() + 56.0),
        260.0,
        0.75,
        Color32::from_rgba_unmultiplied(0x6C, 0xD6, 0x24, 34),
    );

    // 3. Sweeping Xbox 360 curved energy wave across the upper backdrop.
    let steps = 40usize;
    let mut upper = Vec::with_capacity(steps + 1);
    let mut lower = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = rect.left() + rect.width() * t;
        // Classic gentle upward-sweeping Xbox 360 NXE curve.
        let arch = (t * std::f32::consts::PI).sin() * 44.0 + (t * 2.2).sin() * 14.0;
        let y0 = rect.top() + 92.0 - arch * 0.65;
        let thickness = 18.0 + (t * std::f32::consts::PI).sin() * 28.0;
        upper.push(pos2(x, y0));
        lower.push(pos2(x, y0 + thickness));
    }
    let mut wave = Mesh::default();
    for i in 0..=steps {
        let alpha_t = (i as f32 / steps as f32 * std::f32::consts::PI).sin();
        let top_col = Color32::from_rgba_unmultiplied(0x6C, 0xD6, 0x24, (alpha_t * 28.0) as u8);
        let bot_col = Color32::TRANSPARENT;
        wave.colored_vertex(upper[i], top_col);
        wave.colored_vertex(lower[i], bot_col);
        if i > 0 {
            let b = (i as u32 - 1) * 2;
            wave.add_triangle(b, b + 2, b + 1);
            wave.add_triangle(b + 1, b + 2, b + 3);
        }
    }
    painter.add(Shape::mesh(wave));
    painter.add(Shape::line(
        upper,
        Stroke::new(1.2, Color32::from_rgba_unmultiplied(0x9C, 0xF0, 0x4E, 52)),
    ));

    // 4. Subtle concentric Xbox 360 sphere rings in the top-right corner.
    let orb = pos2(rect.right() - 78.0, rect.top() + 58.0);
    for (r, a) in [(64.0, 20u8), (96.0, 14), (132.0, 9)] {
        painter.circle_stroke(
            orb,
            r,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(0x88, 0xE6, 0x42, a)),
        );
    }
}

pub fn paint_radial_glow(
    painter: &egui::Painter,
    centre: Pos2,
    radius: f32,
    y_scale: f32,
    colour: Color32,
) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(centre, colour);
    let steps = 48u32;
    for i in 0..=steps {
        let a = i as f32 / steps as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(
            centre + vec2(a.cos() * radius, a.sin() * radius * y_scale),
            Color32::TRANSPARENT,
        );
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Xbox 360 glossy dark card with metallic bevel, top specular strip, and optional left accent bar.
pub fn xbox_card(
    ui: &mut Ui,
    accent: Option<Color32>,
    body: impl FnOnce(&mut Ui),
) -> egui::Response {
    let frame = egui::Frame::NONE
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(16, 13));
    let resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
    let rect = resp.response.rect;
    // Glossy top specular hairline (classic Xbox 360 NXE panel sheen).
    let sheen = Rect::from_min_max(
        pos2(rect.left() + 10.0, rect.top() + 1.0),
        pos2(rect.right() - 10.0, rect.top() + 2.2),
    );
    ui.painter()
        .rect_filled(sheen, CornerRadius::same(1), CARD_HIGHLIGHT);
    if let Some(col) = accent {
        let bar = Rect::from_min_size(
            pos2(rect.left() + 1.5, rect.top() + 12.0),
            vec2(3.5, (rect.height() - 24.0).clamp(16.0, 34.0)),
        );
        ui.painter().rect_filled(bar, CornerRadius::same(2), col);
    }
    resp.response
}

/// Xbox 360 card with a crisp header title and optional subtitle.
pub fn section_card(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    accent: Color32,
    body: impl FnOnce(&mut Ui),
) {
    xbox_card(ui, Some(accent), |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(15.5).strong().color(TEXT_PRIMARY));
        });
        if let Some(sub) = subtitle {
            ui.label(RichText::new(sub).size(12.0).color(TEXT_SECONDARY));
        }
        ui.add_space(6.0);
        body(ui);
    });
}

/// Renders a colored status pill / badge (e.g. `LISTO`, `DLC`, `AVATAR 360`, `dGPU`).
pub fn badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, fg.linear_multiply(0.55)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        });
}

/// Primary glossy Xbox 360 green button.
pub fn xbox_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .size(13.0)
                .strong()
                .color(Color32::WHITE),
        )
        .fill(XBOX_DEEP)
        .stroke(Stroke::new(1.0, XBOX_GREEN))
        .corner_radius(CornerRadius::same(7))
        .min_size(vec2(0.0, 30.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Secondary metallic dark button (Xbox 360 silver-charcoal chrome).
pub fn secondary_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).color(TEXT_PRIMARY))
            .fill(Color32::from_rgb(0x1E, 0x2B, 0x24))
            .stroke(Stroke::new(1.0, Color32::from_rgb(0x37, 0x52, 0x43)))
            .corner_radius(CornerRadius::same(7))
            .min_size(vec2(0.0, 28.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Warning / danger tinted button.
pub fn warn_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .size(12.5)
                .strong()
                .color(Color32::WHITE),
        )
        .fill(Color32::from_rgb(0x6E, 0x33, 0x16))
        .stroke(Stroke::new(1.0, RUST_ORANGE))
        .corner_radius(CornerRadius::same(7))
        .min_size(vec2(0.0, 28.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Draws a classic Xbox 360 glossy circular controller button (`A`, `B`, `X`, `Y`) inline.
pub fn paint_xbox_face_button(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    letter: &str,
    fill: Color32,
) {
    painter.circle_filled(
        center,
        radius + 1.0,
        Color32::from_rgba_unmultiplied(0, 0, 0, 140),
    );
    painter.circle_filled(center, radius, fill);
    // Glossy top crescent highlight.
    painter.circle_filled(
        center - vec2(0.0, radius * 0.30),
        radius * 0.58,
        Color32::from_rgba_unmultiplied(255, 255, 255, 55),
    );
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(1.1, Color32::from_rgba_unmultiplied(255, 255, 255, 130)),
    );
    painter.text(
        center + vec2(0.0, 0.5),
        Align2::CENTER_CENTER,
        letter,
        FontId::proportional(radius * 1.25),
        Color32::WHITE,
    );
}

/// Clickable Xbox 360 controller pill (`(A) Jugar`, `(X) Preparar`, `(Y) Prueba Kinect`)
/// designed for right-to-left header toolbars.
pub fn button_legend(ui: &mut Ui, letter: &str, fill: Color32, caption: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        caption.to_string(),
        FontId::proportional(11.5),
        TEXT_SECONDARY,
    );
    let desired = vec2(26.0 + galley.size().x + 12.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(
            rect,
            CornerRadius::same(12),
            Color32::from_rgba_unmultiplied(fill.r(), fill.g(), fill.b(), 36),
        );
        p.rect_stroke(
            rect,
            CornerRadius::same(12),
            Stroke::new(0.9, fill.linear_multiply(0.8)),
            StrokeKind::Inside,
        );
    }
    let orb_c = pos2(rect.left() + 13.0, rect.center().y);
    paint_xbox_face_button(p, orb_c, 8.5, letter, fill);
    p.galley(
        pos2(rect.left() + 26.0, rect.center().y - galley.size().y * 0.5),
        galley,
        if resp.hovered() {
            Color32::WHITE
        } else {
            TEXT_SECONDARY
        },
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Big glossy Xbox 360 capsule action button (used for "Jugar" / "Preparar" in the bottom-left).
pub fn play_capsule_button(
    ui: &mut Ui,
    id_salt: &str,
    letter: &str,
    label: &str,
    sublabel: &str,
    ready: bool,
) -> egui::Response {
    let desired = vec2(ui.available_width(), 50.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let (base, border, orb_col) = if ready {
        if resp.hovered() {
            (Color32::from_rgb(0x28, 0x9C, 0x1E), XBOX_LIME, XBOX_GREEN)
        } else {
            (XBOX_DEEP, XBOX_GREEN, XBOX_GREEN)
        }
    } else if resp.hovered() {
        (Color32::from_rgb(0xA6, 0x4A, 0x1A), WARN_AMBER, RUST_ORANGE)
    } else {
        (
            Color32::from_rgb(0x78, 0x36, 0x15),
            RUST_ORANGE,
            RUST_ORANGE,
        )
    };

    let p = ui.painter();
    // Outer green/amber glow halo.
    if resp.hovered() {
        p.rect_filled(
            rect.expand(2.5),
            CornerRadius::same(26),
            Color32::from_rgba_unmultiplied(border.r(), border.g(), border.b(), 48),
        );
    }
    p.rect_filled(rect, CornerRadius::same(25), base);
    // Top glossy half-pill highlight (iconic Xbox 360 dashboard gloss).
    let gloss = Rect::from_min_max(
        pos2(rect.left() + 8.0, rect.top() + 2.0),
        pos2(rect.right() - 8.0, rect.center().y),
    );
    p.rect_filled(
        gloss,
        CornerRadius::same(18),
        Color32::from_rgba_unmultiplied(255, 255, 255, 30),
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(25),
        Stroke::new(1.5, border),
        StrokeKind::Inside,
    );

    let orb = pos2(rect.left() + 26.0, rect.center().y);
    paint_xbox_face_button(p, orb, 15.5, letter, orb_col);

    let tx = orb.x + 24.0;
    if sublabel.is_empty() {
        p.text(
            pos2(tx, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(19.0),
            Color32::WHITE,
        );
    } else {
        p.text(
            pos2(tx, rect.center().y - 7.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(17.5),
            Color32::WHITE,
        );
        p.text(
            pos2(tx, rect.center().y + 10.5),
            Align2::LEFT_CENTER,
            sublabel,
            FontId::proportional(10.8),
            Color32::from_rgba_unmultiplied(238, 250, 240, 215),
        );
    }
    let _ = id_salt;
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Crisp vector icons drawn directly via `egui::Painter` so no OS glyph font can ever break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavIcon {
    Library,
    Dlc,
    Avatar,
    Camera,
    Graphics,
    Controls,
    Developer,
    Log,
    Settings,
}

pub fn paint_nav_icon(painter: &egui::Painter, rect: Rect, icon: NavIcon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.42;
    let st = Stroke::new(1.5, color);
    match icon {
        NavIcon::Library => {
            // Xbox 360 disc icon.
            painter.circle_stroke(c, s, st);
            painter.circle_stroke(c, s * 0.34, st);
            painter.circle_filled(c, 1.3, color);
        }
        NavIcon::Dlc => {
            // Downloadable package box + arrow.
            let box_r = Rect::from_center_size(c + vec2(0.0, s * 0.15), vec2(s * 1.7, s * 1.25));
            painter.rect_stroke(box_r, CornerRadius::same(2), st, StrokeKind::Inside);
            painter.line_segment([pos2(c.x, c.y - s * 0.9), pos2(c.x, c.y + s * 0.2)], st);
            painter.line_segment(
                [
                    pos2(c.x - s * 0.38, c.y - s * 0.15),
                    pos2(c.x, c.y + s * 0.25),
                ],
                st,
            );
            painter.line_segment(
                [
                    pos2(c.x + s * 0.38, c.y - s * 0.15),
                    pos2(c.x, c.y + s * 0.25),
                ],
                st,
            );
        }
        NavIcon::Avatar => {
            // Xbox 360 Avatar bust silhouette.
            painter.circle_stroke(c - vec2(0.0, s * 0.35), s * 0.42, st);
            let body = Rect::from_min_max(
                pos2(c.x - s * 0.72, c.y + s * 0.18),
                pos2(c.x + s * 0.72, c.y + s * 0.88),
            );
            painter.rect_stroke(body, CornerRadius::same(4), st, StrokeKind::Inside);
        }
        NavIcon::Camera => {
            // Kinect 360 sensor bar with triple lenses + pedestal.
            let bar = Rect::from_center_size(c - vec2(0.0, s * 0.15), vec2(s * 2.0, s * 0.78));
            painter.rect_stroke(bar, CornerRadius::same(3), st, StrokeKind::Inside);
            painter.circle_filled(pos2(c.x - s * 0.52, bar.center().y), 1.8, color);
            painter.circle_filled(pos2(c.x, bar.center().y), 2.1, color);
            painter.circle_filled(pos2(c.x + s * 0.52, bar.center().y), 1.8, color);
            painter.line_segment([pos2(c.x, bar.bottom()), pos2(c.x, c.y + s * 0.75)], st);
            painter.line_segment(
                [
                    pos2(c.x - s * 0.55, c.y + s * 0.75),
                    pos2(c.x + s * 0.55, c.y + s * 0.75),
                ],
                st,
            );
        }
        NavIcon::Graphics => {
            // GPU chip with pins.
            let chip = Rect::from_center_size(c, vec2(s * 1.35, s * 1.35));
            painter.rect_stroke(chip, CornerRadius::same(2), st, StrokeKind::Inside);
            painter.rect_filled(chip.shrink(3.2), CornerRadius::same(1), color);
            for d in [-0.35, 0.35] {
                painter.line_segment(
                    [
                        pos2(c.x + s * d, chip.top()),
                        pos2(c.x + s * d, chip.top() - 2.8),
                    ],
                    st,
                );
                painter.line_segment(
                    [
                        pos2(c.x + s * d, chip.bottom()),
                        pos2(c.x + s * d, chip.bottom() + 2.8),
                    ],
                    st,
                );
                painter.line_segment(
                    [
                        pos2(chip.left(), c.y + s * d),
                        pos2(chip.left() - 2.8, c.y + s * d),
                    ],
                    st,
                );
                painter.line_segment(
                    [
                        pos2(chip.right(), c.y + s * d),
                        pos2(chip.right() + 2.8, c.y + s * d),
                    ],
                    st,
                );
            }
        }
        NavIcon::Controls => {
            // Gamepad outline + D-pad + buttons.
            let pad = Rect::from_center_size(c, vec2(s * 1.9, s * 1.2));
            painter.rect_stroke(pad, CornerRadius::same(5), st, StrokeKind::Inside);
            painter.line_segment([pos2(c.x - s * 0.55, c.y), pos2(c.x - s * 0.2, c.y)], st);
            painter.line_segment(
                [
                    pos2(c.x - s * 0.37, c.y - s * 0.18),
                    pos2(c.x - s * 0.37, c.y + s * 0.18),
                ],
                st,
            );
            painter.circle_filled(pos2(c.x + s * 0.48, c.y - s * 0.12), 1.5, color);
            painter.circle_filled(pos2(c.x + s * 0.32, c.y + s * 0.14), 1.5, color);
        }
        NavIcon::Developer => {
            // Angle brackets `</>` for advanced / developer mode.
            painter.line_segment(
                [
                    pos2(c.x - s * 0.3, c.y - s * 0.45),
                    pos2(c.x - s * 0.8, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    pos2(c.x - s * 0.8, c.y),
                    pos2(c.x - s * 0.3, c.y + s * 0.45),
                ],
                st,
            );
            painter.line_segment(
                [
                    pos2(c.x + s * 0.3, c.y - s * 0.45),
                    pos2(c.x + s * 0.8, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    pos2(c.x + s * 0.8, c.y),
                    pos2(c.x + s * 0.3, c.y + s * 0.45),
                ],
                st,
            );
            painter.line_segment(
                [
                    pos2(c.x + s * 0.1, c.y - s * 0.55),
                    pos2(c.x - s * 0.1, c.y + s * 0.55),
                ],
                st,
            );
        }
        NavIcon::Log => {
            // Terminal window.
            let term = Rect::from_center_size(c, vec2(s * 1.8, s * 1.35));
            painter.rect_stroke(term, CornerRadius::same(2), st, StrokeKind::Inside);
            painter.line_segment(
                [
                    pos2(c.x - s * 0.52, c.y - s * 0.22),
                    pos2(c.x - s * 0.18, c.y),
                ],
                st,
            );
            painter.line_segment(
                [
                    pos2(c.x - s * 0.18, c.y),
                    pos2(c.x - s * 0.52, c.y + s * 0.22),
                ],
                st,
            );
            painter.line_segment(
                [
                    pos2(c.x + s * 0.05, c.y + s * 0.22),
                    pos2(c.x + s * 0.52, c.y + s * 0.22),
                ],
                st,
            );
        }
        NavIcon::Settings => {
            // Gear ring.
            painter.circle_stroke(c, s * 0.55, st);
            painter.circle_filled(c, s * 0.22, color);
            for i in 0..6 {
                let a = i as f32 * std::f32::consts::TAU / 6.0;
                painter.line_segment(
                    [
                        c + vec2(a.cos() * s * 0.62, a.sin() * s * 0.62),
                        c + vec2(a.cos() * s * 0.92, a.sin() * s * 0.92),
                    ],
                    st,
                );
            }
        }
    }
}

/// Renders one Xbox 360 Dashboard navigation blade item in the left sidebar.
#[allow(clippy::too_many_arguments)]
pub fn nav_blade_item(
    ui: &mut Ui,
    icon: NavIcon,
    label: &str,
    selected: bool,
    enabled: bool,
    badge_text: Option<(&str, Color32)>,
) -> egui::Response {
    let desired = vec2(ui.available_width(), 34.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let p = ui.painter();

    let (fill, stroke, text_col, icon_col) = if !enabled {
        (
            Color32::from_rgba_unmultiplied(18, 25, 22, 110),
            Stroke::NONE,
            TEXT_MUTED,
            TEXT_MUTED,
        )
    } else if selected {
        (
            Color32::from_rgba_unmultiplied(0x22, 0x4E, 0x26, 225),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(0x6C, 0xD6, 0x24, 170)),
            Color32::WHITE,
            XBOX_LIME,
        )
    } else if resp.hovered() {
        (
            Color32::from_rgba_unmultiplied(0x1E, 0x33, 0x26, 185),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(0x46, 0x70, 0x52, 130)),
            TEXT_PRIMARY,
            XBOX_GREEN,
        )
    } else {
        (
            Color32::TRANSPARENT,
            Stroke::NONE,
            TEXT_SECONDARY,
            TEXT_SECONDARY,
        )
    };

    if fill != Color32::TRANSPARENT {
        p.rect_filled(rect, CornerRadius::same(7), fill);
    }
    if stroke != Stroke::NONE {
        p.rect_stroke(rect, CornerRadius::same(7), stroke, StrokeKind::Inside);
    }
    if selected && enabled {
        // Xbox 360 / Windows Settings glowing vertical accent bar on the left edge.
        let bar = Rect::from_min_size(
            pos2(rect.left() + 3.0, rect.top() + 7.0),
            vec2(3.5, rect.height() - 14.0),
        );
        p.rect_filled(bar, CornerRadius::same(2), XBOX_LIME);
    }

    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(18.0, 18.0));
    paint_nav_icon(p, icon_rect, icon, icon_col);

    p.text(
        pos2(rect.left() + 38.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        text_col,
    );

    if let Some((btxt, bcol)) = badge_text {
        let galley = p.layout_no_wrap(btxt.to_string(), FontId::proportional(10.0), bcol);
        let bw = galley.size().x + 12.0;
        let bh = 17.0;
        let brect = Rect::from_min_size(
            pos2(rect.right() - bw - 8.0, rect.center().y - bh * 0.5),
            vec2(bw, bh),
        );
        p.rect_filled(
            brect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(bcol.r(), bcol.g(), bcol.b(), 32),
        );
        p.rect_stroke(
            brect,
            CornerRadius::same(8),
            Stroke::new(
                0.8,
                Color32::from_rgba_unmultiplied(bcol.r(), bcol.g(), bcol.b(), 120),
            ),
            StrokeKind::Inside,
        );
        p.galley(
            pos2(
                brect.center().x - galley.size().x * 0.5,
                brect.center().y - galley.size().y * 0.5,
            ),
            galley,
            bcol,
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Paints the Xbox 360 4-quadrant Ring of Light showing live connected XInput controller slots.
pub fn paint_xbox_ring_of_light(ui: &mut Ui, connected: [bool; 4], size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let outer = size * 0.46;
    let inner = size * 0.25;

    // Metallic dark outer bezel.
    p.circle_filled(c, outer + 4.0, Color32::from_rgb(0x16, 0x20, 0x1C));
    p.circle_stroke(c, outer + 4.0, Stroke::new(1.5, CARD_BORDER));

    // Four Xbox 360 player quadrants: P1 top-left, P2 top-right, P3 bottom-left, P4 bottom-right.
    let arcs = [
        (std::f32::consts::PI * 1.06, std::f32::consts::PI * 1.44), // P1 top-left
        (std::f32::consts::PI * 1.56, std::f32::consts::PI * 1.94), // P2 top-right
        (std::f32::consts::PI * 0.56, std::f32::consts::PI * 0.94), // P3 bottom-left
        (std::f32::consts::PI * 0.06, std::f32::consts::PI * 0.44), // P4 bottom-right
    ];
    for (slot, (a0, a1)) in arcs.into_iter().enumerate() {
        let on = connected[slot];
        let col = if on {
            XBOX_LIME
        } else {
            Color32::from_rgb(0x22, 0x30, 0x28)
        };
        let mut pts = Vec::new();
        let segs = 12;
        for i in 0..=segs {
            let a = a0 + (a1 - a0) * (i as f32 / segs as f32);
            pts.push(c + vec2(a.cos() * outer, a.sin() * outer));
        }
        for i in (0..=segs).rev() {
            let a = a0 + (a1 - a0) * (i as f32 / segs as f32);
            pts.push(c + vec2(a.cos() * inner, a.sin() * inner));
        }
        p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
    }

    // Center metallic Xbox power orb.
    p.circle_filled(c, inner - 3.0, Color32::from_rgb(0x1B, 0x27, 0x21));
    p.circle_stroke(c, inner - 3.0, Stroke::new(1.5, XBOX_GREEN));
    p.text(
        c,
        Align2::CENTER_CENTER,
        "360",
        FontId::proportional(size * 0.14),
        XBOX_LIME,
    );
}

/// Paints a sleek Xbox 360 procedural disc/game cover when no custom `assets/covers/<TITLEID>.png`
/// exists.
pub fn paint_procedural_xbox_cover(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    title_id: u32,
    accent_hue_alt: bool,
) {
    let p = ui.painter();
    let base = if accent_hue_alt {
        Color32::from_rgb(0x10, 0x24, 0x2E)
    } else {
        Color32::from_rgb(0x12, 0x26, 0x18)
    };
    p.rect_filled(rect, CornerRadius::same(8), base);
    // Iconic Xbox 360 green top case header strip.
    let header = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + 20.0));
    p.rect_filled(
        header,
        CornerRadius {
            nw: 8,
            ne: 8,
            sw: 0,
            se: 0,
        },
        XBOX_DEEP,
    );
    p.line_segment(
        [
            pos2(rect.left(), header.bottom()),
            pos2(rect.right(), header.bottom()),
        ],
        Stroke::new(1.5, XBOX_LIME),
    );
    p.text(
        pos2(rect.center().x, header.center().y),
        Align2::CENTER_CENTER,
        "XBOX 360 · KINECT",
        FontId::proportional(8.8),
        Color32::WHITE,
    );
    // Subtle center glow + stylized disc rings.
    paint_radial_glow(
        p,
        pos2(rect.center().x, rect.center().y + 6.0),
        rect.width() * 0.55,
        0.9,
        Color32::from_rgba_unmultiplied(0x6C, 0xD6, 0x24, 52),
    );
    let c = pos2(rect.center().x, rect.center().y + 2.0);
    p.circle_stroke(
        c,
        22.0,
        Stroke::new(1.5, Color32::from_rgba_unmultiplied(0x9C, 0xF0, 0x4E, 100)),
    );
    p.circle_stroke(
        c,
        12.0,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 65)),
    );

    // Title + Title ID.
    let mut inner = rect.shrink2(vec2(8.0, 26.0));
    inner.min.y = rect.top() + 24.0;
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(10.0);
            ui.label(
                RichText::new(title)
                    .size(12.5)
                    .strong()
                    .color(Color32::WHITE),
            );
        });
    });
    let p = ui.painter();
    p.text(
        pos2(rect.center().x, rect.bottom() - 10.0),
        Align2::CENTER_CENTER,
        format!("{title_id:08X}"),
        FontId::monospace(10.0),
        XBOX_LIME,
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.2, XBOX_GREEN),
        StrokeKind::Inside,
    );
}
