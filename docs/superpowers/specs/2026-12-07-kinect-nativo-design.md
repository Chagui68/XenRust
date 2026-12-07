# Kinect nativo (parte 1): diseño

Aprobado por el usuario el 2026-12-07. Decisiones de base: ADR-003, ADR-007, ADR-008 y ADR-009.

## Para qué

En Xenia el juego recibe una imagen de profundidad fabricada desde la webcam, y su propio rastreador
la vuelve a convertir en esqueletos: llegan 13-16 por segundo durante las canciones, tarde, y a veces
marca "perfect" con el jugador quieto. XenRust le va a entregar al juego el esqueleto ya hecho,
directo desde la webcam. Esta parte construye esa pieza y la prueba sin el juego.

## Metas

- Webcam de la laptop (la primera cámara del sistema) a esqueleto Kinect de 20 articulaciones, a 30
  por segundo.
- Salida en el formato exacto que arma el juego en la 360 (ver "Formato del cuadro").
- Un visor para verlo andar: imagen de la webcam con el esqueleto encima, esqueletos por segundo y
  retraso.

## Fuera de esta parte

- Elegir otra cámara (ADR-009: viene después; la apertura queda en una sola función).
- Conectarlo a Xenia o al puente (ADR-008).
- Imagen de profundidad o de color para el juego.
- Dos jugadores: el cuadro tiene los 6 lugares del Kinect y la pose acepta un número de personas;
  se usa 1.
- Cámara inclinada: se supone la cámara derecha.

## Cómo sabemos que anda

- 30 esqueletos por segundo con la webcam de la laptop.
- Menos de 50 ms desde que llega el cuadro de la cámara hasta que el esqueleto está listo.
- En el visor, el esqueleto sigue al usuario, con la mano izquierda del usuario marcada como
  izquierda.

## Enfoques

- **Elegido:** cámara y pose del puente actual (código del usuario, ya probado en esta laptop) más
  una parte nueva que pasa los puntos de MediaPipe a articulaciones Kinect y arma el cuadro.
- Descartado, otro modelo de pose: no hay ganancia medida y BlazePose ya da puntos 3D en metros acá.
- Descartado, Media Foundation a mano en lugar de nokhwa: más código, y nokhwa ya anda con el hilo
  que guarda solo el cuadro más nuevo.
- Descartado, fabricar profundidad para el rastreador de la consola: ADR-007.

## Diseño

Un workspace de Cargo en la raíz de XenRust con un crate, `crates/kinect` (`xenrust-kinect`,
edición 2024), con estos módulos:

- `camera.rs`: copia de `Native-port\Just Dance 2015\rust\bridge\src\camera.rs`. 640x480 a 30, un
  hilo que guarda solo el cuadro más nuevo, la cámara nunca se suelta (nokhwa 0.10.11 se cae al
  soltarla). Cada cuadro guarda el momento en que llegó, para medir el retraso.
- `pose.rs`: copia de `pose.rs` del puente: BlazePose (detector y landmarks, ONNX) con `ort` en
  DirectML, con su suavizado One-Euro. Da 33 puntos de imagen y 33 puntos de mundo (metros, origen
  en el centro de la cadera, y hacia abajo).
- `joints.rs` (nuevo): 33 puntos de MediaPipe a 20 articulaciones Kinect en el espacio de la cámara.
- `frame.rs` (nuevo): `SkeletonFrame` y `to_xbox_bytes()`, los 0xAB0 bytes big-endian.
- `bin/kinect-view.rs`: el visor (minifb, como `preview.rs` del puente).

Los modelos (`pose_detector.onnx`, `pose_landmarks_detector.onnx`, de MediaPipe, Apache 2.0) no
entran al repo: van en `models/`, ignorado por git, copiados de `Native-port\Just Dance 2015\models`.

### Espacio del Kinect

Metros, origen en la cámara, y hacia arriba, z hacia el jugador, x positiva hacia la derecha del
jugador que mira a la cámara. Así lo muestra el log real del juego (`xenia-skeleton.csv`): mano
izquierda con x menor que la derecha, cadera a z ≈ 2.5 m, piso en y ≈ -0.75 m.

- Distancia: z de la cadera = foco en píxeles / píxeles por metro del cuerpo. Píxeles por metro como
  `px_per_m` en `depth.rs` del puente; el foco sale del campo de visión de la webcam (constante, a
  ajustar con el visor).
