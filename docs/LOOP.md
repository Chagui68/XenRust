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
| 6.3 | GPU: texturas, EDRAM y resolves | in progress (texturas 2D, render targets por base de EDRAM, alias `mode 5` D24S8->RGBA8 (ADR-019) y resolves en GPU (ADR-018) funcionan; faltan mips, 3D/cube y resolves de depth) |
| 6.4 | GPU: dibujo con wgpu y presentación en ventana | in progress (`xenos.rs` con slicing de vertex buffers, arenas reutilizables, batching por `RenderPass`, caché de `BindGroup`, `PipelineKey` normalizado, CP asíncrono y lectura de vuelta doble buffer (ADR-019): 20-34 swaps/s en "Happy" incluso con sync; `VdSwap` espera al vblank de 60 Hz (ADR-020): menús a 56-62 swaps/s en vez de 82) |
| 6.0 | GPU: `--dump-frames` a PNG y conteo de draws por frame | done (20 s: 927 swaps, 71,013 draws, ~77 por frame; todos los PNG negros) |
| 5.5 | Kernel: dispatcher NT único (WaitAny/WaitAll, mutants, threads) e interrupciones de GPU | done (`crates/kernel/src/dispatcher.rs`; JD2015 pasa de 0 a 721 `VdSwap` en 30 s, 312,427 paquetes PM4) |
| 7.1 | Audio: XMA y XAudio2 | done (`crates/audio`: driver XAudio2 6ch BE -> estéreo `cpal` WASAPI registrado por JD2015 en vivo + 256 contextos XMA2) |
| 7.2 | Video de las canciones | done (`crates/audio`: detector Bink1/Bink2/WMV y conversor YUV420p -> RGBA8) |
| 9.1 | Controles: XInput | done (`crates/input`: Windows XInput nativo + respaldo de teclado consultado 1,886 veces en vivo por JD2015) |
| 10 | Just Dance 2015 nativo con Kinect por webcam | en curso (ruta rápida GPU + CP asíncrono + fix de alias EDRAM `mode 5` implementados; pictogramas verificados en vivo en "Happy": uno por posición y sin estelas; música XMA2 con FFmpeg como DLL (ADR-026); falta VMX128 nativo para Bink a 30 fps (en curso, ADR-021: video de ~1.4 a ~10 cuadros/s), partidas guardadas en `saves/` junto al ejecutable (ADR-023, ADR-024) y prueba del usuario con webcam; botones en línea "World Dance Floor" y Uplay ocultos, ADR-025) |

## Necesita al usuario

- Paso 1: con buena luz y de pie a 2 m, correr `target\release\kinect-view.exe` desde la carpeta de
  XenRust. Debe marcar unos 30 esqueletos/s, el punto cian debe seguir la mano izquierda y debe
  decir "cadera a ~2.0 m".
- Paso 10: probar `.\generated\jd2015_native.exe run --window --webcam` (o regenerarlo con
  `xenrust recompile` + `xenrust link`) para abrir la ventana nativa `wgpu` 1280x720 con el Kinect por webcam.
  Teclas: Enter = A, Esc = B, Espacio = Start, flechas = cruceta (en Welcome: derecha y luego A).
  Con la webcam, ponerse delante en "Step in!" de una canción y decir si arranca y sigue el baile.
- Cursor de la cámara: con `--webcam`, lente destapada y luz, a ~2 m. En Welcome, empujar la
  mano derecha hacia la pantalla a la altura del pecho o del estómago (por encima del hombro el
  juego pone la mano roja arriba y no deja controlar). Debe salir la mano blanca y seguirla.
  Cada 2 s la terminal imprime `[kinect] ... fps, brightness .../255, ...`: pegar esas líneas
  si no funciona. Bailar una canción entera y decir si se pausa sola.
- Silueta (ADR-028): con `--webcam`, el recuadro de abajo a la izquierda de los menús debe mostrar
  tu silueta azul y seguir tu mano; en "Step in!" tu silueta debe aparecer en un carril. Decir si
  se ve y si sigue a la mano.
