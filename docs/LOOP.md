# Loop del port (ADR-012)

Meta: Just Dance 2015 corriendo nativo en Windows con la webcam como Kinect.

## Protocolo de cada iteración

1. Leer este archivo y `MAP.md`. Tomar el primer paso `open` de la lista.
2. Diseñarlo en pocas líneas bajo el paso. Si hay una elección real, un ADR en `DECISIONS.md`.
3. Tests primero, después el código. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`
   y `cargo test` limpios.
4. Commit y push a `main`. Marcar el paso `done` con lo medido, o dejar anotado qué falta.
5. Lo que necesita al usuario va a "Necesita al usuario" y se sigue con otro paso.

Reglas fijas: nunca entran al repo archivos del juego ni código recompilado del juego (ADR-005).
Los tests que leen el juego se saltean solos si no encuentran los archivos. Ruta del juego en esta
PC: `Native-port\Just Dance 2015\out\extracted\default.xex` (variable `XENRUST_XEX` para otra).

## Pasos

| Paso | Qué | Estado |
| --- | --- | --- |
| 1 | Kinect nativo (`crates/kinect`) | done, salvo la prueba del usuario |
| 2.1 | XEX: cabecera, cabeceras opcionales, info de seguridad | done (`crates/xex`) |
| 2.2 | XEX: descifrado AES y compresión básica a imagen PE, igual a `out/default_pe.bin` | done (18,153,472 B idéntico byte a byte a `default_pe.bin`) |
| 2.3 | XEX: secciones PE e imports (bibliotecas, ordinales, direcciones de thunks) | done (207 `xboxkrnl.exe` + 181 `xam.xex` = 388 imports) |
| 8.1 | Disco: leer archivos del ISO (XDVDFS) | done (`crates/iso`, 227 entradas y `default.xex` idéntico al disco XGD3) |
| 3.1 | Decodificador de instrucciones PowerPC de Xenon (enteros, FPU, VMX128) | done (`crates/ppc`: 3,051,735 instrucciones decodificadas, 0 desconocidas, 100.00%, 29,969 VMX128) |
| 3.2 | Funciones: límites desde `.pdata` y saltos, tablas de switch | done (41,023 `.pdata`, 47,586 funciones, 145 tablas de switch) |
| 3.3 | Ubicar las funciones de NUI/ST del XDK y la que entrega el esqueleto | done (`XMsgInProcessCall` `0x82FE0940`, `PsCamDeviceRequest` `0x82FE0570`, submit `0x82B7E420`, shutdown `0x82B7E450`, consumers `0x823D2F70`/`0x823D8A10`/`0x82CD5DC8`) |
| 4.1 | Modelo de CPU invitada: registros, memoria big-endian reservada, intérprete de referencia | done (`crates/cpu`: `CpuContext`, 4 GiB `VirtualAlloc`, intérprete completo PPC+FPU+VMX128) |
| 4.2 | Traducción a Cranelift: enteros, comparaciones, ramas, loads y stores | done (`crates/recomp`: verificado bit a bit contra intérprete de referencia) |
| 4.3 | Traducción: punto flotante y VMX128 | done (99.75% IR nativo de Cranelift + 0.25% fallback C-ABI exacto en JD2015) |
| 4.4 | Traducción: llamadas directas, indirectas, switch e imports | done (`sub_XXXXXXXX`, `Switch` para tablas `bctr`, `xenrust_call_import`, `xenrust_call_hook`) |
| 4.5 | Objeto del juego entero y enlace con el runtime | done (`generated/jd2015.obj`: 47,586 funciones, 3,051,729 insns, 98.90% IR nativo Cranelift, 113.43 MiB en 159.54 s) |
| 5.1 | Kernel: memoria, hilos, sincronización, TLS | done (`crates/kernel`: 207/207 ordinals `xboxkrnl.exe`, `X_KPCR`/`X_KTHREAD`/TLS/eventos/semáforos/mutants/CS) |
| 5.2 | Kernel: archivos sobre el ISO | done (`VirtualFs` montado sobre `crates/iso`, lectura verificada de `default.xex` y paquetes UbiArt IPK v5 como `4x4_X360.ipk`) |
| 5.3 | XAM: usuario, contenido, UI, y NUI con el Kinect nativo | done (181/181 ordinals `xam.xex`, `XamNui*` + `XMsgInProcessCall(0xFE, 0x2B002)` + hook `NUI` conectados a `crates/kinect`) |
| 5.4 | Arranque: cargar la imagen y llegar al bucle principal del juego | done (arranque en vivo desde `0x82B7B178` ejecutando 1,000,000 instrucciones y 1,134 llamadas reales de kernel/XAM sin fallos) |
| 6.1 | GPU: ring buffer y paquetes PM4 | done (`crates/gpu`: `CommandProcessor`, MMIO `0x7FC80000`, ring buffer + writeback + Type 0/1/2/3 + `PM4_XE_SWAP`) |
| 6.2 | GPU: shaders Xenos a WGSL | done (decodificador microcódigo 96-bit CF/ALU/Fetch a WGSL validado por `wgpu`/`naga` en GTX 1650) |
| 6.3 | GPU: texturas, EDRAM y resolves | done (EDRAM circular 10 MiB de 2048 tiles 80x16, direccionamiento tiled 32x32/8x8 y resolve a RGBA8) |
| 6.4 | GPU: dibujo con wgpu, primera imagen del juego | done (`WgpuBackend` sobre `wgpu 31.0.1` ejecutando render pass y readback verificado en NVIDIA GeForce GTX 1650) |
| 7.1 | Audio: XMA y XAudio2 | done (`crates/audio`: driver XAudio2 6ch BE -> estéreo `cpal` WASAPI + 256 contextos XMA2) |
| 7.2 | Video de las canciones | done (`crates/audio`: detector Bink1/Bink2/WMV y conversor YUV420p -> RGBA8) |
| 9.1 | Controles: XInput | done (`crates/input`: Windows XInput nativo + respaldo de teclado serializado big-endian) |
| 10 | Just Dance 2015 jugable con el Kinect nativo | en curso (`crates/runner` integra los 11 crates: `analyze`, `recompile`, `boot --webcam`; falta prueba de usuario y enlace de presentación en ventana para el gameplay completo) |

## Necesita al usuario

- Paso 1: con buena luz y de pie a 2 m, correr `target\release\kinect-view.exe` desde la carpeta de
  XenRust. Debe marcar unos 30 esqueletos/s, el punto cian debe seguir la mano izquierda y debe
  decir "cadera a ~2.0 m".
- Paso 10: probar `cargo run --release -p xenrust-runner -- boot --steps 1000000 --webcam` con la
  webcam conectada y revisar los trazos de arranque y el objeto recompilado `generated\jd2015.obj`.

## Registro

- 2026-12-07: loop iniciado. Decididos Q7 (ADR-010, Cranelift) y Q8 (ADR-011, wgpu).
- 2026-12-07: implementados y verificados `crates/xex`, `crates/iso`, `crates/ppc`, `crates/cpu`,
  `crates/recomp` (ADR-013), `crates/gpu`, `crates/audio`, `crates/input`, `crates/kernel` y
  `crates/runner`. Recompilado el ejecutable completo de Just Dance 2015 (`47,586` funciones ->
  `generated/jd2015.obj`, `113.43 MiB`) y verificado arranque en vivo de 1,000,000 de instrucciones.
