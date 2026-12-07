# Kinect nativo (parte 1): plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Webcam de la laptop a cuadros de esqueleto Kinect de la 360 (0xAB0 bytes, 20 articulaciones) a 30 por segundo, con un visor para probarlo.

**Architecture:** Un crate `xenrust-kinect` en un workspace de Cargo. Cámara y pose se copian del puente de Just Dance (código del usuario, ya probado). Lo nuevo: pasar puntos de MediaPipe a articulaciones Kinect en el espacio de la cámara (`joints.rs`), armar el cuadro de la 360 (`frame.rs`), seguir a la persona y el piso entre cuadros (`tracker.rs`), y un visor.

**Tech Stack:** Rust 1.100, edición 2024; `nokhwa` 0.10.11 (`input-native`); `ort` =2.0.0-rc.15 con DirectML; `minifb` 0.29.0.

**Spec:** `docs/superpowers/specs/2026-12-07-kinect-nativo-design.md`

## Global Constraints

- Solo Windows x64 (ADR-004).
- No se conecta a Xenia ni al puente (ADR-008). No se toca nada en `Native-port` ni en `xk2`: de ahí solo se copia.
- Cámara: la primera del sistema (índice 0), 640x480 a 30. Abrirla queda en una sola función (ADR-009).
- Una persona por ahora.
- Sin archivos de juegos, sin código recompilado, sin cuadros de la webcam del usuario en el repo. `models/` y `crates/kinect/tests/pose_golden/` quedan fuera de git.
- Sin espejo en los datos: solo el visor muestra la imagen espejada.
- Espacio Kinect: metros, origen en la cámara, y hacia arriba, z hacia el jugador, x positiva hacia la derecha del jugador que mira a la cámara.
- Cuadro big-endian, 0xAB0 bytes, offsets de la tabla del spec.
- `cargo clippy --all-targets -- -D warnings` y `cargo fmt --check` limpios en cada commit.

Rutas de origen (solo lectura):
- `BRIDGE` = `C:\Users\danie\OneDrive\Documentos\Test Zone\Native-port\Just Dance 2015\rust\bridge\src`
- `JDMODELS` = `C:\Users\danie\OneDrive\Documentos\Test Zone\Native-port\Just Dance 2015\models`

## Review Focus

1. Nadie frente a la cámara: el cuadro sale con los 6 lugares vacíos (estado 0), sin panic, y el piso conserva su último valor. Lo prueba la Task 4.
2. Piernas fuera de cuadro (laptop en una mesa, jugador cerca): MediaPipe da visibilidad baja. Esas articulaciones salen inferidas (1) con posiciones finitas, sin NaN. Lo prueba la Task 3.
3. Pose degenerada (puntos de mundo casi iguales): `px_per_m` no divide por cero y z queda finita. Lo prueba la Task 3.
4. La persona sale y vuelve: id de rastreo nuevo, como el Kinect real, porque el juego asocia jugador e id. Lo prueba la Task 4.
5. Cámara ocupada (el puente de Just Dance corriendo) o ausente: el visor imprime el error y termina con código distinto de 0, sin panic. Es un paso manual de la Task 5.

---

### Task 1: Workspace, cámara y pose