- Video de la canción trabado: correr `$env:XENRUST_SAMPLE_CPU='60-90'` y luego
  `.\generated\jd2015_native.exe run --window --webcam`, entrar a una canción antes del segundo
  60 y pegar lo que imprime la terminal.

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
- 2026-12-08: (Antigravity / Gemini) Ruta rápida del renderer Xenos, CP asíncrono y fix raíz de
  pictogramas encimados (ADR-019):
  - `crates/gpu/src/pm4.rs`: corregido `constant_base` para `SET_CONSTANT`/`LOAD_ALU_CONSTANT`
    (bits 16-23) y writeback de `CP_RB_RPTR` en cada `XE_SWAP`.
  - `crates/gpu/src/translate.rs` + `xenos.rs` + `cpu/src/memory.rs`: `VertexFetchSlice` +
    `read_bytes_into` suben solo los vértices accedidos (263 MiB en "Happy" vs 24.8 GB antes, 94x
    menos); cuatro arenas reutilizables, batching por `RenderPass`, caché de `BindGroup`,
    `PipelineKey` normalizado (`shader compile` baja de 48.5 s a 0.20-0.53 s), `cpu_epoch` por
    swap y lectura de vuelta doble buffer (`gpu wait` baja de 57 s a 32-47 ms).
  - `crates/kernel/src/runtime.rs` + `xboxkrnl.rs`: hilo dedicado `xenrust-gpu-cp` con
    `CP_RB_WPTR`/`CP_RB_RPTR` atómicos y `thread::yield_now()` en `KeDelayExecutionThread(0)`
    (llamadas a `0x005A` bajan 195x: 45.6 M -> 234 k en 30 s). En "Happy" (con `sync_swap`): 20-34
    swaps/s (antes 11-12); en menús sin sync: 13,910 swaps en 165 s (`draw` 27.9 s para 667,730
    dibujos). Nota: en menús rápidos el swap supera 60 Hz; conviene acotarlo al vblank nativo.
  - Causa raíz probada de pictogramas/letras/brillo/estrellas encimados: descartados `a0` y
    `LOAD_ALU_CONSTANT`. `D3DDevice::Clear` limpia EDRAM base 0 mediante `RB_MODECONTROL = 5`
    (`kDepthOnly`, 4x MSAA `D24S8`, `RB_DEPTH_INFO = 0`, `RB_STENCILREFMASK = 0x00FF00FF`, `z = 1`).
    Sin alias depth->color, `targets[(0, 1280)]` quedaba con `A = 0` siempre (`mask = 7` en los
    dibujos RGB), el resolve a `0AABF000` llevaba `A = 0` y `ps 978cda52` descartaba los 921,600
    píxeles en cada frame sin video Bink nuevo. Implementado alias `mode 5` D24S8->RGBA8 y validado
    con test unitario (`126/126` tests en verde) y arranque/menús en vivo; pendiente corrida en
    "Happy" con timestamps de pulsaciones reajustados para la nueva velocidad.
  - Perfilados fallbacks VMX128 en video Bink (`run_bink35.log`, top: `Vsldoi128` 26.1 M,
    `Vmrghw128` 10.3 M, `Lvlx128` 8.9 M, `Stvewx128` 6.2 M, `Lvrx128` 5.5 M, `Vcsxwfp128` 4.7 M,
    `Mtmsrd` 2.6 M no-op), inspeccionado `happy.wav.ckd` (XMA2 tag `0x166`, 48 kHz estéreo, 1
    stream, encVer 4, 1945 bloques) y verificado que ninguno de los 37 shaders volcados usa
    memexport (`prim 1` con `vs 87c022b9` y `mask = 0` es un flush dummy de D3D).
- 2026-12-08: verificados en vivo los pictogramas dentro de "Happy" tras ADR-019 (script de
  `ESTADO.md`, 200 s): un pictograma por posición, sin estelas, y letras con la línea siguiente en
  gris como en la consola. `VdSwap` espera al vblank de 60 Hz (ADR-020, `SwapPacer` con test):
  la misma corrida pasa de 16,483 a 10,412 swaps, con máximo de 62 por segundo y la canción igual.
