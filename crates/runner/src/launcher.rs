//! The launcher shown when the executable is opened with no arguments: a library of Xbox 360
//! Kinect games (ISO, `default.xex` or its folder), the folder with downloadable content (Xbox
//! STFS packages, as the console stores them, or `.zip` files holding them) and the camera, in
//! the dashboard's colours. Each game has its own native executable (`<stem>_native.exe`):
//! "Prepare" builds it, "Play" starts it with `run ... --window` and closes the launcher (winit
//! allows one event loop per process). The choices are kept in `xenrust_launcher.ini` next to
//! the executable.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Mesh, Rect, RichText, Sense, Shape, Stroke,
    UiBuilder, pos2, vec2,
};

use crate::{TITLES, linked_title, stem, title};

const LOGO_PNG: &[u8] = include_bytes!("../../../assets/logo.png");
/// The source tree this was built from: where a new game is recompiled and linked.
const SOURCE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const GREEN: Color32 = Color32::from_rgb(0x5D, 0xC2, 0x1E);
const DEEP_GREEN: Color32 = Color32::from_rgb(0x10, 0x7C, 0x10);
const TILE: Color32 = Color32::from_rgba_premultiplied(18, 24, 18, 215);
const SILVER: Color32 = Color32::from_rgb(0xC8, 0xCE, 0xC8);
const ORANGE: Color32 = Color32::from_rgb(0xE8, 0x6A, 0x2C);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Camera {
    Kinect,
    Webcam,
    None,
}

impl Camera {
    fn key(self) -> &'static str {
        match self {
            Self::Kinect => "kinect",
            Self::Webcam => "webcam",
            Self::None => "none",
        }
    }
}

/// A game of the library.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Game {
    title_id: u32,
    path: String,
}

impl Game {
    /// Reads which title an ISO, a XEX or a folder with `default.xex` holds.
    fn identify(path: &Path) -> Option<Self> {
        let path = if path.is_dir() {
            path.join("default.xex")
        } else {
            path.to_path_buf()
        };
        let iso = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("iso"));
        let xex = if iso {
            xenrust_iso::Xdvdfs::open_file(&path)
                .ok()?
                .read_file("default.xex")
                .ok()?
        } else {
            std::fs::read(&path).ok()?
        };
        let header = xenrust_xex::XexHeader::parse(&xex).ok()?;
        Some(Self {
            title_id: header.execution_info?.title_id,
            path: path.display().to_string(),
        })
    }

    /// The title's name, or the file's for one XenRust has no entry for.
    fn name(&self) -> String {
        if let Some(t) = title(self.title_id) {
            return t.name.to_string();
        }
        let path = Path::new(&self.path);
        let named = if path.ends_with("default.xex") {
            path.parent().and_then(Path::file_name)
        } else {
            path.file_stem()
        };
        named.unwrap_or_default().to_string_lossy().into_owned()
    }
}