**Files:**
- Create: `Cargo.toml` (workspace, `members = ["crates/kinect"]`, `resolver = "3"`)
- Create: `crates/kinect/Cargo.toml` (paquete `xenrust-kinect`, edición 2024; dependencias como en `BRIDGE\..\Cargo.toml`: `nokhwa`, `ort` con las mismas features, `minifb`)
- Create: `crates/kinect/src/lib.rs` (`pub mod camera; pub mod pose;`)
- Create: `crates/kinect/src/pose.rs` (copia de `BRIDGE\pose.rs`)
- Create: `crates/kinect/src/camera.rs` (copia de `BRIDGE\camera.rs`, con los cambios de abajo)
- Modify: `.gitignore` (agregar `/crates/kinect/tests/pose_golden/`)
- Copia local, fuera de git: `JDMODELS\*.onnx` a `models\`

**Interfaces:**
- Produces: `pose::{WIDTH, HEIGHT}` (640, 480), `pose::Landmark { x, y, z, visibility: f32 }`, `pose::Pose { image: [Landmark; 33], world: [[f32; 3]; 33] }`, `pose::PoseEstimator::new_with_backend(models: &Path, num_poses: usize, backend: Backend) -> Result<PoseEstimator, Box<dyn Error>>`, `PoseEstimator::process(&mut self, rgb: &[u8], ts_ms: i64) -> Result<Vec<Pose>, Box<dyn Error>>`, `pose::Backend::Auto`.
- Produces: `camera::Webcam::open(index: u32) -> Result<Webcam, Box<dyn Error>>`, `Webcam::read(&mut self) -> Result<CameraFrame, Box<dyn Error>>`, `pub struct CameraFrame { pub rgb: Vec<u8>, pub arrived: std::time::Instant }`.

- [ ] **Step 1: Copiar `pose.rs` y hacerlo independiente**

Reemplazar `use crate::depth::{HEIGHT, Landmark, Pose, WIDTH};` por las definiciones de `WIDTH`, `HEIGHT`, `Landmark` y `Pose` copiadas de `BRIDGE\depth.rs` (líneas 10-11 y 53-67), con sus comentarios. Cambiar la línea 4 del comentario del módulo para decir que los modelos se copian de `Native-port\Just Dance 2015\models`. Los tests se quedan igual: las rutas `../../models` y `tests/pose_golden/../../../../models` caen en `XenRust\models`.

- [ ] **Step 2: Copiar `camera.rs` con estos cambios**

- `use crate::pose::{HEIGHT, WIDTH};`
- El slot guarda `Option<(Instant, Result<Buffer, String>)>`. El hilo de la cámara anota `Instant::now()` apenas `cam.frame()` vuelve.
- `open(index)` sin `mirror`. Se borra el bloque que espeja en `read()`.
- `read()` devuelve `CameraFrame { rgb, arrived }`.
- El test ignorado `slow_reader_gets_fresh_frames` usa `Webcam::open(0)`.

- [ ] **Step 3: Copiar los modelos y compilar**

Run: `cargo test -p xenrust-kinect`
Expected: PASS en `resize_keeps_flat_colour_and_edges` y `matches_mediapipe_on_recorded_frames` (sin grabación imprime "no recording" y solo verifica que los modelos cargan).

- [ ] **Step 4: Lint**

Run: `cargo clippy -p xenrust-kinect --all-targets -- -D warnings` y `cargo fmt --check`
Expected: sin salida de error.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/kinect .gitignore
git commit -m "feat(kinect): camera and BlazePose copied from the Just Dance bridge"
```

---

### Task 2: Cuadro de esqueletos de la 360

**Files:**
- Create: `crates/kinect/src/frame.rs` (y `pub mod frame;` en `lib.rs`)

**Interfaces:**
- Produces: `pub const FRAME_SIZE: usize = 0xAB0;`, `pub const SKELETON_SIZE: usize = 0x1C0;`, `pub const SKELETONS_OFFSET: usize = 0x30;`, `pub const VERSION: u32 = 5;`, `pub const HEADER_08: u32 = 0x511C;`
- Produces: `pub mod joint` con los 20 índices en el orden de `xam_nui.cc`: `HIP_CENTER = 0, SPINE = 1, SHOULDER_CENTER = 2, HEAD = 3, SHOULDER_L = 4, ELBOW_L = 5, WRIST_L = 6, HAND_L = 7, SHOULDER_R = 8, ELBOW_R = 9, WRIST_R = 10, HAND_R = 11, HIP_L = 12, KNEE_L = 13, ANKLE_L = 14, FOOT_L = 15, HIP_R = 16, KNEE_R = 17, ANKLE_R = 18, FOOT_R = 19` (`usize`).
- Produces: `#[derive(Clone, Copy, Debug, Default, PartialEq)] pub struct Skeleton { pub state: u32, pub tracking_id: u32, pub enrollment: u32, pub user: u32, pub position: [f32; 3], pub joints: [[f32; 3]; 20], pub joint_states: [u32; 20] }`
- Produces: `#[derive(Clone, Debug, Default, PartialEq)] pub struct SkeletonFrame { pub floor: [f32; 4], pub gravity: [f32; 4], pub skeletons: [Skeleton; 6] }`, `SkeletonFrame::to_xbox_bytes(&self) -> [u8; FRAME_SIZE]`