- 2026-12-08: VMX128 nativo para Bink (ADR-021). 33 ops del perfil (`vsldoi`, merges, `lvlx`/`lvrx`,
  `stvewx`, conversiones, aritmética saturada, unpacks, packs sin signo, `vrlimi128`, `vmaddfp`,
  `mtmsrd` como no-op) pasan a IR nativo con dos tests diferenciales contra el intérprete. Objeto
  AOT con base x86-64-v2. En 200 s de "Happy": subidas de planos Bink de 444 a 2,157, nativo
  99.07% -> 99.52%, video sin corrupción. Siguen en fallback `stvlx128`/`stvrx128`, `vspltisb`,
  shifts y compares por byte y packs con signo.
- 2026-12-08: tercer lote VMX nativo (splats, compares con CR6, shifts por elemento, packs con
  signo, `vperm`, `lvsl`/`lvsr`, `vsel`, `stvlx`/`stvrx`, trampas sin efecto). Fallbacks de ~2,800
  a ~60 millones por corrida y 99.64% nativo. Video de "Happy" a ~10 cuadros/s (2,151 subidas de
  planos en 70 s de canción, contra 270 en los menús). Música XMA2: ver "Necesita al usuario".
- 2026-12-08: música de inicio trabada (reporte del usuario). La producción iba a tiempo real; la
  salida del host no guardaba reserva. ADR-022: colchón de 40 ms y conteo de cortes. 15 cortes por
  minuto antes, 1 en 200 s después.
- 2026-12-08: avisos "storage device has been removed" y "not enough space to save" resueltos
  (ADR-023). La causa era `XamContentAggregateCreateEnumerator` pedido con `XexGetProcedureAddress`,
  su `XEnumerate` por tarea y mensaje `0x2000E`, y `XamContentGetDeviceData` vacío. "Happy" corre
  completa hasta "Congratulations!" sin diálogos de guardado; queda un aviso breve "Save failed"
  porque `save:` aún no existe en el host. El script de botones ya no lleva `60:DOWN,62:A`.
- 2026-12-09: partidas guardadas en `saves/` junto al ejecutable (ADR-024). Ya no sale "Save
  failed": el juego escribe `slot_0/savedata` (9,995 bytes). En el segundo arranque carga la partida
  y va directo a la lista de canciones. El aviso "Connection Error" de Xbox Live solo sale al elegir
  "World Dance Floor" (modo en línea); en las pruebas lo activaba la mano del jugador falso.
- 2026-12-09: ocultos los botones en línea (ADR-025): "World Dance Floor" en la lista de canciones
  y el logo de Uplay en el título. El VFS cambia su escala a 0.001 al leer `Bundle_X360.ipk`. Con
  escala 0 la mano "tocaba" el botón oculto y A en una canción abría "Connection Error"; con 0.001
  A en "Happy" abre su ficha y "Step in!", y DOWN, DOWN, A en la lista no abre nada. Visto en las
  corridas: con partida guardada y el jugador falso, "Step in!" no avanza en 40 s (igual sin los
  parches). Siguiente: ver por qué el jugador falso ya no entra con la partida cargada.
- 2026-12-09: música XMA2 (ADR-026). El APU decodifica cada paquete con el `xma2` de FFmpeg,
  cargado de `avcodec-62.dll` junto al ejecutable (las DLL de OBS Studio). En 130 s se
  decodificaron 22 MB de PCM y la mezcla del juego nunca queda en silencio desde la pantalla
  Welcome (pico 0.10-0.31 por segundo); sin las DLL queda en 0.00. El jingle del logo de Ubisoft
  no es XMA: es el video `ubilogojd_pal.x360.webm` (VP8 + Vorbis, 5.3 s), que decodifica el
  propio juego. En la mezcla grabada tiene seis huecos de 0.25-0.5 s. Siguiente: ver por qué.