- Centro de la cadera en x, y: su punto de imagen, proyectado a esa distancia.
- Cada articulación: centro de la cadera más su punto de mundo de MediaPipe, con y invertida y la x
  orientada como arriba.
- Sin espejo: con la imagen tal cual llega, la "izquierda" de MediaPipe es la izquierda del jugador.
  El visor puede mostrar la imagen espejada; eso no toca los datos.

### Articulaciones

Índices de MediaPipe entre paréntesis.

| Kinect | Origen |
| --- | --- |
| hip_center | medio de caderas (23, 24) |
| spine | 0.167 del camino de hip_center a shoulder_center |
| shoulder_center | medio de hombros (11, 12) |
| head | medio de orejas (7, 8) |
| shoulder, elbow, wrist izquierdos | 11, 13, 15 |
| hand izquierda | medio de meñique e índice (17, 19) |
| shoulder, elbow, wrist derechos | 12, 14, 16 |
| hand derecha | medio de (18, 20) |
| hip, knee, ankle, foot izquierdos | 23, 25, 27, 31 |
| hip, knee, ankle, foot derechos | 24, 26, 28, 32 |

La proporción de spine (0.167) es el promedio de 2174 esqueletos del log real del juego. Ese log
también da la cabeza 0.19 m sobre shoulder_center: sirve para revisar que medio de orejas cae
cerca.

Estado de cada articulación: 2 (rastreada) si la visibilidad de MediaPipe es al menos 0.5, si no 1
(inferida). Las derivadas toman el estado más bajo de sus puntos.

### Formato del cuadro

Tomado de `xk2\src\xenia\kernel\xam\xam_nui.cc` (`LogSkeletons`, `XamNuiIdentityOnFrame`), que lee
el cuadro que arma el juego. Todo big-endian.

| Offset | Campo |
| --- | --- |
| +0x00 | desconocido (0) |
| +0x04 | versión: 5 |
| +0x08 | 0x511C (sin confirmar qué es) |
| +0x0C | desconocido (0) |
| +0x10 | plano del piso: a, b, c, d (f32) |
| +0x20 | normal de gravedad: x, y, z, w (f32) |
| +0x30 | 6 esqueletos, 0x1C0 cada uno |

Cada esqueleto:

| Offset | Campo |
| --- | --- |
| +0x000 | estado: 0 ninguno, 2 rastreado |
| +0x004 | id de rastreo (distinto de 0 si está rastreado) |
| +0x008 | índice de enrolamiento |
| +0x00C | índice de usuario |
| +0x010 | posición: x, y, z, w (f32) |
| +0x020 | 20 articulaciones: x, y, z, w (f32, w = 1) |
| +0x160 | 20 estados (u32): 0, 1 o 2 |
| +0x1B0 | 16 bytes desconocidos (0) |

Total: 0x30 + 6 × 0x1C0 = 0xAB0. El juego manda 0xAE0 bytes en el mensaje 0x2B002; los 0x30 del
final quedan para la parte 3.

Valores sin confirmar, que se escriben así hasta la parte 3: los campos desconocidos en 0, 0x511C en
+0x08, normal de gravedad (0, -1, 0, 0), índices de enrolamiento y usuario 0xFFFFFFFF. El plano del
piso es (0, 1, 0, d), con d = -y del pie más bajo, suavizado (el log real da d entre 0.74 y 0.90).

### Visor

Ventana de 640x480: la imagen de la webcam espejada (como un espejo), las 20 articulaciones y sus
huesos encima, con color distinto para las inferidas. El título muestra esqueletos por segundo y
retraso en ms. Cada 10 s imprime una línea con los mismos números.

## Pruebas

- `frame.rs`: tamaño 0xAB0, offsets de la tabla y big-endian (escribir un cuadro conocido y leer
  campos sueltos).
- `joints.rs`: una pose sintética con puntos conocidos da las articulaciones esperadas: lados
  correctos, y hacia arriba, spine en 0.167, distancia por píxeles por metro.
- `camera.rs`: el test ignorado del puente (`slow_reader_gets_fresh_frames`), que necesita la cámara.
- A mano, con el visor: 30 por segundo, menos de 50 ms, lados correctos.

## Lo que queda para quien lo construye

- El foco de la webcam de la laptop: empezar con 60° de campo horizontal y ajustar con el visor para
  que la cadera dé una distancia creíble.
- Cómo se ve el visor, más allá de lo de arriba.