- [ ] **Step 1: Tests que fallan**

```rust
fn u32_at(b: &[u8], o: usize) -> u32 { u32::from_be_bytes(b[o..o + 4].try_into().unwrap()) }
fn f32_at(b: &[u8], o: usize) -> f32 { f32::from_be_bytes(b[o..o + 4].try_into().unwrap()) }

#[test]
fn empty_frame_is_0xab0_bytes_with_header() {
    let b = SkeletonFrame::default().to_xbox_bytes();
    assert_eq!(b.len(), 0xAB0);
    assert_eq!(u32_at(&b, 0x04), 5);
    assert_eq!(u32_at(&b, 0x08), 0x511C);
    assert!(b[0x30..].iter().all(|&x| x == 0));
}

#[test]
fn tracked_skeleton_lands_at_its_offsets() {
    let mut f = SkeletonFrame { floor: [0.0, 1.0, 0.0, 0.8], gravity: [0.0, -1.0, 0.0, 0.0], ..Default::default() };
    let s = &mut f.skeletons[1];
    s.state = 2;
    s.tracking_id = 7;
    s.enrollment = 0xFFFF_FFFF;
    s.position = [0.1, 0.2, 2.5];
    s.joints[joint::HEAD] = [1.0, 2.0, 3.0];
    s.joint_states[joint::FOOT_R] = 1;
    let b = f.to_xbox_bytes();
    let r = 0x30 + 0x1C0;
    assert_eq!(f32_at(&b, 0x1C), 0.8);
    assert_eq!(f32_at(&b, 0x24), -1.0);
    assert_eq!(u32_at(&b, r), 2);
    assert_eq!(u32_at(&b, r + 4), 7);
    assert_eq!(u32_at(&b, r + 8), 0xFFFF_FFFF);
    assert_eq!([f32_at(&b, r + 0x10), f32_at(&b, r + 0x18), f32_at(&b, r + 0x1C)], [0.1, 2.5, 1.0]);
    let head = r + 0x20 + 3 * 16;
    assert_eq!([f32_at(&b, head), f32_at(&b, head + 4), f32_at(&b, head + 8), f32_at(&b, head + 12)], [1.0, 2.0, 3.0, 1.0]);
    assert_eq!(u32_at(&b, r + 0x160 + 19 * 4), 1);
    assert!(b[0x30..r].iter().all(|&x| x == 0), "slot 0 stays empty");
    assert!(b[r + 0x1B0..r + 0x1C0].iter().all(|&x| x == 0));
}
```

- [ ] **Step 2: Verificar que fallan**

Run: `cargo test -p xenrust-kinect frame`
Expected: FAIL de compilación (`SkeletonFrame` no existe).

- [ ] **Step 3: Implementar `to_xbox_bytes`**

Las w (posición y cada articulación) se escriben 1.0 cuando `state != 0`. Si no, todo el esqueleto queda en 0. Los offsets salen de la tabla del spec.

- [ ] **Step 4: Verificar que pasan**

Run: `cargo test -p xenrust-kinect frame`
Expected: PASS (2 tests)

- [ ] **Step 5: Commit**

```bash
git add crates/kinect/src
git commit -m "feat(kinect): Xbox 360 skeleton frame layout"
```

---

### Task 3: Articulaciones Kinect desde MediaPipe

**Files:**
- Create: `crates/kinect/src/joints.rs` (y `pub mod joints;` en `lib.rs`)