/// The executable with the title's recompiled code: this one, or `<stem>_native.exe` next to it
/// or in the source tree's `generated/`.
fn native_exe(title_id: u32) -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    if linked_title().is_some_and(|t| t.id == title_id) {
        return Some(me);
    }
    let name = format!("{}_native.exe", stem(title_id));
    [
        me.with_file_name(&name),
        Path::new(SOURCE_DIR).join("generated").join(&name),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// The games of `TITLES` at their usual place next to the source tree.
fn known_games() -> Vec<Game> {
    TITLES
        .iter()
        .filter_map(|t| std::fs::canonicalize(Path::new(SOURCE_DIR).join(t.default_path)).ok())
        .filter_map(|p| Game::identify(Path::new(p.to_str()?.trim_start_matches(r"\\?\"))))
        .collect()
}

/// What the launcher remembers between runs.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Settings {
    games: Vec<Game>,
    /// The path of the chosen game.
    game: String,
    dlc: String,
    camera: Camera,
}

impl Settings {
    fn parse(text: &str) -> Self {
        let mut s = Self {
            games: Vec::new(),
            game: String::new(),
            dlc: String::new(),
            camera: Camera::Kinect,
        };
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            match key.trim() {
                "game" => s.game = value.trim().to_string(),
                "library" => {
                    if let Some((id, path)) = value.trim().split_once(' ')
                        && let Ok(title_id) = u32::from_str_radix(id, 16)
                    {
                        s.games.push(Game {
                            title_id,
                            path: path.to_string(),
                        });
                    }
                }
                "dlc" => s.dlc = value.trim().to_string(),
                "camera" => {
                    s.camera = match value.trim() {
                        "webcam" => Camera::Webcam,
                        "none" => Camera::None,
                        _ => Camera::Kinect,
                    }
                }
                _ => {}
            }
        }
        s
    }

    fn to_text(&self) -> String {
        let library: String = self
            .games
            .iter()
            .map(|g| format!("library={:08X} {}\n", g.title_id, g.path))
            .collect();
        format!(
            "{library}game={}\ndlc={}\ncamera={}\n",
            self.game,
            self.dlc,
            self.camera.key()
        )
    }

    fn chosen(&self) -> Option<&Game> {
        self.games.iter().find(|g| g.path == self.game)
    }

    /// Adds the game to the library, if it is not there yet, and chooses it.
    fn add(&mut self, game: Game) {
        self.game.clone_from(&game.path);
        if self.chosen().is_none() {
            self.games.push(game);
        }
    }

    fn remove_chosen(&mut self) {
        self.games.retain(|g| g.path != self.game);
        self.game = self.games.first().map_or(String::new(), |g| g.path.clone());
    }

    /// The arguments of the `run` the game's executable is started with.
    fn run_args(&self) -> Vec<String> {
        let mut args = vec!["run".to_string(), self.game.clone(), "--window".to_string()];
        match self.camera {
            Camera::Kinect => args.push("--kinect".into()),
            Camera::Webcam => args.push("--webcam".into()),
            Camera::None => {}
        }
        if !self.dlc.is_empty() {
            args.extend(["--dlc".to_string(), self.dlc.clone()]);
        }
        args
    }
}

fn settings_path() -> PathBuf {
    std::env::current_exe()
        .unwrap_or_default()
        .with_file_name("xenrust_launcher.ini")
}

/// Whether `path` is something `run` can start: an ISO, a XEX, or a folder with `default.xex`.
fn is_game(path: &Path) -> bool {
    if path.is_dir() {
        return path.join("default.xex").is_file();
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    path.is_file() && (ext.eq_ignore_ascii_case("iso") || ext.eq_ignore_ascii_case("xex"))
}

/// Where a `.zip` of the DLC folder is extracted: a folder named after it, next to it.
fn unzip_dir(zip: &Path) -> PathBuf {
    zip.with_extension("")
}

/// The display names of the title's DLC packages under `dir`, and its `.zip` files not yet
/// extracted.
fn scan_dlc(dir: &str, title_id: u32) -> (Vec<String>, Vec<PathBuf>) {
    if dir.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let dir = Path::new(dir);
    let names = xenrust_iso::stfs::find_packages(dir, title_id, 2)
        .into_iter()
        .map(|(_, info)| info.display_name)
        .collect();
    let zips = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
                .filter(|p| !unzip_dir(p).is_dir())
                .collect()
        })
        .unwrap_or_default();
    (names, zips)
}

struct Launcher {
    settings: Settings,
    logo: egui::TextureHandle,
    dlc_names: Vec<String>,
    zips: Vec<PathBuf>,
    /// The folder and title the two lists above are of.
    scanned_dlc: Option<(String, u32)>,
    /// Progress of a `.zip` extraction running in the background ("" when none).
    unzip: Arc<Mutex<String>>,
    was_unzipping: bool,
    /// Progress of a game being prepared in the background, or why it failed.
    prepare: Arc<Mutex<Result<String, String>>>,
    error: String,
}

impl Launcher {
    /// What the DLC lists depend on.
    fn dlc_key(&self) -> (String, u32) {
        let id = self.settings.chosen().map_or(0, |g| g.title_id);
        (self.settings.dlc.clone(), id)
    }

    fn rescan(&mut self) {
        let key = self.dlc_key();
        (self.dlc_names, self.zips) = scan_dlc(&key.0, key.1);
        self.scanned_dlc = Some(key);
    }

    fn add_game(&mut self, path: &Path) {
        self.error.clear();
        match Game::identify(path) {
            Some(g) => self.settings.add(g),
            None => {
                self.error = format!("{} no es un juego de Xbox 360", path.display());
            }
        }
    }

    /// A dropped file or folder: a game, or a DLC folder (a `.zip` stands for its folder).
    fn take_drop(&mut self, path: &Path) {
        if is_game(path) {
            self.add_game(path);
        } else if path.is_dir() {
            self.settings.dlc = path.display().to_string();
        } else if let Some(parent) = path.parent() {
            self.settings.dlc = parent.display().to_string();
        }
    }

    /// Unpacks every `.zip` of the DLC folder into a folder named after it, with Windows'
    /// `tar`, off the UI thread. The `.zip` files stay.
    fn extract_zips(&self, ctx: &egui::Context) {
        let (zips, status, ctx) = (self.zips.clone(), Arc::clone(&self.unzip), ctx.clone());
        *status.lock().unwrap_or_else(|e| e.into_inner()) = "Extrayendo...".into();
        std::thread::spawn(move || {
            for (i, zip) in zips.iter().enumerate() {
                *status.lock().unwrap_or_else(|e| e.into_inner()) =
                    format!("Extrayendo {} de {}...", i + 1, zips.len());
                ctx.request_repaint();
                let dir = unzip_dir(zip);
                let ok = std::fs::create_dir_all(&dir).is_ok()
                    && Command::new("tar")
                        .arg("-xf")
                        .arg(zip)
                        .arg("-C")
                        .arg(&dir)
                        .status()
                        .is_ok_and(|s| s.success());
                if !ok {
                    let _ = std::fs::remove_dir_all(&dir);
                    *status.lock().unwrap_or_else(|e| e.into_inner()) =
                        format!("No se pudo extraer {}", zip.display());
                    ctx.request_repaint();
                    return;
                }
            }
            status.lock().unwrap_or_else(|e| e.into_inner()).clear();
            ctx.request_repaint();
        });
    }

    /// Builds the game's native executable off the UI thread: `recompile`, then `link` (which
    /// needs Rust's `cargo`), both run in the source tree.
    fn prepare(&self, game: &Game, ctx: &egui::Context) {
        let (status, ctx) = (Arc::clone(&self.prepare), ctx.clone());
        let set = move |s: Result<String, String>| {
            *status.lock().unwrap_or_else(|e| e.into_inner()) = s;
            ctx.request_repaint();
        };
        if !Path::new(SOURCE_DIR).join("Cargo.toml").is_file() {
            set(Err(
                "Preparar un juego necesita el código fuente de XenRust".into(),
            ));
            return;
        }
        let steps = [
            (
                "Traduciendo el juego a código nativo (1 de 2)...",
                ["recompile".to_string(), game.path.clone()],
            ),
            (
                "Creando el ejecutable (2 de 2)...",
                [
                    "link".to_string(),
                    format!("generated/{}.obj", stem(game.title_id)),
                ],
            ),
        ];
        set(Ok(steps[0].0.into()));
        std::thread::spawn(move || {
            for (text, args) in steps {
                set(Ok(text.into()));
                let ok = std::env::current_exe()
                    .and_then(|exe| {
                        Command::new(exe)
                            .args(args)
                            .current_dir(SOURCE_DIR)
                            .status()
                    })
                    .is_ok_and(|s| s.success());
                if !ok {
                    set(Err("No se pudo preparar; mira la consola".into()));
                    return;
                }
            }
            set(Ok(String::new()));
        });
    }

    fn play(&mut self, ctx: &egui::Context) {
        let Some(game) = self.settings.chosen() else {
            self.error = "Agrega primero un juego (ISO, default.xex o su carpeta)".into();
            return;
        };
        if !is_game(Path::new(&game.path)) {
            self.error = format!("No se encuentra {}", game.path);
            return;
        }
        let Some(exe) = native_exe(game.title_id) else {
            self.error = "Pulsa Preparar primero: este juego aún no es nativo".into();
            return;
        };
        let _ = std::fs::write(settings_path(), self.settings.to_text());
        match Command::new(exe).args(self.settings.run_args()).spawn() {
            Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.error = format!("No se pudo iniciar el juego: {e}"),
        }
    }
}

/// Dark backdrop with the dashboard's green glow in the top-left corner.
fn paint_backdrop(painter: &egui::Painter, rect: Rect) {
    let mut mesh = Mesh::default();
    let (top, bottom) = (
        Color32::from_rgb(0x0A, 0x14, 0x0A),
        Color32::from_rgb(0x02, 0x04, 0x02),
    );
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    // Glow: a fan from a green centre to a transparent rim.
    let centre = rect.left_top() + vec2(rect.width() * 0.18, rect.height() * 0.05);
    let radius = rect.width() * 0.75;
    let first = mesh.vertices.len() as u32;
    mesh.colored_vertex(
        centre,
        Color32::from_rgba_unmultiplied(0x5D, 0xC2, 0x1E, 70),
    );
    let steps = 64;
    for i in 0..=steps {
        let a = i as f32 / steps as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(
            centre + radius * vec2(a.cos(), a.sin() * 0.55),
            Color32::TRANSPARENT,
        );
        if i > 0 {
            mesh.add_triangle(first, first + i, first + i + 1);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// A dashboard tile: translucent dark card with a green edge, a title, and `body` inside.
fn tile(ui: &mut egui::Ui, rect: Rect, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    ui.painter().rect_filled(rect, CornerRadius::same(10), TILE);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, DEEP_GREEN),
        egui::StrokeKind::Inside,
    );
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min + vec2(0.0, 12.0), vec2(4.0, 22.0)),
        CornerRadius::same(2),
        GREEN,
    );
    let inner = rect.shrink2(vec2(16.0, 12.0));
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.label(
            RichText::new(title)
                .size(17.0)
                .strong()
                .color(Color32::WHITE),
        );
        ui.add_space(4.0);
        body(ui);
    });
}

