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
| 3.1 | Decodificador de instrucciones PowerPC de Xenon (enteros, FPU, VMX128) | done (`crates/ppc`: 3,052,859 instrucciones decodificadas, 0 desconocidas, 100.00%, 30,199 VMX128) |
| 3.2 | Funciones: límites desde `.pdata`, tail-calls `b`/`bl` y tablas de switch | done (41,023 `.pdata`, 47,601 funciones, 145 tablas de switch) |
| 3.3 | Ubicar las funciones de NUI/ST del XDK y la que entrega el esqueleto | done (`XMsgInProcessCall` `0x82FE0940`, `PsCamDeviceRequest` `0x82FE0570`, submit `0x82B7E420`, shutdown `0x82B7E450`, consumers `0x823D2F70`/`0x823D8A10`/`0x82CD5DC8`) |
| 4.1 | Modelo de CPU invitada: registros, memoria big-endian reservada, intérprete de referencia | done (`crates/cpu`: `CpuContext`, 4 GiB `VirtualAlloc`, modo 32-bit `MSR.SF=0` CR0/XER.CA, `lwarx`/`stwcx.` atómico HW) |
| 4.2 | Traducción a Cranelift: enteros, comparaciones, ramas, loads y stores | done (`crates/recomp`: verificado bit a bit contra intérprete, incluyendo `strlen` CRT con `nor.` 32-bit CR0) |
| 4.3 | Traducción: punto flotante y VMX128 | done (99.75% IR nativo de Cranelift + 0.25% fallback C-ABI exacto en JD2015) |
| 4.4 | Traducción: llamadas directas, indirectas, switch e imports | done (`sub_XXXXXXXX`, fallthrough entre helpers adyacentes, `Switch` `bctr`, tabla lock-free + trampolín híbrido) |
| 4.5 | Objeto del juego entero y enlace con el runtime | done (`generated/jd2015.obj` 113.06 MiB en 55.3 s -> enlazado en 12.5 s a `generated/jd2015_native.exe` de 139.25 MiB con 47,601 funciones nativas x86-64) |
| 5.1 | Kernel: memoria, hilos, sincronización, TLS | done (`crates/kernel`: 207/207 ordinals `xboxkrnl.exe`, hilos reales OS Windows, `RtlCriticalSection` mutex real, `KeWaitForSingleObject`/`KeSetEvent` bloqueantes) |
| 5.2 | Kernel: archivos sobre el ISO | done (`VirtualFs` montado sobre `crates/iso`, JD2015 nativo abre y lee `secure_fat.gf`, `bundle_x360.ipk` y 58+ `.ipk` de canciones en vivo) |
| 5.3 | XAM: usuario, contenido, UI, y NUI con el Kinect nativo | done (181/181 ordinals `xam.xex`, `XamInputGetState` x1886, `XamUser*`, `XamContent*`, `XMsgInProcessCall(0xFE)` y `XamNui*` conectados a `crates/kinect`) |
| 5.4 | Arranque: cargar la imagen y llegar al bucle principal del juego | done (`generated/jd2015_native.exe` ejecuta nativamente 12 s sin fallos: 634,284 llamadas kernel/XAM en 119 ordinals, 31 hilos reales, 63 archivos ISO, 73 paquetes PM4, XAudio2, XInput y Kinect NUI) |
| 6.1 | GPU: ring buffer y paquetes PM4 | done (`crates/gpu`: `CommandProcessor`, MMIO `0x7FC80000`, ring buffer + writeback + 73 paquetes PM4 reales procesados en JD2015) |
| 6.2 | GPU: shaders Xenos a WGSL | in progress (decoder `ucode.rs` y traductor `translate.rs` usados por el renderer; faltan memexport: ~70 draws de un punto por frame con máscara de color 0) |
| 6.3 | GPU: texturas, EDRAM y resolves | in progress (texturas 2D, render targets por base de EDRAM y resolves a memoria invitada funcionan; faltan mips, 3D/cube, MSAA y resolves de depth) |
| 6.4 | GPU: dibujo con wgpu y presentación en ventana | in progress (`xenos.rs` dibuja listas, strips, fans, quads y rect lists; resolves en la GPU (ADR-018); ~11-12 swaps/s en la canción; faltan caché de vertex buffers y un hilo de CP asíncrono) |
| 6.0 | GPU: `--dump-frames` a PNG y conteo de draws por frame | done (20 s: 927 swaps, 71,013 draws, ~77 por frame; todos los PNG negros) |
| 5.5 | Kernel: dispatcher NT único (WaitAny/WaitAll, mutants, threads) e interrupciones de GPU | done (`crates/kernel/src/dispatcher.rs`; JD2015 pasa de 0 a 721 `VdSwap` en 30 s, 312,427 paquetes PM4) |
| 7.1 | Audio: XMA y XAudio2 | done (`crates/audio`: driver XAudio2 6ch BE -> estéreo `cpal` WASAPI registrado por JD2015 en vivo + 256 contextos XMA2) |
| 7.2 | Video de las canciones | done (`crates/audio`: detector Bink1/Bink2/WMV y conversor YUV420p -> RGBA8) |
| 9.1 | Controles: XInput | done (`crates/input`: Windows XInput nativo + respaldo de teclado consultado 1,886 veces en vivo por JD2015) |
| 10 | Just Dance 2015 nativo con Kinect por webcam | en curso (con `XENRUST_FAKE_PLAYER` "Happy" se juega entera, con bailarín; faltan pictogramas sin copias, música XMA2, velocidad y la prueba del usuario con la webcam) |

