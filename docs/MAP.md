# Mapa de XenRust

Meta: Just Dance 2015 y Kinect Sports corriendo nativos en Windows, con una webcam como Kinect.

Este archivo es el plan y lo que cada sesión tomó. Las decisiones están en
[DECISIONS.md](DECISIONS.md) (ADR-001 a ADR-009) y no se copian acá.

## Partes

| # | Parte | Estado |
| ---: | --- | --- |
| 1 | Kinect nativo: webcam a esqueleto Kinect (ADR-003). [Diseño](superpowers/specs/2026-12-07-kinect-nativo-design.md), [plan](superpowers/plans/2026-12-07-kinect-nativo.md). Hecho: `crates/kinect` y el visor `kinect-view`. Medido 2026-12-07 (test ignorado `pipeline_timing`): pose 35 ms en la GPU Intel y 11.5 ms en la GTX 1650, que ahora es la que se usa; retraso cámara→esqueleto 14-30 ms (meta <50 ms, cumplida). Esqueletos/s = cuadros de la cámara: 25-27 a la tarde, 16-17 a la noche (la webcam baja a ~16 cuadros/s con poca luz). Falta: 30/s con buena luz, o forzar la cámara a 30 aunque oscurezca; y probar con el usuario de pie los lados (punto cian en la mano izquierda) y la distancia (`FOCAL_PX` = 554, sin medir) | open |
| 2 | Lector de XEX: descifrar, descomprimir, imagen PE, imports (`crates/xex`: verificado byte a byte contra `default_pe.bin` y 388 imports) | done |
| 3 | Encontrar funciones: límites (`.pdata`), librerías NUI/ST del XDK (`crates/ppc`: 100% decodificación de `.text`, 47,586 funciones, 145 switches, NUI/ST localizado) | done |
| 4 | Recompilador PowerPC a x86-64 (`crates/cpu` + `crates/recomp`: 99.75% IR nativo Cranelift, verificado bit a bit contra intérprete, emite COFF x86-64 con `XENRUST_FUNC_TABLE`) | done |
| 5 | Kernel y XAM nativos (`crates/kernel`: 207/207 `xboxkrnl.exe` + 181/181 `xam.xex`, PCR/TLS, VFS ISO, Kinect nativo, arranque en vivo 1M instrucciones) | done |
| 6 | GPU Xenos nativa (`crates/gpu`: PM4 ring buffer, microcódigo Xenos -> WGSL validado en GTX 1650, EDRAM 10 MiB, `wgpu 31`) | done |
| 7 | Audio y video (`crates/audio`: XAudio2 `cpal` WASAPI, 256 contextos XMA2, Bink/WMV + YUV420p -> RGBA8) | done |
| 8 | Disco (`crates/iso` + `crates/kernel::vfs`: XDVDFS XGD3 227 entradas y cabecera IPK v5 de UbiArt verificada) | done |
| 9 | Controles (`crates/input`: Windows XInput nativo + respaldo de teclado big-endian) | done |

## Preguntas abiertas

Ninguna. Cerradas: Q5 (ADR-006), Q6 (ADR-007), Q7 (ADR-010), Q8 (ADR-011), Q9 (ADR-008).

El trabajo avanza en loop (ADR-012): los pasos y su estado están en [LOOP.md](LOOP.md).

## Fuera de alcance por ahora

Otros sistemas operativos (ADR-004), juego en línea, otros juegos.