fn path_line(ui: &mut egui::Ui, path: &str, empty: &str) {
    let (text, color) = if path.is_empty() {
        (empty, SILVER)
    } else {
        (path, Color32::WHITE)
    };
    ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0).color(color)).truncate());
}

fn green_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(Color32::WHITE).strong())
            .fill(DEEP_GREEN)
            .corner_radius(CornerRadius::same(6)),
    )
}

impl eframe::App for Launcher {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        for p in dropped {
            self.take_drop(&p);
        }
        let unzipping = self.unzip.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let zips_done = self.was_unzipping && unzipping.is_empty();
        self.was_unzipping = !unzipping.is_empty();
        if self.scanned_dlc != Some(self.dlc_key()) || zips_done {
            self.rescan();
        }

        let full = ui.max_rect();
        paint_backdrop(ui.painter(), full);

        // Header: logo, name, what it is, and the green "blade" under them.
        let logo_rect = Rect::from_min_size(full.min + vec2(28.0, 22.0), vec2(96.0, 96.0));
        egui::Image::new(&self.logo)
            .corner_radius(CornerRadius::same(16))
            .paint_at(ui, logo_rect);
        let text_x = logo_rect.right() + 18.0;
        ui.painter().text(
            pos2(text_x, logo_rect.top() + 14.0),
            Align2::LEFT_TOP,
            "XenRust",
            FontId::proportional(38.0),
            Color32::WHITE,
        );
        ui.painter().text(
            pos2(text_x, logo_rect.top() + 60.0),
            Align2::LEFT_TOP,
            "Juegos de Kinect de Xbox 360, nativos en tu PC",
            FontId::proportional(17.0),
            GREEN,
        );
        let blade = Rect::from_min_max(
            pos2(full.left() + 28.0, logo_rect.bottom() + 12.0),
            pos2(full.right() - 28.0, logo_rect.bottom() + 15.0),
        );
        ui.painter()
            .rect_filled(blade, CornerRadius::same(2), GREEN);