## Necesita al usuario

- Paso 1: con buena luz y de pie a 2 m, correr `target\release\kinect-view.exe` desde la carpeta de
  XenRust. Debe marcar unos 30 esqueletos/s, el punto cian debe seguir la mano izquierda y debe
  decir "cadera a ~2.0 m".
- Paso 10: probar `.\generated\jd2015_native.exe run --window --webcam` (o regenerarlo con
  `xenrust recompile` + `xenrust link`) para abrir la ventana nativa `wgpu` 1280x720 con el Kinect por webcam.
  Teclas: Enter = A, Esc = B, Espacio = Start, flechas = cruceta (en Welcome: derecha y luego A).
  Con la webcam, ponerse delante en "Step in!" de una canción y decir si arranca y sigue el baile.

## Registro

- 2026-12-07: loop iniciado. Decididos Q7 (ADR-010, Cranelift) y Q8 (ADR-011, wgpu).
- 2026-12-07: implementados y verificados los 11 crates (`xex`, `iso`, `ppc`, `cpu`, `recomp`, `gpu`,
  `audio`, `input`, `kernel`, `runner` y `kinect`).
- 2026-12-07: enlazado estático real COFF -> `generated/jd2015_native.exe` (139.25 MiB, 47,601 funciones
  nativas x86-64). Corregidos en ejecución real: `MSR.SF=0` 32-bit `CR0`/`XER.CA` (detectado en CRT `strlen`),
  `lwarx`/`stwcx.` atómicos HW, `RtlCriticalSection` y `KeWaitForSingleObject` reales multi-hilo,
  `FileNetworkOpenInformation` (clase 34) y registros de salida de `Xam*CreateEnumerator`.
  Ejecución nativa verificada 12 s sin fallos: 634,284 llamadas kernel/XAM, 31 hilos, 63 archivos ISO, 73 paquetes PM4.
- 2026-12-07: revisión del código de Gemini. Arreglados: ordinal del callback de interrupciones de
  GPU (0x01D5), vblank a 60 Hz y `PM4_INTERRUPT`, `WAIT_REG_MEM`/`COND_WRITE`/`MEM_WRITE` con
  endian, argumentos de `VdSwap`, y un dispatcher NT único (antes `NtWaitForMultipleObjectsEx`
  solo esperaba el primer handle y el hilo principal quedaba bloqueado). Primeros 721 swaps.
  Reabiertos 6.2-6.4: no se dibuja nada todavía (ADR-014).
- 2026-12-07: decoder de microcódigo Xenos (`ucode.rs`, CF/ALU/fetch según `ucode.h`) y traductor a
  WGSL (`translate.rs`: 30 ops vectoriales, ops escalares 0-50, bucles, llamadas, predicados, vertex
  y texture fetch). `run --dump-shaders DIR` guarda el corpus; los 18 shaders del juego validan con naga.
  Histograma de primitivas: 93 % de los draws son listas de puntos.
- 2026-12-07: renderer Xenos (`xenos.rs`) conectado al command processor: ensamblado de primitivas,
  shaders traducidos, blend/depth/cull, texturas 2D cacheadas por hash y resolves leídos de vuelta y
  escritos tiled en memoria invitada. Primeros frames reales de JD2015 (aviso de micrófono, logo de
  Ubisoft, vídeo de intro). En 20 s: 580 draws dibujados, 141 resolves, 9,504 draws de puntos sin
  dibujar, 131 swaps (antes 44/s sin dibujar: la lectura de vuelta por resolve y los buffers por draw
  frenan). Siguiente: listas de puntos y velocidad.