**Interfaces:**
- Consumes: `pose::{Pose, Landmark, WIDTH, HEIGHT}`, `frame::{Skeleton, joint}`
- Produces: `pub const FOCAL_PX: f32 = 554.0;` (60° de campo horizontal en 640 px: 320 / tan 30°; se ajusta con el visor), `pub const SPINE_RATIO: f32 = 0.167;`, `pub const VISIBLE: f32 = 0.5;`
- Produces: `pub fn px_per_m(p: &Pose) -> f32` (copia de `BRIDGE\depth.rs` líneas 734-744, con sus índices), `pub fn skeleton_from_pose(p: &Pose) -> Skeleton`, `pub fn project(p: [f32; 3]) -> [f32; 2]` (píxel u, v en la imagen sin espejo).

`skeleton_from_pose`. Esta cuenta no la determinan la firma ni los tests:

```text
z    = FOCAL_PX / px_per_m(p)
u, v = medio de image[23] e image[24], en píxeles (x * 640, y * 480)
hip  = [-(u - 320) * z / FOCAL_PX, -(v - 240) * z / FOCAL_PX, z]
cam(i) = hip + [-world[i][0], -world[i][1], world[i][2]]
```

Las articulaciones son la tabla del spec aplicada sobre `cam(i)`. `state = 2`, `tracking_id = 0` (lo pone el tracker), `enrollment = user = 0xFFFF_FFFF`, `position` = hip_center. El estado de cada una es 2 si la visibilidad es al menos `VISIBLE`, si no 1. Las derivadas toman el mínimo de sus puntos. `project` es la inversa: `u = 320 - x * FOCAL_PX / z`, `v = 240 - y * FOCAL_PX / z`.

- [ ] **Step 1: Tests que fallan**

Helper de test: `fn synthetic(z: f32, du: f32) -> Pose`. Persona de frente: hombros en world x ±0.2 (11 = +0.2, la izquierda de MediaPipe), y -0.5; caderas en x ±0.1 (23 = +0.1), y 0; codos, muñecas y manos a los costados de los hombros; rodillas en y 0.45; tobillos y pies en y 0.85; orejas en y -0.7; z de mundo 0. Cada punto de imagen es `(320 + du + wx * FOCAL_PX / z, 240 + wy * FOCAL_PX / z)` normalizado, con visibilidad 0.9.

```rust
fn near(a: f32, b: f32) -> bool { (a - b).abs() < 0.01 }

#[test]
fn centred_person_lands_in_kinect_space() {
    let s = skeleton_from_pose(&synthetic(2.5, 0.0));
    let j = s.joints;
    assert!(near(j[joint::HIP_CENTER][0], 0.0) && near(j[joint::HIP_CENTER][1], 0.0) && near(j[joint::HIP_CENTER][2], 2.5));
    assert!(near(j[joint::SHOULDER_L][0], -0.2) && near(j[joint::SHOULDER_R][0], 0.2), "player's right is +x");
    assert!(near(j[joint::SHOULDER_CENTER][1], 0.5), "y up");
    assert!(near(j[joint::SPINE][1], 0.167 * 0.5));
    assert!(near(j[joint::FOOT_L][1], -0.85));
    assert_eq!(s.joint_states, [2; 20]);
    assert_eq!((s.state, s.enrollment, s.user), (2, 0xFFFF_FFFF, 0xFFFF_FFFF));
}

#[test]
fn distance_follows_body_size() {
    assert!(near(skeleton_from_pose(&synthetic(4.0, 0.0)).joints[joint::HIP_CENTER][2], 4.0));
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
    assert!((u - (320.0 + 60.0 + 0.2 * FOCAL_PX / 2.5)).abs() < 0.5 && (v - (240.0 - 0.5 * FOCAL_PX / 2.5)).abs() < 0.5);
}

#[test]
fn hidden_legs_are_inferred_and_finite() {
    let mut p = synthetic(2.5, 0.0);
    for i in 25..33 { p.image[i].visibility = 0.1; }
    let s = skeleton_from_pose(&p);
    for k in [joint::KNEE_L, joint::ANKLE_L, joint::FOOT_L, joint::KNEE_R, joint::ANKLE_R, joint::FOOT_R] {
        assert_eq!(s.joint_states[k], 1);
    }
    assert_eq!(s.joint_states[joint::HIP_L], 2);
    assert!(s.joints.iter().flatten().all(|v| v.is_finite()));
}

#[test]
fn degenerate_pose_stays_finite() {
    let mut p = synthetic(2.5, 0.0);
    p.world = [[0.0; 3]; 33];
    assert!(skeleton_from_pose(&p).joints.iter().flatten().all(|v| v.is_finite()));
}
```