        // Tiles: games and camera on the left, downloadable content on the right.
        let top = blade.bottom() + 16.0;
        let col = (full.width() - 28.0 * 2.0 - 16.0) / 2.0;
        let left = full.left() + 28.0;
        let right = left + col + 16.0;
        let game_rect = Rect::from_min_size(pos2(left, top), vec2(col, 200.0));
        let cam_rect = Rect::from_min_size(pos2(left, game_rect.bottom() + 14.0), vec2(col, 112.0));
        let dlc_rect = Rect::from_min_size(pos2(right, top), vec2(col, 326.0));

        let preparing = self
            .prepare
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        tile(ui, game_rect, "Juegos", |ui| {
            let chosen = self.settings.chosen().cloned();
            if chosen.is_none() {
                path_line(
                    ui,
                    "",
                    "Agrega el ISO, default.xex o la carpeta de un juego",
                );
            }
            egui::ScrollArea::vertical()
                .max_height(84.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for game in &self.settings.games {
                        let (state, color) = if !is_game(Path::new(&game.path)) {
                            ("No se encuentra", ORANGE)
                        } else if native_exe(game.title_id).is_some() {
                            ("Listo", GREEN)
                        } else {
                            ("Sin preparar", ORANGE)
                        };
                        ui.horizontal(|ui| {
                            let name = RichText::new(game.name()).size(14.0).color(Color32::WHITE);
                            let row = ui
                                .selectable_label(self.settings.game == game.path, name)
                                .on_hover_text(&game.path);
                            if row.clicked() {
                                self.settings.game.clone_from(&game.path);
                            }
                            ui.label(RichText::new(state).size(12.0).color(color));
                        });
                    }
                });
            match (&preparing, &chosen) {
                (Ok(step), _) if !step.is_empty() => {
                    ui.label(RichText::new(step).size(12.0).color(GREEN));
                }
                (_, Some(g)) if native_exe(g.title_id).is_none() => {
                    ui.horizontal(|ui| {
                        if green_button(ui, "Preparar").clicked() {
                            self.prepare(g, &ctx);
                        }
                        let (note, color) = match &preparing {
                            Err(e) => (e.as_str(), ORANGE),
                            Ok(_) => ("Solo una vez; tarda varios minutos", SILVER),
                        };
                        ui.label(RichText::new(note).size(12.0).color(color));
                    });
                }
                _ => {}
            }
            ui.horizontal(|ui| {
                if green_button(ui, "Agregar ISO / XEX").clicked()
                    && let Some(p) = pick_file()
                {
                    self.add_game(&p);
                }
                if green_button(ui, "Agregar carpeta").clicked()
                    && let Some(p) = pick_folder("Carpeta del juego (con default.xex)")
                {
                    self.add_game(&p);
                }
                if chosen.is_some() && ui.button("Quitar").clicked() {
                    self.settings.remove_chosen();
                }
            });
        });

        tile(ui, cam_rect, "Cámara", |ui| {
            let s = &mut self.settings.camera;
            ui.radio_value(s, Camera::Kinect, "Sensor Kinect (USB; sin él, la webcam)");
            ui.radio_value(s, Camera::Webcam, "Webcam");
            ui.radio_value(s, Camera::None, "Sin cámara");
        });

        tile(ui, dlc_rect, "Contenido descargable (DLC)", |ui| {
            path_line(ui, &self.settings.dlc, "Sin carpeta de DLC (opcional)");
            ui.horizontal(|ui| {
                if green_button(ui, "Elegir carpeta").clicked()
                    && let Some(p) = pick_folder("Carpeta con los DLC (paquetes de Xbox o .zip)")
                {
                    self.settings.dlc = p.display().to_string();
                }
                if !self.settings.dlc.is_empty() && ui.button("Quitar").clicked() {
                    self.settings.dlc.clear();
                }
            });
            if !unzipping.is_empty() {
                ui.label(RichText::new(&unzipping).color(GREEN));
            } else if !self.zips.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} .zip sin extraer", self.zips.len()))
                            .color(ORANGE),
                    );
                    if green_button(ui, "Extraer").clicked() {
                        self.extract_zips(&ctx);
                    }
                });
            }
            let count = match self.dlc_names.len() {
                0 => "Ningún DLC de este juego".to_string(),
                1 => "1 DLC encontrado".to_string(),
                n => format!("{n} DLC encontrados"),
            };
            ui.label(RichText::new(count).size(12.0).color(SILVER));
            egui::ScrollArea::vertical()
                .max_height(ui.available_height())
                .show(ui, |ui| {
                    for name in &self.dlc_names {
                        ui.label(RichText::new(format!("•  {name}")).color(Color32::WHITE));
                    }
                });
        });

        // Footer: the hint or error line, and the controller's green "A" to play.
        let play_rect = Rect::from_min_size(
            pos2(full.right() - 28.0 - 190.0, dlc_rect.bottom() + 18.0),
            vec2(190.0, 54.0),
        );
        let play = ui.interact(play_rect, ui.scope_id().with("play"), Sense::click());
        let fill = if play.hovered() { GREEN } else { DEEP_GREEN };
        ui.painter()
            .rect_filled(play_rect, CornerRadius::same(27), fill);
        let a_centre = pos2(play_rect.left() + 27.0, play_rect.center().y);
        ui.painter().circle_filled(a_centre, 19.0, Color32::WHITE);
        ui.painter().text(
            a_centre,
            Align2::CENTER_CENTER,
            "A",
            FontId::proportional(22.0),
            DEEP_GREEN,
        );
        ui.painter().text(
            pos2(a_centre.x + 30.0, play_rect.center().y),
            Align2::LEFT_CENTER,
            "Jugar",
            FontId::proportional(24.0),
            Color32::WHITE,
        );
        if play.clicked() || ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.play(&ctx);
        }
        let (hint, color) = if self.error.is_empty() {
            ("Arrastra aquí el ISO del juego o la carpeta de DLC", SILVER)
        } else {
            (self.error.as_str(), ORANGE)
        };
        ui.painter().text(
            pos2(left, play_rect.center().y),
            Align2::LEFT_CENTER,
            hint,
            FontId::proportional(13.0),
            color,
        );
    }
}