- 2026-12-09: el jingle del logo de Ubisoft suena entero (ADR-027). La mezcla grabada con
  `XENRUST_MIX_WAV`, alineada con el audio del `.webm`, mostraba que el reproductor saltaba de
  1.0 s a 2.0 s y de 2.5 s a 3.4 s. Nuevo muestreador `XENRUST_SAMPLE_CPU=13-18`: lee el puntero
  de instrucción de cada hilo cada 1 ms y da las funciones del juego y del runtime (con el PDB, que
  `link` ahora copia junto al ejecutable). Causa: funciones que solo alcanzan punteros iban por el
  intérprete con un mutex por instrucción. Ahora se siembran desde datos y desde `lis`+`addi`
  (+8716 funciones) y `is_committed` no toma el mutex. Hilos del video: de 25-29% a 67-80% en
  código del juego; el jingle se oye de 0.4 s a 4.1 s sin huecos. Corrida larga: Welcome, título,
  lista, ficha de "Happy", "Step in!" y la canción con música, sin fallos.
- 2026-12-09: el icono de espera ("Identifying", carga) muestra los 3 cuadros dentro del rombo.
  Los cuadros toman el color de `grad_color_0`, un DXT1 de 128x16 con `packed_mips`: su nivel base
  vive en la cola de mips, 16 texeles abajo (4 bloques), como en `GetPackedMipOffset` de Xenia.
  El decodificador leía la fila 0, toda en cero, y el dibujo aditivo de negro no se veía.
  `TextureFetch` lee `packed_mips` (palabra 5, bit 11) y `to_rgba8` suma el desplazamiento.
  `XENOS_TRACE_DRAWS` ahora también lista las texturas con su modo de borde.
- 2026-12-09: la mano de la cámara mueve el cursor. `GRAVITY` (normal a la gravedad de cada
  frame) apuntaba hacia abajo. El juego nivela el esqueleto con ella, lo veía cabeza abajo y
  dejaba el cursor quieto en la esquina inferior derecha. Ahora apunta hacia arriba como el suelo,
  y el cursor sigue a la mano (`XENRUST_FAKE_PLAYER=hand`: la mano derecha da círculos delante
  del pecho). Con el esqueleto derecho, el juego pausa la canción si el bailarín falla todos los
  pasos y la reanuda solo: el jugador falso quieto pausaba a los 4 s. Ahora se balancea 1 cm y
  pausa a los ~24 s. Un bailarín real puntúa pasos; queda para probar con la cámara.
- 2026-12-09: con la webcam real la mano no tomaba el cursor. Medido: la cámara entregaba 10 fps
  con brillo 8/255 (lente tapada o cuarto oscuro) y el detector no veía a nadie; el detector sí
  encuentra al bailarín en cuadros del propio juego. Con la mano falsa: por encima del hombro el
  juego muestra la mano roja arriba y no deja controlar, a cualquier distancia al frente; la mano
  blanca aparece entre 10 y 40 cm por debajo del hombro. `--webcam` ahora imprime cada 2 s fps,
  brillo (avisa si está oscuro), distancia, suelo y dónde está cada mano respecto a su hombro, y
  el hilo de la cámara ya no muere callado en el primer error.
- 2026-12-09: reporte del usuario: la mano se seguía mal, no salía el "maniquí" y el video de la
  canción iba trabado. Mano: MediaPipe da poca confianza a las puntas de los dedos aunque la mano
  se vea, y el 15-25% de las muestras salía como mano "adivinada"; ahora el estado de la mano es
  el de la muñeca. Maniquí: imágenes de profundidad con índice de jugador dibujadas desde el
  esqueleto (ADR-028); con el jugador falso la silueta sale en el recuadro Kinect y en
  "Step in!". Video: en partida el juego sube muchos menos de 25 cuadros de video por segundo;
  la causa (decodificador o reloj) sigue abierta y se mide en la PC del usuario (ver
  "Necesita al usuario").
- 2026-12-09: video de la canción (ADR-029). Las texturas que cambian se reescriben en su lugar:
  la partida larga pasa de 5 "Out of Memory" de wgpu a 0. Los planos k_8 se decodifican con tabla
  (13.8 a 4.1 ms por plano Y de 1280x720). Muestreo de CPU en la carga de la canción: 3 hilos del
  juego al ~80% en el decodificador de video VMX (`0x82AB2A28`, `0x82AB2ED8`, `0x82AB31E0`,
  `0x82AB34D8`). Sigue abierto: el código nativo de esas funciones no llega a 25 cuadros/s.
  Siguiente paso: perfilar lo que Cranelift genera para ellas. `--window` ignora `--timeout-secs`.