- [ ] **Step 2: Verificar que fallan**

Run: `cargo test -p xenrust-kinect joints`
Expected: FAIL de compilación (`skeleton_from_pose` no existe).

- [ ] **Step 3: Implementar `px_per_m`, `skeleton_from_pose` y `project`** como arriba.

- [ ] **Step 4: Verificar que pasan**

Run: `cargo test -p xenrust-kinect joints`
Expected: PASS (6 tests)

- [ ] **Step 5: Commit**

```bash
git add crates/kinect/src
git commit -m "feat(kinect): MediaPipe landmarks to Kinect joints in camera space"
```

---

### Task 4: Seguimiento entre cuadros

**Files:**
- Create: `crates/kinect/src/tracker.rs` (y `pub mod tracker;` en `lib.rs`)

**Interfaces:**
- Consumes: `joints::skeleton_from_pose`, `frame::{SkeletonFrame, joint}`, `pose::Pose`
- Produces: `pub const GRAVITY: [f32; 4] = [0.0, -1.0, 0.0, 0.0];`, `pub const FLOOR_TAU_S: f32 = 1.0;`, `#[derive(Default)] pub struct Tracker`, `Tracker::frame(&mut self, poses: &[Pose], dt_s: f32) -> SkeletonFrame`

Reglas:
- La persona `poses[0]` va al lugar 0. `shortcut: solo poses[0]; con 2 jugadores, un lugar e id por persona.`
- El id de rastreo empieza en 1. Se mantiene mientras haya persona, y un cuadro sin nadie lo suelta: la próxima persona recibe el id siguiente.
- Piso: objetivo `d = -min(y de FOOT_L, y de FOOT_R)`. La primera vez se toma directo. Después, `d += (objetivo - d) * min(dt_s / FLOOR_TAU_S, 1)`. `floor = [0, 1, 0, d]`. Antes de ver a alguien es `[0; 4]`, y sin persona conserva el último valor.
- `gravity = GRAVITY` siempre.

- [ ] **Step 1: Tests que fallan** (el helper `synthetic` de la Task 3 pasa a `#[cfg(test)] pub(crate) fn synthetic` en `joints.rs` para reusarlo)

```rust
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
fn id_holds_while_seen_and_changes_after_leaving() {
    let mut t = Tracker::default();
    let p = [synthetic(2.5, 0.0)];
    let a = t.frame(&p, 0.033).skeletons[0].tracking_id;
    assert_eq!(t.frame(&p, 0.033).skeletons[0].tracking_id, a);
    t.frame(&[], 0.033);
    let b = t.frame(&p, 0.033).skeletons[0].tracking_id;
    assert!(a != 0 && b != 0 && b != a);
}

#[test]
fn floor_moves_smoothly() {
    let mut t = Tracker::default();
    t.frame(&[synthetic(2.5, 0.0)], 0.033);
    let mut lower = synthetic(2.5, 0.0);
    for w in &mut lower.world { w[1] += 0.1; }
    let d = t.frame(&[lower], 0.1).floor[3];
    assert!((d - (0.85 + 0.1 * 0.1)).abs() < 0.005, "a tenth of the way in 0.1 s");
}
```

(El piso del helper queda en 0.85 porque los pies están en world y 0.85 con la cadera a la altura del centro de la imagen, o sea en y 0.)

- [ ] **Step 2: Verificar que fallan**

Run: `cargo test -p xenrust-kinect tracker`
Expected: FAIL de compilación.

- [ ] **Step 3: Implementar `Tracker`**

- [ ] **Step 4: Verificar que pasan**