/// The Windows open-file dialog for an ISO or XEX.
fn pick_file() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let filter: Vec<u16> = "Juego de Xbox 360 (*.iso, *.xex)\0*.iso;*.xex\0Todos\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut file = vec![0u16; 1024];
    // SAFETY: plain struct of pointers and integers; zero is valid for the unused fields.
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    // SAFETY: the buffers outlive the modal call.
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file[..len])))
}

/// The Windows folder picker.
fn pick_folder(title: &str) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
        SHGetPathFromIDListW,
    };
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    let mut name = vec![0u16; 260];
    // SAFETY: plain struct of pointers and integers; zero is valid for the unused fields.
    let mut info: BROWSEINFOW = unsafe { std::mem::zeroed() };
    info.pszDisplayName = name.as_mut_ptr();
    info.lpszTitle = title.as_ptr();
    info.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    // SAFETY: the buffers outlive the modal call; the returned item list is freed below.
    let list = unsafe { SHBrowseForFolderW(&info) };
    if list.is_null() {
        return None;
    }
    let mut path = vec![0u16; 1024];
    // SAFETY: `list` is the item list the dialog returned; `path` holds more than MAX_PATH.
    let ok = unsafe { SHGetPathFromIDListW(list, path.as_mut_ptr()) } != 0;
    // SAFETY: allocated by the shell with the COM task allocator.
    unsafe { CoTaskMemFree(list.cast()) };
    let len = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    ok.then(|| PathBuf::from(String::from_utf16_lossy(&path[..len])))
}