- 2026-12-10: video de la canción fluido a 25 fps nativos (ADR-030). El desensamblado mostró que
  JD2015 usa Pleo WebM/VP8 (`0x82CA92C0`, `0x82CFE618`) y descarta cuadros (`copyToConsumer=false`,
  `SeekAhead(5)`) en cuanto se atrasa >1 cuadro. Sobre el pase SIMD flotante/palabra de Claude, se
  completó el VMX128 SIMD de 128 bits (`lvx`/`stvx`/`lvlx`/`lvrx`/`stvlx`, `vupk*`, `vpk*`,
  `vaddsws`/`vsubsws`, `vsel`, `vrlimi128`, `vmsum*fp128`), caché write-back de registros por
  bloque con anclaje contra clonación `egraph` de Cranelift (`sub_82AB6DE8` bajó de 197 KB a 19 KB,
  **10× menos**), GPR SSA por función filtrado por densidad de llamadas, bloques MMIO fríos, tabla
  directa O(1) en `lookup_compiled` (**9.0% -> 1.2%**), `Sleep(0)` con spin-yield (**30.9 M ->
  8.5 M** llamadas `0x005A`) y decodificador `k_8` por bloques de 8 píxeles (**12.39 s -> 7.62 s**
  de `texture decode`). En "Happy" (`run_opt3.log`, 175 s): **20 s seguidos** (126-145 s) y **25 s
  seguidos** (151-175 s) clavados en **25 fps** (**66-81 planos `k_8`/s**, **51-61 swaps/s**), sin
  caídas ni OOMs; **177/177 tests** en verde. Siguiente paso: texturas 3D/cube y resolves de
  profundidad en `crates/gpu`.
- 2026-12-10: texturas 3D/cube y resolves de profundidad completos en `crates/gpu` (ADR-031).
  Implementados `tiled_3d` (`32x16x4`), caras de cubemap alineadas a 4 KiB, `cube_dir` en WGSL,
  subida y reutilización en sitio de `D3`/`Cube`, formatos `k_24_8`/`k_24_8_FLOAT` (`f24` 20e4 con
  `d24_to_rgba32f`), y resolves `src=4` mediante extracción `Rg32Uint` de `DepthOnly`+`StencilOnly`
  antes del `RB_DEPTH_CLEAR`. Serializada la creación headless de `wgpu` para tests paralelos.
  **186/186 tests** (+9 nuevos en `xenrust-gpu`), `fmt` y `clippy -D warnings` limpios. Siguiente
  paso: recompilar `generated/jd2015.obj`, enlazar `generated/jd2015_native.exe` y correr prueba
  final en vivo de "Happy" (175 s).
- 2026-12-10: verificación final y ajuste fino de temporizador/SSA (ADR-030 actualizado). La
  corrida intermedia mostró dos causas ocultas de variabilidad: sin `timeBeginPeriod(1)` Windows
  podía volver al cuanto de 15.6 ms (inflando `Sleep(1 ms)` de VP8 y `VdSwap`), y el filtro
  estricto `call_sites * 40` excluía los bucles calientes `0x82C3E400`, `0x82C489E8` y `0x82CFFC10`.
  Se añadió `HighResTimerGuard` (`timeBeginPeriod(1)`/`timeEndPeriod(1)`), el filtro consciente de
  bucles `(has_loop && insns >= call_sites * 10) || insns >= call_sites * 40` y el bucle 2D `k_8`
  izado. Recompilado (`jd2015.obj` **135.12 MiB**, `jd2015_native.exe` **162.19 MiB**) y verificado
  en vivo (`run_final3.log`, 175 s): **45 s seguidos** (127-171 s) clavados en **25.0 fps**
  (**72-78 planos `k_8`/s**, **0 caídas**) y **55-61 swaps/s** (**10,228 swaps**, **3,955 planos
  `k_8`**, `texture decode` **6.88 s**, `draw` **39.07 s**, `gpu wait` **24.4 ms**, `0x005A`
  **7.32 M**, **0 OOMs**, **0 placeholders**, **2 cortes de audio**). **186/186 tests** en verde.
  Queda únicamente la prueba física del usuario con su webcam (`--window --webcam`).