Run: `cargo test -p xenrust-kinect`
Expected: PASS en todos (los de las Tasks 1-4)

- [ ] **Step 5: Commit**

```bash
git add crates/kinect/src
git commit -m "feat(kinect): tracking id and floor plane across frames"
```

---

### Task 5: Kinect y visor

**Files:**
- Modify: `crates/kinect/src/lib.rs` (`Kinect`)
- Create: `crates/kinect/src/bin/kinect-view.rs`
- Modify: `docs/MAP.md` (fila 1: estado y números medidos)

**Interfaces:**
- Consumes: todo lo anterior.
- Produces: `pub struct Kinect`, `Kinect::open(camera: u32, models: &Path) -> Result<Kinect, Box<dyn Error>>` (una persona, `Backend::Auto`), `Kinect::next(&mut self) -> Result<KinectFrame, Box<dyn Error>>`, `pub struct KinectFrame { pub skeletons: SkeletonFrame, pub rgb: Vec<u8>, pub latency: Duration }`.

`next`: lee un `CameraFrame`. `ts_ms` es el `arrived` del cuadro medido desde que se abrió la cámara, en ms, siempre creciente (si repite, +1). Después corre `process`, y luego `tracker.frame` con `dt_s` = tiempo entre `arrived` consecutivos. `latency = arrived.elapsed()`.

Visor:
- Argumentos `--camera N` (0 por defecto) y `--models DIR` (`models` por defecto, relativo al directorio actual).
- Ventana de 640x480 con la imagen espejada.
- Cada articulación de `skeletons[0]` se dibuja con `project` y espejo (`639 - u`): punto de 3 px de radio, con color por lado para verificar el espejo. Izquierda del jugador en cian, derecha en magenta, centro en blanco, inferidas en gris.
- Los 19 huesos del Kinect son líneas: columna hip_center-spine-shoulder_center-head; brazos shoulder_center-shoulder-elbow-wrist-hand; piernas hip_center-hip-knee-ankle-foot.
- Título: `XenRust Kinect - {fps:.0} esqueletos/s - {ms:.0} ms - cadera a {z:.2} m`, con promedios de 1 s.
- Cada 10 s imprime la misma línea en la consola.
- Error al abrir o leer: `eprintln!` del error y `std::process::exit(1)`.
- Esc o cerrar la ventana termina.

- [ ] **Step 1: Implementar `Kinect` y el visor**

- [ ] **Step 2: Compilar y lint**

Run: `cargo build --release -p xenrust-kinect` y `cargo clippy -p xenrust-kinect --all-targets -- -D warnings`
Expected: sin errores.

- [ ] **Step 3: Cámara ocupada o ausente (manual)**

Run: `cargo run --release -p xenrust-kinect --bin kinect-view -- --camera 9`
Expected: un mensaje de error y código de salida 1, sin panic.

- [ ] **Step 4: Prueba con el usuario (manual; Just Dance y el puente cerrados para liberar la webcam)**

Run: `cargo run --release -p xenrust-kinect --bin kinect-view`
Expected:
- El título muestra unos 30 esqueletos/s y menos de 50 ms.
- Con la mano izquierda levantada, el punto cian sigue esa mano en la pantalla espejada.
- De pie a una distancia medida (por ejemplo 2 m), "cadera a" da esa distancia con ±0.3 m. Si no, se ajusta `FOCAL_PX` y se anota el valor nuevo con su porqué.

- [ ] **Step 5: Test de cuadros frescos (manual, necesita la cámara)**

Run: `cargo test --release -p xenrust-kinect -- --ignored slow_reader_gets_fresh_frames --nocapture`
Expected: PASS, "frames waiting: 0" o 1.

- [ ] **Step 6: Anotar en MAP.md y commit**

En la fila 1 de `docs/MAP.md`: los esqueletos/s, los ms y el `FOCAL_PX` medidos. Estado `done` si se cumplieron las tres metas del spec; si no, `open`, con lo que falta.

```bash
git add crates/kinect docs/MAP.md
git commit -m "feat(kinect): Kinect pipeline and skeleton viewer"
```