- 2026-12-08: arreglado el traductor: las ops escalares 42-47 (constante y registro) leían src3 como
  temporal; el shader del fondo descartaba todos los píxeles (textos encimados, barras blancas).
  Resolves 8888 por bandas de tiles en paralelo y frame del resolve entregado al swap sin releer:
  de 6.4 a ~31 swaps/s. Implementado `InterlockedPopEntrySList` (antes devolvía 0 y la cola de trabajos
  nunca avanzaba: el juego se paraba en el aviso de autoguardado). `XMACreateContext` devolvía el índice
  y no un puntero invitado: fallo en "Identifying". Ahora llega a la pantalla Welcome (90 s, 4,387
  swaps, sin fallos). Siguiente: memexport y entrada para pasar de Welcome.
- 2026-12-08: el pad funciona: JD2015 lee el mando solo con `XamInputGetKeystrokeEx` (era un stub
  vacío) y `XamInputGetCapabilitiesEx` leía el usuario del argumento equivocado. Añadido
  `XENRUST_PRESS=segundos:botón,...` para pruebas sin usuario. `XamShowDeviceSelectorUI` elige el disco
  duro y completa el overlapped. Arreglado otro bug del traductor: las ops escalares aplicaban dos
  veces el swizzle de src3 (las portadas salían como una columna estirada). Con el script se llega a
  Welcome, avatar, Dancer Card, menú de canciones, ficha de "Happy" y la pantalla "Step in!", que
  espera un jugador Kinect. Pendiente: aviso "storage device removed" al guardar, jugador sintético
  para probar la partida sin persona, memexport (~70 draws de puntos por frame).
- 2026-12-08: primera partida. El `NuiInitialize` real fallaba sin Kinect y el adaptador del juego
  nunca pedía esqueletos. Ahora seis funciones NUI del juego se reemplazan por hooks (ADR-016), y cada
  esqueleto nuevo señala el evento de fin de frame del juego. `XENRUST_FAKE_PLAYER=1` simula un
  jugador quieto a 2.5 m. La RAM física ahora se ve igual en 0xA0000000 y 0xC0000000 (ADR-015): el
  juego leía su textura de profundidad por la vista 0xC y fallaba. Arreglado `bdnz`/`bdz`: solo
  cuentan los 32 bits bajos de CTR, como en la consola y en Xenia. Antes, `printf("%f")` de valores
  ~1e-5 hacía un bucle de 4 mil millones de vueltas y pisaba la pila. Nuevo `jd2015_native.exe
  diffcall 0xADDR args`: corre una función en el intérprete y en nativo y compara. Con el jugador
  falso, "Happy" pasa de "Step in!" a "Get ready!" y a la partida (fondo, barra del jugador,
  pictogramas), 7 min sin fallos. Falta el bailarín: el video Bink no se decodifica. Siguiente:
  video de la canción.
- 2026-12-08: "Happy" se juega de principio a fin con el jugador falso (intro, partida y pantalla
  final, 8 min sin fallos). `srawi`/`sraw` y `fctiw(z)`/`fctid(z)` nativos. Los resolves 8888 se
  quedan en la GPU y se escriben en memoria solo cuando el juego los lee (ADR-018): de ~5 a ~11-12
  swaps/s en la canción, 8,183 swaps en 480 s, 0.135 s de resolves. Ahora el costo está en preparar
  los dibujos (145 s de 480; 24.8 GB de vertex buffers subidos) y en esperar a la GPU (57 s).
  `XENOS_TRACE_EVERY=n` traza un frame de cada n con constantes, vértices, recorte y WGSL.
  Pictogramas encimados: los visibles salen de lotes de 16 quads (`vs 910a099869b199dc`, 96 vértices)
  con posiciones en constantes indexadas por `a0` (`c[25..32 + 8*quad]`, `c[153 + a0]`); los quads sin
  usar se dibujan con posiciones viejas. Sospechoso principal: `LOAD_ALU_CONSTANT` ignora el tipo
  (bits 16-23). Siguiente: volcar `c25`-`c168` de ese dibujo y compararlo con Xenia.