/// Shows the launcher.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut settings =
        Settings::parse(&std::fs::read_to_string(settings_path()).unwrap_or_default());
    if settings.games.is_empty() {
        settings.games = known_games();
    }
    if settings.chosen().is_none() {
        // Settings from before the library held only the game's path.
        if let Some(g) = Game::identify(Path::new(&settings.game)) {
            settings.add(g);
        } else {
            let linked = linked_title().map(|t| t.id);
            let first = settings
                .games
                .iter()
                .find(|g| Some(g.title_id) == linked)
                .or(settings.games.first());
            settings.game = first.map_or(String::new(), |g| g.path.clone());
        }
    }
    // The letters sit in the middle of the picture: without the margin they read at icon size.
    let logo = image::load_from_memory(LOGO_PNG)?.crop_imm(152, 145, 720, 720);
    let icon = logo
        .resize(64, 64, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let viewport = egui::ViewportBuilder::default()
        .with_title("XenRust")
        .with_inner_size([860.0, 572.0])
        .with_resizable(false)
        .with_drag_and_drop(true)
        .with_icon(egui::IconData {
            width: icon.width(),
            height: icon.height(),
            rgba: icon.into_raw(),
        });
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "XenRust",
        options,
        Box::new(move |cc| {
            let mut visuals = egui::Visuals::dark();
            visuals.selection.bg_fill = DEEP_GREEN;
            visuals.selection.stroke = Stroke::new(1.0, GREEN);
            visuals.hyperlink_color = GREEN;
            cc.egui_ctx.set_visuals(visuals);
            let small = logo
                .resize(256, 256, image::imageops::FilterType::Triangle)
                .to_rgba8();
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [small.width() as usize, small.height() as usize],
                small.as_raw(),
            );
            let mut launcher = Launcher {
                settings,
                logo: cc
                    .egui_ctx
                    .load_texture("logo", image, egui::TextureOptions::LINEAR),
                dlc_names: Vec::new(),
                zips: Vec::new(),
                scanned_dlc: None,
                unzip: Arc::default(),
                was_unzipping: false,
                prepare: Arc::new(Mutex::new(Ok(String::new()))),
                error: String::new(),
            };
            launcher.rescan();
            Ok(Box::new(launcher))
        }),
    )
    .map_err(|e| e.to_string().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_build_the_run_command() {
        let jd = Game {
            title_id: 0x5553_08CD,
            path: r"D:\Juegos\JD2015.iso".into(),
        };
        let other = Game {
            title_id: 0x4D53_0001,
            path: r"D:\Mis juegos\Otro de Kinect.iso".into(),
        };
        let s = Settings {
            game: jd.path.clone(),
            games: vec![jd, other],
            dlc: r"D:\Juegos\DLC".into(),
            camera: Camera::Webcam,
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(
            s.run_args(),
            [
                "run",
                r"D:\Juegos\JD2015.iso",
                "--window",
                "--webcam",
                "--dlc",
                r"D:\Juegos\DLC"
            ]
        );
        let none = Settings {
            dlc: String::new(),
            camera: Camera::None,
            ..s
        };
        assert_eq!(
            none.run_args(),
            ["run", r"D:\Juegos\JD2015.iso", "--window"]
        );
    }

    #[test]
    fn any_title_can_be_in_the_library_and_is_listed_once() {
        let mut s = Settings::parse("");
        let game = |title_id, path: &str| Game {
            title_id,
            path: path.into(),
        };
        s.add(game(0x4D53_08C9, r"D:\ks.iso"));
        s.add(game(0x4D53_0001, r"D:\Mis juegos\Otro.iso"));
        s.add(game(0x4D53_0002, r"D:\Aventura\default.xex"));
        s.add(game(0x4D53_08C9, r"D:\ks.iso"));
        let names: Vec<String> = s.games.iter().map(Game::name).collect();
        assert_eq!(names, ["Kinect Sports", "Otro", "Aventura"]);
        assert_eq!(s.chosen().unwrap().title_id, 0x4D53_08C9);
        s.remove_chosen();
        assert_eq!(s.chosen().unwrap().title_id, 0x4D53_0001);
        // No executable was built for a title XenRust does not know.
        assert_eq!(native_exe(0x4D53_0001), None);
    }
}
