# Decisiones de XenRust

Cada decisión es un ADR numerado. Nunca se renumera; una decisión que cambia recibe un ADR nuevo que
reemplaza al anterior.

## ADR-001: Recompilación estática, no emulación
Status: accepted (2026-12-07)
Context: El usuario quiere algo como bloodborne_pc, que corre Bloodborne "nativo" en PC. Eso funciona
porque la PS4 usa x86-64 como la PC: el código del juego corre directo y solo se reemplazan las
llamadas al sistema y la GPU. La Xbox 360 usa PowerPC (Xenon, big-endian), que una PC no puede
ejecutar. El camino probado para la 360 es la recompilación estática (XenonRecomp, usado por
Unleashed Recompiled).
Decision: XenRust traduce el código del ejecutable del juego (XEX) a código x86-64 antes de jugar y
reemplaza kernel, XAM, GPU, audio y Kinect con implementaciones nativas en Rust.
Consequences: No hay JIT ni intérprete de PowerPC en tiempo de juego. Cada juego se recompila por
separado a partir del volcado de su dueño. Ningún juego corre hasta que existan al menos la CPU
recompilada, el kernel y la GPU.

## ADR-002: Desde cero en Rust, con Xenia como referencia
Status: accepted (2026-12-07)
Context: Xenia (~820 mil líneas de C++) ya resuelve cómo se comporta la consola, y la copia
`xenia-kinect2` (C:\Users\danie\xk2) agrega el Kinect. rust-anything 5.2 no lee C++, así que no
puede portar Xenia función por función.
Decision: XenRust se escribe desde cero en Rust. Xenia es la referencia de comportamiento: cómo
responde cada llamada del kernel y de XAM, el formato XEX, la GPU Xenos. El código traducido de
Xenia conserva su aviso BSD 3-Clause en `NOTICE`.
Consequences: No se arrastran las limitaciones de diseño de Xenia (JIT, sincronización de la GPU).
Cada parte se prueba contra lo que hace Xenia con el mismo juego.

## ADR-003: La cámara primero
Status: accepted (2026-12-07)
Context: La idea base del proyecto es que el Kinect funcione bien con una webcam. En Xenia el juego
recibe una imagen de profundidad sintética, y su propio rastreador de esqueletos corre en la GPU
emulada: pocos esqueletos por segundo (13-16 en canciones de Just Dance), retraso, y esperas a la GPU.
Decision: El primer módulo de XenRust es el Kinect nativo: webcam a esqueleto Kinect (20
articulaciones, `NUI_SKELETON_FRAME`) a 30 por segundo, sin pasar por una imagen de profundidad ni por
el rastreador de la consola.
Consequences: Hay que encontrar en cada ejecutable las funciones de NUI/ST que el juego enlaza dentro
de sí, para reemplazarlas. Los detalles de alcance están abiertos en MAP.md.

## ADR-004: Windows primero, tecnologías actuales
Status: accepted (2026-12-07)
Context: El usuario juega en Windows (Intel UHD + GeForce GTX 1650). Quizás otros sistemas más adelante.
Decision: Solo Windows x64 por ahora. Se eligen las tecnologías actuales para cada parte, sin
arrastrar compatibilidad vieja. La API gráfica se decide en MAP.md.
Consequences: Nada específico de Linux o macOS hasta que se decida lo contrario. Lo que no cueste
nada mantener portable (Rust puro) se mantiene portable.

## ADR-005: Ubicación y repositorio
Status: accepted (2026-12-07)
Context: El usuario pidió la carpeta `C:\Users\danie\OneDrive\Documentos\Test Zone\XenRust` y un
repositorio privado propio en GitHub.
Decision: El código vive en esa carpeta, con su repositorio privado `Chagui68/XenRust` en la rama
`main`. No entran archivos de juegos (ISO, XEX, recursos) ni código recompilado a partir de un juego.
Consequences: Para probar hace falta el volcado propio del usuario. El código generado se guarda
fuera del repositorio (`/generated/` está ignorado).

## ADR-006: Primer juego, Just Dance 2015
Status: accepted (2026-12-07)
Context: Just Dance 2015 es donde más se nota el problema de la cámara, y su ejecutable ya está
analizado (`ARCHITECTURE_AND_PORT_ANALYSIS.md` en Native-port\Just Dance 2015).
Decision: XenRust apunta primero a Just Dance 2015. Kinect Sports viene después.
Consequences: Las partes 2 a 9 se prueban primero con el ejecutable de Just Dance 2015.

## ADR-007: El Kinect se reemplaza en las funciones de esqueleto del juego
Status: accepted (2026-12-07)
Context: El juego trae dentro de sí las librerías de Kinect del XDK (NUI, ST). Su rastreador
convierte una imagen de profundidad en esqueletos. Una webcam no da profundidad real, y fabricarla
para que el rastreador la vuelva a convertir agrega retraso y pierde esqueletos.
Decision: XenRust reemplaza las funciones del juego que entregan el esqueleto
(`NUI_SKELETON_FRAME`) por las del Kinect nativo. Imagen de profundidad y rastreador quedan afuera.
Consequences: Hay que ubicar esas funciones en el ejecutable (parte 3). Lo que el juego pida de
la imagen de profundidad o de color se responde aparte.

## ADR-008: El Kinect nativo es solo para XenRust
Status: accepted (2026-12-07)
Context: Se ofreció conectarlo primero al Xenia actual para arreglar la cámara antes. El usuario
eligió no hacerlo.
Decision: El Kinect nativo se escribe solo para XenRust. No se conecta a Xenia ni al puente actual.
Consequences: Just Dance 2015 sigue con el Xenia parcheado y el puente hasta que XenRust lo corra.
El Kinect nativo se prueba sin el juego: esqueletos dibujados sobre la imagen, cuadros por segundo
y retraso medidos.

## ADR-009: La webcam de la laptop primero
Status: accepted (2026-12-07)
Context: El usuario juega por ahora con la webcam integrada de su laptop.
Decision: El Kinect nativo usa la webcam de la laptop (la primera cámara del sistema). Elegir
cualquier otra cámara se agrega después.
Consequences: La apertura de la cámara queda en un solo lugar, para que elegir otra sea un cambio
chico.

## ADR-010: El recompilador genera código con Cranelift, a un archivo objeto
Status: accepted (2026-12-07)
Context: Q7. Just Dance 2015 tiene 12 MiB de código PowerPC. Generar código Rust para rustc tardaría
horas en compilar. Generar C (como XenonRecomp) obliga a tener clang instalado. Cranelift es Rust
puro, compila rápido y escribe archivos objeto (`cranelift-object`).
Decision: Cada función PowerPC se traduce a IR de Cranelift y se compila antes de jugar a un archivo
objeto en `/generated/` (fuera de git), que se enlaza con el runtime de XenRust. No hay JIT (ADR-001):
una función que aparece en tiempo de juego sin traducir detiene el juego con su dirección, y se
agrega a la lista de funciones del juego.
Consequences: Sin toolchain de C. El código generado no se puede leer como texto; se prueba
comparando cada instrucción traducida contra un intérprete de referencia en los tests.

## ADR-011: Gráficos con wgpu
Status: accepted (2026-12-07)
Context: Q8. La GPU Xenos se reemplaza por la de la PC. wgpu es Rust puro, actual, y corre sobre
D3D12 y Vulkan, lo que deja abierto Linux más adelante (ADR-004).
Decision: La GPU nativa usa wgpu. Los shaders de Xenos se traducen a WGSL, que wgpu valida con naga.
Consequences: Si a wgpu le falta algo que Xenos necesita (formatos, memexport), se resuelve en
shaders de cómputo o se cambia esta decisión con un ADR nuevo.

## ADR-012: Loop autónomo hasta terminar el port
Status: accepted (2026-12-07)
Context: El usuario pidió un loop que no pare hasta terminar el port completo y aceptó de antemano
todo el plan ("te acepto el plan completo sin importar que").
Decision: Cada iteración sigue `docs/LOOP.md`: toma el próximo paso abierto, lo diseña (ADR si hay
una elección), lo implementa con tests primero, hace commit y push a `main`. Las decisiones se
toman sin preguntar y quedan en este archivo. Lo que necesita al usuario (jugar, probar la cámara)
va a la lista "Necesita al usuario" y el loop sigue con otro paso.
Consequences: El usuario revisa las decisiones después, en este archivo. Un diseño de cada paso
cabe en `LOOP.md` en lugar de un documento aparte.

## ADR-013: IR nativo de Cranelift + fallback C-ABI exacto para instrucciones vectoriales raras
Status: accepted (2026-12-07)
Context: Just Dance 2015 contiene 3,051,735 instrucciones PowerPC (incluyendo 29,969 VMX128) en
47,586 funciones. Emitir IR nativo para cada variante exótica de AltiVec/VMX128 (`vpkd3d128`,
`vsum*`, `mtfsf`) antes de poder recompilar el juego completo retrasaría el arranque sin ganancia real.
Decision: Todas las instrucciones de enteros, ramas, comparaciones, cargas/guardados big-endian con
apertura MMIO, FPU y las VMX128 frecuentes se emiten como IR nativo de Cranelift (99.75% de las
instrucciones reales de Just Dance 2015). El 0.25% restante llama a `xenrust_exec_fallback` en
`crates/cpu`, que comparte la misma implementación probada que el intérprete de referencia.
Consequences: 100% de las funciones del juego se recompilan a un archivo objeto COFF x86-64 válido
sin `unimplemented!()`, y el 99.75% corre como código nativo directo. Cada función queda registrada
en `XENRUST_FUNC_TABLE` dentro del propio `.obj` para despachos indirectos (`bctrl`/`bctr`) O(log N).

## ADR-014: Renderer Xenos sobre wgpu, dibujando en el hilo del command processor
Status: accepted (2026-12-07)
Context: Con el dispatcher NT y las interrupciones de GPU, Just Dance 2015 llega a 721 `VdSwap` en
30 s, pero la pantalla sigue vacía: el traductor de shaders era una plantilla fija, los `DRAW_INDX`
se descartaban y nada copiaba la EDRAM al frontbuffer. Los pasos 6.2 a 6.4 estaban marcados `done`
sin dibujar nada.
Decision: Un `XenosRenderer` en `crates/gpu` dibuja cada `DRAW_INDX` en el momento, leyendo el
archivo de registros del command processor (sin copiarlo por draw). Los shaders de microcódigo se
traducen a WGSL con el flujo de control como `loop { switch pc }`, como hace Xenia con SPIR-V. Los
vértices se copian por draw del rango que usa el fetch constant a un storage buffer y el shader los
decodifica (big-endian y formato) a mano. Las texturas se des-tilean y convierten en la CPU y se
cachean por dirección. Los render targets viven en texturas de wgpu indexadas por base de EDRAM; un
resolve copia a una textura cacheada por dirección invitada, y el swap presenta la textura que está
en la dirección del frontbuffer. Se lee de vuelta a memoria invitada solo si el juego la necesita.
El mismo `Device` de wgpu sirve a la ventana y al renderer; sin ventana se usa uno headless y
`--dump-frames` guarda PNG para verificar.
Consequences: Cero copias GPU->CPU por frame en el caso normal. El costo es un traductor de ucode
completo (ALU vectorial y escalar, predicados, fetch de vértices y texturas, exports), que se
prueba instrucción por instrucción contra `ucode.h` de Xenia y con validación de naga.
Amendment (2026-12-07): en v1 cada resolve lee el render target de vuelta (espera a la GPU) y lo
escribe tiled en memoria invitada; el frontbuffer y las texturas leen siempre de memoria invitada.
Es más simple y correcto con cualquier uso que haga el juego de esa memoria; el costo es una espera
por resolve. Las texturas se cachean por fetch constant y hash de sus bytes, revalidado tras cada
resolve. Mantener las copias en la GPU queda para cuando la velocidad lo pida.

## ADR-015: La RAM física se ve igual en 0xA0000000 y 0xC0000000
Status: accepted (2026-12-08)
Context: En la consola, las direcciones 0xA0000000, 0xC0000000 y 0xE0000000 son vistas de la misma
RAM física. D3D reserva las texturas por 0xA0000000, pero `LockRect` devuelve punteros 0xC0000000.
XenRust comprometía cada rango por separado: el juego leía su textura de profundidad del Kinect en
0xC2D88000 y fallaba (página sin comprometer, o bytes distintos de los que escribió por 0xA).
Decision: `GuestMemory` reserva los 4 GiB como placeholder de Windows (`VirtualAlloc2`) y mapea una
sección de 512 MiB (`SEC_RESERVE`) en 0xA0000000 y en 0xC0000000 (`MapViewOfFile3`). El resto queda
como reserva normal que se compromete a pedido. Comprometer una página por una vista la compromete
para todas.
Consequences: Escribir por una vista se lee por la otra, sin copias. Requiere Windows 10 1803 o más
nuevo. 0xE0000000 sigue sin alias: en la consola está desplazada 0x1000 bytes, y una vista de Windows
(granularidad 64 KiB) no puede expresar ese desplazamiento.

## ADR-016: Funciones NUI del juego reemplazadas por el Kinect nativo
Status: accepted (2026-12-08)
Context: Sin un Kinect, el `NuiInitialize` real del juego falla, y el adaptador `KinectAdapter_x360`
(0x82CD5DC8) nunca arranca. El juego no pide esqueletos, y el lobby se queda en "Step in!". El
adaptador hace `NuiInitialize`, `NuiSetFrameEndEvent`, `NuiSkeletonTrackingEnable` y tres
`NuiImageStreamOpen`. Después, en cada frame, espera el evento (1 ms) y llama a
`NuiSkeletonGetNextFrame` y a `NuiImageStreamGetNextFrame` (0x82CD5B90).
Decision: El recompilador reemplaza esas seis funciones (direcciones fijas de este `default.xex`) por
hooks de `crates/kernel`. `NuiInitialize`, `TrackingEnable` y `ImageStreamOpen` responden S_OK.
`SetFrameEndEvent` guarda el evento del juego, y `update_skeleton` lo señala con cada esqueleto nuevo.
`GetNextFrame` copia el último esqueleto, con número de frame y marca de tiempo propios. Los streams
de imagen responden `E_NUI_FRAME_NO_DATA`, y el juego los salta. `XENRUST_FAKE_PLAYER` alimenta un
jugador quieto a 2.5 m (30 Hz) para correr el juego sin nadie frente a la cámara.
Consequences: Aplica ADR-007 con funciones concretas. Sin imagen de profundidad ni color, el juego no
puede refinar las manos con la profundidad ni mostrar el video del jugador: queda para cuando lo pida.
Otras funciones NUI del juego siguen siendo las reales, con la librería sin inicializar.

## ADR-017: Registros XMA del APU y contextos que avanzan
Status: accepted (2026-12-08)
Context: La música de JD2015 es XMA2 (contenedor RAKI "X360xma2", 48 kHz estéreo), decodificada por
los contextos de hardware XMA. La librería XMA del juego lee `ContextArrayAddress` (0x7FEA1800) y
escribe kick, lock y clear (0x7FEA1940, 0x7FEA1A40, 0x7FEA1A80) con `stwbrx`, un bit por contexto,
con índice `(física(contexto) - ContextArrayAddress) >> 6`. XenRust mandaba todo el MMIO al GPU (con
`addr & 0xFFFF`): el juego leía 0 como base, calculaba índices basura, y escribía bits en registros
del GPU. Ningún contexto avanzaba. El reloj de la canción sigue a la música: en la partida, la letra
y el video del bailarín se quedaban en el primer instante (el video decodifica unos frames y espera).
Decision: `crates/audio` tiene el APU: 0x7FEA0000..0x7FEAFFFF va a su archivo de registros (valores
con los bytes invertidos, como `lwbrx`/`stwbrx`). `ContextArrayAddress` devuelve la dirección física
del bloque de contextos de `XMACreateContext`, y `CurrentContextIndex` rota. Un kick procesa el
contexto en el acto: `XMA_CONTEXT_DATA` con el layout de bits del hardware, paquetes de 2048 bytes,
512 muestras por frame y canal, bloques de salida de 256 bytes, cambio entre los dos buffers de
entrada y bucles. Etapa A (esta): cada frame que empieza en un paquete (`packet[0] >> 2`) produce su
salida en silencio. Etapa B: decodificar XMA2 a PCM en Rust, sin FFmpeg ni código de Xenia, con la
misma contabilidad de frames.
Consequences: La música avanza al ritmo real aunque, en la etapa A, sin sonido. Con eso deberían
avanzar la letra y el video del bailarín. La etapa B es necesaria para jugar de verdad.

## ADR-018: Los resolves se quedan en la GPU
Status: accepted (2026-12-08)
Context: En la canción el juego corre a ~5 swaps/s. El hilo del GPU está saturado: en 400 s de
corrida pasó 228 s en resolves (68 s esperando a la GPU y 123 s escribiendo texels con tiling en la
memoria invitada) y 101 s en draws. Cada frame hace ~7 resolves (el frame y la cadena de bloom), y
cada uno espera a la GPU, copia el render target a la CPU y lo vuelve a subir como textura. Xenia,
por defecto (`readback_resolve = false`), tampoco deja los resolves visibles para la CPU, y JD2015
funciona así.
Decision: Un resolve 1x de formato k_8_8_8_8, sin exp_bias y con origen (0, 0) se copia en la GPU a
una textura propia, indexada por su dirección física de destino, y no se escribe en la memoria
invitada. Un fetch de textura k_8_8_8_8 2D con esa base, el mismo ancho, alto y pitch usa esa textura
directamente: un blit aplica la misma permutación de canales que daría el camino por memoria
(`order_8888` del resolve, endian y swizzle del fetch). Cualquier otro fetch que toque el rango de un
resolve pendiente lo escribe antes en la memoria (camino viejo), y después decodifica como siempre.
El swap lee de vuelta solo el frame que muestra. Los demás resolves (MSAA, otros formatos, otros
orígenes) siguen el camino viejo. `XENRUST_READBACK_RESOLVE=1` vuelve a escribir cada resolve en la
memoria invitada.
Consequences: El código del juego que lea un resolve con la CPU ve datos viejos, como en Xenia. Si un
juego lo necesita, la variable de entorno lo arregla a costa de velocidad.

## ADR-019: Ruta rápida del renderer Xenos, CP asíncrono y alias EDRAM depth-a-color
Status: accepted (2026-12-08)
Context: Tras ADR-018, "Happy" corría a ~11-12 swaps/s y mostraba pictogramas, letras, brillo del
recuadro y barra de estrellas encimados en estelas entre frames de video Bink. El perfil mostró
cuatro cuellos de botella y una causa raíz común para los artefactos visuales:
1. Cada `DRAW_INDX` subía el vertex buffer entero (24.8 GB en 8 min) y creaba buffers/bind groups y
   render passes por dibujo.
2. El command processor (CP) drenaba el ring buffer de forma síncrona dentro del hilo del juego al
   escribir `CP_RB_WPTR`, y `KeDelayExecutionThread(0)` giraba en ocupado sin ceder el hilo
   (45.6 M llamadas en 30 s).
3. `PipelineKey` distinguía estados sin efecto (p. ej. `depth_control` con Z desactivado o
   `front_face` sin culling), causando decenas de segundos de compilación de pipelines.
4. En Xbox 360, `D3DDevice::Clear` limpia buffers de color EDRAM de 32 bits mediante una pasada
   `RB_MODECONTROL = 5` (`kDepthOnly`) 4x MSAA (`D24S8`) sobre la misma base EDRAM (`depth_base = 0`
   alias con `color_base = 0`: `R = stencilref`, `G/B/A = d24`). Al ignorar ese alias, el canal alfa
   de EDRAM base 0 quedaba en 0 permanentemente porque los dibujos posteriores usan `RB_COLOR_MASK = 7`
   (solo RGB). Al resolver el video Bink a `0AABF000` con `A = 0`, el shader de fondo (`ps 978cda52`)
   descartaba los 921,600 píxeles en cada frame intermedio sin video Bink nuevo, dejando sin borrar
   los pictogramas y efectos de los frames previos.
Decision:
1. El traductor de shaders (`crates/gpu/src/translate.rs`) calcula rangos de acceso de cada `vfetch`
   (`VertexFetchSlice`) para subir únicamente el rango de vértices usados por `vlist`; el renderer
   (`crates/gpu/src/xenos.rs`) reutiliza cuatro arenas (`consts`, `draw`, `vdata`, `vlist`), agrupa
   dibujos al mismo render target en un solo `RenderPass`, cachea `BindGroup`, normaliza
   `PipelineKey`, evita re-hashear texturas dentro del mismo swap (`cpu_epoch`) y usa doble buffer
   asíncrono para la lectura de vuelta del swap (manteniendo el reloj nativo de vblank a 60 Hz sin
   destrabar la velocidad del juego).
2. Un hilo dedicado del command processor (`xenrust-gpu-cp` en `crates/kernel/src/runtime.rs`)
   drena el ring buffer de forma asíncrona con punteros atómicos `CP_RB_WPTR`/`CP_RB_RPTR` y
   writeback tras cada `XE_SWAP`; `KeDelayExecutionThread(0)` cede con `thread::yield_now()`.
3. En `RB_MODECONTROL = 5` (`kDepthOnly`) con formato `kD24S8` y escritura de profundidad/stencil
   incondicional (`zfunc = Always` o `stencilzpass = Replace`), `xenos.rs` ejecuta el mismo vertex
   shader contra el target `Rgba8Unorm` alias en `(depth_base, width)` con un fragment shader
   incorporado que empaqueta `stencilref` en `R` y `round(z * 0xFFFFFF)` en `G/B/A` (respetando la
   máscara de canales y compartiendo targets por formato host).
Consequences: Los artefactos de estelas en pictogramas, letras, brillo y estrellas desaparecen de
raíz sin hacks específicos del juego. El juego mantiene su cadencia nativa (vblank 60 Hz) con
amplio margen de CPU/GPU (~50-60 swaps/s en menús, >30 swaps/s en canción, espera a la GPU en
decenas de ms y compilación de shaders <1 s). La decodificación de video Bink2 sigue acotada por
las instrucciones VMX128 aún en el intérprete (siguiente paso).

## ADR-020: `VdSwap` espera al vblank de 60 Hz
Status: accepted (2026-12-08)
Context: Con el CP asíncrono (ADR-019) los menús llegaron a ~82 swaps/s (16,483 swaps en 200 s).
En la consola el cambio de frontbuffer espera al vblank y D3D no deja que el juego se adelante, así
que nunca pasa de 60 swaps/s. El usuario pidió mantener el ritmo nativo. Opciones: frenar el hilo
del CP en `XE_SWAP` (los fences del ring se escriben antes y el juego no se entera), o frenar la
llamada `VdSwap` del hilo de render del juego, como `D3DPRESENT_INTERVAL_ONE`.
Decision: `VdSwap` duerme hasta su turno: un swap no llega antes de 16.67 ms después del turno del
anterior (`SwapPacer` en `crates/kernel/src/runtime.rs`). Un swap tarde sale ya y no acumula el
tiempo perdido, así que no hay ráfagas después de una carga.
Consequences: Menús a 56-62 swaps/s (antes 82). La canción, que va por debajo de 60, no cambia.
Los scripts de `XENRUST_PRESS` miden tiempo real y siguen sirviendo.

## ADR-021: VMX128 caliente en Cranelift nativo con base x86-64-v2
Status: accepted (2026-12-08)
Context: El video Bink de las canciones iba a ~2.5 cuadros/s. El perfil de fallbacks
(`XENRUST_PROFILE_FALLBACKS=1`, 200 s de "Happy") contó ~2,800 millones de llamadas al intérprete,
casi todas VMX del decodificador Bink: `vsldoi128`, `vmrghw128`, `lvlx128`/`lvrx128`, `stvewx128`,
conversiones, aritmética saturada de bytes y halfwords, merges y unpacks. Las ops por byte con
escalares de 32 bits son largas; con SIMD de Cranelift son una o dos instrucciones, pero
`shuffle` y `swiden_low` piden SSSE3/SSE4.1 y el objeto AOT usaba la base x86-64 (SSE2).
Decision: Traducir esas ops a IR nativo, verificado bit a bit contra el intérprete en tests
diferenciales. Ops por palabra con escalares de 32 bits; cargas desalineadas `lvlx`/`lvrx` con un
`i128` del bloque alineado (`lvrx` alineado no lee memoria); ops por byte y halfword con vectores
`I8X16`/`I16X8` sobre el registro tal como está en `CpuContext` (palabras en orden de host: el byte
big-endian `k` es el byte SIMD `k ^ 3`). El objeto AOT se compila para `nehalem` (x86-64-v2: SSE4.2
y POPCNT), el mínimo que ya exige Windows 11.
Las ops con desplazamiento por elemento usan `extractlane`/`insertlane`; `stvlx`/`stvrx` escriben
solo sus bytes en trozos alineados de 1, 2, 4 y 8 (otro hilo puede escribir el resto del bloque);
`vperm` usa `swizzle`; las trampas (`twi`, `tw`) siguen sin efecto, como en el fallback.
Consequences: Mismo script de 200 s: fallbacks de ~2,800 millones a ~60 millones, cobertura
nativa de 99.07% a 99.64%, subidas de planos Bink de 444 a 2,421. En la canción, el video pasa de
~1.4 a ~10 cuadros/s. El ejecutable no arranca en CPUs x86-64 anteriores a 2008. Para llegar a 30
cuadros/s hace falta perfilar el código nativo: los fallbacks ya no dominan.

## ADR-022: Colchón de 40 ms en la salida de audio del host
Status: accepted (2026-12-08)
Context: El juego entrega un cuadro XAudio de 256 muestras cada 5.3 ms, a tiempo real (187.5 por
segundo). WASAPI pide ~10 ms por llamada. La salida del host leía la cola sin reserva: la cola
vivía cerca de 0 y cada llamada que la encontraba vacía metía silencio. La música de inicio sonaba
trabada.
Decision: La salida del host espera 40 ms de audio en la cola antes de sonar, y otra vez después de
cada vaciado. Si el dispositivo no usa 48 kHz, remuestrea en forma lineal. El resumen del runner
cuenta los cortes ("Host audio gaps").
Consequences: Mismo arranque de 60 s: 15 cortes sin colchón; con colchón, 1 corte en 200 s. El
audio sale 40 ms más tarde. El reloj del hilo de audio sigue siendo el de pared (ADR del hilo de
audio): una deriva grande todavía puede vaciar la cola.

## ADR-023: Partidas guardadas: enumerador agregado, tareas XAM y datos del disco
Status: accepted (2026-12-08)
Context: Al pasar la bienvenida, JD2015 mostraba "The storage device has been removed" y luego "There
is not enough space to save". El aviso no venía de `XamContentGetDeviceState`. Venía de la búsqueda
de partidas: el juego pide `XamContentAggregateCreateEnumerator` (xam `0x279`) con
`XexGetProcedureAddress`, que fallaba. Su `XEnumerate` estático no usa `XamEnumerate`: toma la
estructura privada del enumerador, programa una tarea con `XamTaskSchedule` que manda el mensaje
`0x2000E` a la app `0xFE`, y lee el resultado con `XamGetOverlappedResult`. Ninguna de esas piezas
hacía su trabajo. Después, `XamContentGetDeviceData` dejaba el espacio libre en 0.
Decision: `XexGetProcedureAddress` entrega, para los ordinales xam que XenRust implementa, una
dirección con un `blr` que `handle_indirect` manda a `handle_import`. El enumerador agregado lleva
un `X_KENUMERATOR` en memoria del juego (mensaje `0x2000E`); `XamGetPrivateEnumStructureFromHandle`
y `ObReferenceObjectByHandle` lo devuelven. `XamTaskSchedule` corre la tarea hasta el final en el
hilo que la pide. El mensaje `0x2000E` responde "no hay partidas" (`0x80070012`).
`XMsgCompleteIORequest` y `XamGetOverlappedResult` escriben y leen el overlapped.
`XamContentGetDeviceData` describe el disco 1: 20 GB, 10 GB libres, "Hard Drive". Como en Xenia, la
primera lista de notificaciones del sistema recibe `XN_SYS_UI`, `SIGNINCHANGED` y
`STORAGEDEVICESCHANGED`, y el selector de dispositivo manda `XN_SYS_UI` encendido y apagado.
Consequences: Los dos diálogos ya no salen (cada uno pedía dos botones) y la canción entera corre
hasta "Congratulations!". El juego crea su partida (`XamContentCreateEx`) y abre `save:\...` con
`CreateFile`, que falla porque el VFS solo lee: sale un aviso breve "Save failed" que no pide botón.
Falta montar `save:` en una carpeta del host con escritura. Una tarea XAM que no termina dejaría
colgado al hilo que la pidió.

## ADR-024: Partidas guardadas en una carpeta del host
Status: accepted (2026-12-09)
Context: Con ADR-023 el juego ya creaba su partida (`XamContentCreateEx` con "save"), pero abría
`save:\savedata` y el VFS solo leía el disco del juego: salía "Save failed" y nada se guardaba.
Decision: Las partidas van a `saves/` junto al ejecutable, como
`saves/<title id>/<tipo>/<nombre>/`, con `<nombre>.header` al lado (los 0x134 bytes de
`XCONTENT_DATA`, para listarlas con su nombre). `XamContentCreateEx` sigue las reglas de Xenia
(crear nueva, crear siempre, abrir existente, abrir siempre, truncar) y monta su raíz (`save:`) en
esa carpeta; `XamContentClose` la desmonta y deja los archivos. `NtCreateFile`/`NtOpenFile`,
`NtReadFile`, `NtWriteFile`, `NtSetInformationFile` (fin de archivo) y `NtQueryInformationFile`
trabajan sobre los archivos del host. El enumerador agregado (`0x2000E`) lista las partidas de la
carpeta y `XamContentGetCreator` dice que el perfil local las creó. Una ruta con `..` no sale de su
carpeta. Se descartó guardar paquetes STFS como la consola: más trabajo y nadie los necesita.
Consequences: "Save failed" ya no sale. En el segundo arranque el juego carga la partida y salta la
creación de la Dancer Card. "Crear siempre" borra la carpeta de la partida antes de rehacerla, como
en la consola: si el juego se cierra en ese momento, la partida se pierde. `NtQueryDirectoryFile`
todavía no lista carpetas del host.


## ADR-025: Botones en línea ocultos con parches de datos al leer el disco
Status: accepted (2026-12-09)
Context: XenRust no tiene Xbox Live. El botón "World Dance Floor" de la lista de canciones abre
el aviso "Connection Error" y el logo de Uplay de la pantalla de título no lleva a nada. El
usuario pidió ocultarlos.
Decision: `vfs::JD2015_DATA_PATCHES` cambia bytes de `Bundle_X360.ipk` cuando el juego los lee
del ISO (las entradas de ese IPK no están comprimidas). Cada parche tiene archivo, offset, bytes
originales y bytes nuevos; solo se aplica si los bytes leídos coinciden, también cuando una
lectura trae solo una parte del parche. Los parches ponen en 0.001 la escala de `btn_wdf`
(`coverflow.isc.ckd`) y de `logo_uplay` (`title.isc.ckd`), en la transformación que la escena da
al actor después de la ruta de su plantilla. La transformación antes del nombre del actor no es la
que usa la pantalla. Se descartó la escala 0: con ella la prueba de la mano daba por buena la
posición sobre el botón y A en una canción abría el modo en línea. Se descartó parchear el código
del juego: hay cinco sitios que buscan `btn_wdf` y el cambio de datos basta.
Consequences: Los dos botones no se ven y la mano no llega a ellos; A en una canción abre su ficha
y "Step in!". Con el mando, DOWN en la lista lleva el cursor al sitio del botón oculto y A ahí no
hace nada; UP vuelve. Otra edición del juego tiene otros bytes y queda sin parchear. Los avisos
del "JD Wall" que invitan a conectarse siguen saliendo.


## ADR-026: Música XMA2 con el decodificador `xma2` de FFmpeg cargado como DLL
Status: accepted (2026-12-09)
Context: Con la etapa A de ADR-017 los contextos XMA escriben silencio: no suena la música del
menú, de la lista de canciones ni de la elección de jugadores. XMA2 es WMA Pro y solo FFmpeg lo
decodifica (`wmaprodec.c`, LGPL-2.1). ADR-017 prohíbe copiar código de FFmpeg. El usuario eligió
la opción (b) de "Necesita al usuario".
Decision: `crates/audio/src/ffmpeg.rs` carga `avutil-60.dll` y `avcodec-62.dll` en tiempo de
ejecución con `libloading`, desde `XENRUST_FFMPEG_DIR` o la carpeta del ejecutable. Cada contexto
XMA tiene su decodificador `xma2` (una corriente, la frecuencia y los canales del contexto). El APU
lee cada paquete de 2048 bytes, el decodificador da PCM de 16 bits big-endian con los canales
intercalados, y el APU lo copia en bloques de 256 bytes al anillo de salida, como el hardware. Al
volver al inicio de un bucle el decodificador se vacía (`avcodec_flush_buffers`). Solo se tocan
los primeros campos de `AVPacket`, `AVFrame` y `AVCodecParameters`, que no cambian desde FFmpeg 4.
Sin las DLL el APU sigue escribiendo silencio, como en la etapa A, y lo dice al arrancar. Se
descartó portar el decodificador a Rust: el repo tendría que pasar a LGPL-2.1.
Consequences: Las DLL no van al repo. Sirven las de OBS Studio (`bin4bit`: `avcodec-62.dll`,
`avutil-60.dll`, `swresample-6.dll`, `libx264-164.dll`, `zlib.dll`); van junto a
`jd2015_native.exe`. Esa compilación de FFmpeg lleva libx264 (GPL): vale para uso local, no para
repartir el ejecutable con ellas. El resumen de cada corrida da los bytes de PCM decodificados y
el pico de la mezcla en cada segundo; `XENRUST_MIX_WAV=archivo.wav` guarda la mezcla del juego.
Un cambio de versión mayor de FFmpeg (otros nombres de DLL) apaga la música hasta ajustar los
nombres.


## ADR-027: Funciones que solo alcanzan punteros, sembradas en el análisis estático
Status: accepted (2026-12-09)
Context: El jingle del logo de Ubisoft (`ubilogojd_pal.x360.webm`, VP8 + Vorbis que decodifica el
juego) se cortaba: el reproductor descartaba audio que llegaba tarde. El muestreador
(`XENRUST_SAMPLE_CPU`) mostró que sus tres hilos solo pasaban 25-29% del tiempo en código del
juego. El resto se iba en el intérprete de respaldo y en esperar el mutex de
`GuestMemory::is_committed`, que el intérprete tomaba en cada instrucción. Las funciones que solo
se llaman por puntero (vtables, tablas de funciones del decodificador) no tienen `.pdata` ni un `bl`
que las nombre, así que no se compilaban: 1763 destinos indirectos sin código, el primero llamado
1.17 millones de veces en 20 s.
Decision: `analysis::pointer_seeds` añade como inicio de función cada dirección de `.text` a la
que apunta una palabra de una sección de datos o que el código arma con `lis` y luego `addi`/`ori`
(hasta 512 instrucciones después, siguiendo el valor por las ranuras de pila con `stw`/`lwz` en
`r1`). Solo cuenta si cae fuera de toda función de `.pdata` y justo después de un salto
incondicional o de relleno en cero. Un inicio falso solo parte una función sin `.pdata` en dos que
siguen una a la otra, y eso ya funciona. Además `is_committed` lee los granulos de átomos y no
toma el mutex. Se descartó un archivo de destinos vistos al correr el juego: no cubre lo que aún
no se jugó y hace que el objeto dependa de una corrida.
Consequences: 56317 funciones en lugar de 47601; los hilos del video pasan 67-80% en código del
juego y el jingle suena entero y a tiempo. Quedan unos 80-160 destinos sin código (brazos de
`switch` dentro de funciones y punteros que se calculan de otra forma); siguen por el intérprete.


## ADR-028: Imágenes de profundidad con índice de jugador dibujadas desde el esqueleto
Status: accepted (2026-12-09)
Context: Con la webcam no salía la silueta del jugador ("maniquí") ni en el recuadro Kinect de los
menús ni en "Step in!": `NuiImageStreamGetNextFrame` devolvía siempre sin datos. JD2015 abre
cuatro streams (profundidad+jugador 320x240, uno de tipo 7 de 80x60, color 640x480 y profundidad
320x240). En cada frame bloquea `pFrameTexture` con su propio LockRect y copia pitch x alto bytes
a su textura k_16 lineal (filas de 768 bytes). Su shader la muestrea como entero (`num_format`),
toma el jugador de `n mod 8` y pinta al jugador 1 de azul claro. Nuestra GPU convertía k_16 a 8
bits: el índice de jugador se perdía aunque llegara.
Decision: `xenrust_kinect::depth::player_depth` dibuja cada esqueleto como cápsulas (cabeza,
torso, brazos, piernas) con la proyección espejada del Kinect (f = 285.63 a 320 de ancho), en
mm << 3 | jugador. El hook entrega, por stream de profundidad (tipos 0, 4 y 7), un
`NUI_IMAGE_FRAME` por esqueleto nuevo (si no, E_NUI_FRAME_NO_DATA). Su `pFrameTexture` es una
cabecera D3D con fetch k_16 lineal, filas alineadas a 256 bytes y la base como dirección de CPU,
porque LockRect la devuelve tal cual. La GPU sube k_16 como Rgba32Float (el valor entero si la
fetch es entera, si no valor/65535) cuando el adaptador tiene `FLOAT32_FILTERABLE`. El color
sigue sin imagen. Se descartó segmentar la imagen real de la webcam: MediaPipe da puntos, no
máscara, y cuesta más por frame; la silueta de cápsulas basta para el recuadro y "Step in!".
Consequences: el recuadro Kinect muestra la silueta y sigue la mano, y "Step in!" muestra al
jugador en su carril. Convertir una textura de 320x240 cuesta ~0.5 ms. NuiImageStreamReleaseFrame
no se engancha: el original devuelve error sin efecto. Un adaptador sin `FLOAT32_FILTERABLE`
sigue sin silueta.

## ADR-029: Texturas reescritas en su lugar y planos de video decodificados con tabla
Status: accepted (2026-12-09)
Context: En partidas largas wgpu daba "Out of Memory" (3 a 5 veces por canción) y luego texturas y
bind groups inválidos. Cada cambio de contenido de una textura (planos Bink, profundidad Kinect)
creaba una textura nueva; la caché de bind groups solo se vacía pasadas 4,096 entradas y cada una
mantiene viva su textura: miles de planos de 1280x720 quedaban en la VRAM. Además, decodificar un
plano Y k_8 de 1280x720 costaba 13.8 ms en la CPU.
Decision: Si la textura en caché de la misma fetch tiene el mismo tamaño y formato, se reescribe en
su lugar con `queue.write_texture`; así los bind groups siguen apuntando a ella. Antes se envía el
encoder pendiente, porque la escritura de la cola llega antes que los draws aún no enviados, que
muestrean los texels viejos. Es seguro dentro de `draw`: las texturas se resuelven antes de que el
draw ponga nada en las arenas. Los formatos de un byte por texel se decodifican con una tabla de
256 colores ya con swizzle, y endian 0 no copia el bloque. Se descartó borrar los bind groups que
nombran la textura vieja: sigue creando una textura por cuadro de video.
Consequences: La misma partida larga pasa de 5 "Out of Memory" a 0. Plano Y de 1280x720: 13.8 ms a
4.1 ms (tiled) y 2.5 ms (lineal). Un envío extra del encoder por textura que cambia (2-3 por cuadro
de video). El video sigue lento: el decodificador del juego corre en código invitado en 3 hilos y no
llega a 25 cuadros/s en las escenas densas.

## ADR-030: Video VP8 fluido a 25 fps nativos: VMX128 SIMD completo, caché de registros, GPR SSA, tabla directa de funciones y `k_8` por bloques de 8
Status: accepted (2026-12-10)
Context: En "Happy" el video de fondo iba entrecortado (media 15.3 fps con congelamientos de ~1 s).
El desensamblado de `default_pe.bin` demostró que el motor usa Pleo WebM/VP8 (no Bink:
`pleo::DecoderWebM::DecodeVideoFrame` en `0x82CA92C0`, `vp8_mt_decode_mb_rows` en `0x82CFE618`,
`vp8_decode_frame_mt` en `0x82CFFC10`). En `0x82CA93F4..0x82CA941C`, si el decodificador se atrasa
un solo cuadro (`frameToDecode < currentDisplayFrame`), Pleo pone `copyToConsumer = false` (sube 0
planos `k_8`) y si acumula >5 cuadros llama a `SeekAhead(5)` (`0x82CA9228`) saltando ~1 s al
próximo keyframe: una caída del 10% en la velocidad de VP8 se convierte en un congelamiento visible
de 1 segundo. El perfilador de CPU señaló cuatro cuellos:
1. Las funciones calientes de VP8 (`0x82AB2A28`, `0x82AB2ED8`, `0x82AB31E0`, `0x82AB34D8`,
   `0x82AB6DE8`, `0x82AB6B38`) seguían emitiendo cargas/tiendas VMX128 (`lvx`/`stvx`/`lvlx`/`lvrx`),
   desempaquetados (`vupkhsh`/`vupklsh`), empaquetados (`vpkswss`/`vpkuwus`), saturaciones
   (`vaddsws`/`vsubsws`), producto punto (`vmsum3fp128`/`vmsum4fp128`) y `vsel`/`vrlimi128` como
   escalares con desplazamientos de `i128` y recarga/guardado contra `CpuContext` en cada instrucción.
2. Los decodificadores entrópicos de VP8 (`0x82D03B08`, 230 ramas; `0x82D05888`, 418 ramas) recargaban
   GPRs de `CpuContext` en cada bloque básico.
3. En la compilación con Cranelift 0.138, mantener árboles puros SSA a través de ramas hermanas
   (`stvlx`/`stvrx` o `stw` con rama MMIO) provocaba que el paso `egraph` clonara el árbol completo en
   cada brazo (p. ej. `sub_82AB6DE8` crecía 10× de 19 KB a 197 KB).
4. En el runtime, `lookup_compiled` (búsqueda binaria) consumía 9.0% del hilo principal,
   `KeDelayExecutionThread(0)` se invocaba 30.9 M veces (bucle de sincronización de filas VP8 en
   `0x82CFE9F8`), y `to_rgba8` para `k_8` calculaba `tiled_2d` píxel por píxel.
Decision:
1. Completar la traducción SIMD de 128 bits (`I8X16`/`I16X8`/`I32X4`/`F32X4`) en
   `crates/recomp/src/translate.rs` (partiendo de la base SIMD flotante/palabra iniciada por Claude)
   para cargas/tiendas alineadas y no alineadas (`swizzle` + ruta rápida alineada en `stvlx`),
   desempaquetado/empaquetado, aritmética saturada sin ramas, `vsel`, `vrlimi128`, `lvsl`/`lvsr` y
   `vmsum3fp128`/`vmsum4fp128`, con `MemFlags::trusted` sobre `CpuContext::vr`.
2. Añadir caché de registros write-back por bloque básico (`gpr`/`fpr`/`vr`/`cr`/`xer`), anclando
   `flush_vr(s)` antes de `stvlx`/`stvrx` y `flush_gpr(rt)` antes de `store_guest_be32_mmio` para
   evitar la clonación de `egraph` en ramas hermanas, más bloques MMIO marcados como fríos
   (`set_cold_block`).
3. Promover GPRs a variables SSA de función completa (`declare_var`) en funciones multibloque con
   baja densidad de llamadas (`2 <= bloques <= 700` y `(has_loop && insns >= call_sites * 10) ||
   insns >= call_sites * 40`), manteniendo los registros de bucle de `0x82D03B08`, `0x82D05888`,
   `0x82C3E400`, `0x82C489E8` y `0x82CFFC10` en registros x64 sin inflar funciones acíclicas llenas
   de `bl`.
4. En `crates/kernel/src/runtime.rs`, reemplazar la búsqueda binaria de `lookup_compiled` por una
   tabla directa O(1) indexada por `(guest_addr - base) >> 2` (con respaldo a búsqueda binaria para
   tablas dispersas y `AtomicBool` para evitar el mutex cuando no hay funciones dinámicas).
5. En `crates/kernel/src/xboxkrnl.rs`, reemplazar `Sleep(0)` por `yield_sleep_zero()` (7 vueltas de
   16× `spin_loop()` por cada `yield_now()`, sin `thread::sleep`, cuya granularidad de ~1-2 ms en
   Windows introducía 17 cortes de audio). En `crates/runner/src/main.rs`, solicitar resolución de
   temporizador de 1 ms en Windows (`timeBeginPeriod(1)` / `timeEndPeriod(1)` en RAII
   `HighResTimerGuard`) para que `VdSwap`, XAudio y `KeDelayExecutionThread(1 ms)` no queden
   sujetos al cuanto por defecto de 15.6 ms.
6. En `crates/gpu/src/texture.rs`, decodificar `k_8` en bloques horizontales de 8 píxeles contiguos
   con LUT en pila (`[[u8; 4]; 256]`) y ruta 2D izada fuera del bucle interno, aprovechando que en
   `tiled_2d(..., bpb_log2=0)` los 3 bits bajos de `x` son contiguos en memoria.
Se descartó dormir 50 µs en `Sleep(0)` (empeoró el audio y frenó la sincronización de filas VP8),
se descartó activar GPR SSA sin filtro (hacía crecer `jd2015.obj` de ~108 a 177 MiB) y se descartó
el filtro estricto `call_sites * 40` solo (excluía los bucles calientes `0x82C3E400`/`0x82CFFC10`).
Consequences: En "Happy" (175 s, `XENRUST_FAKE_PLAYER=1`, `XENRUST_VIDEO_FPS=1`, `run_final3.log`):
video clavado exactamente en los **25.0 fps nativos** sin una sola caída durante **45 s seguidos**
(127-171 s: **69-78 planos `k_8`/s**, media **75.0 planos/s** en 128-171 s, **55-61 swaps/s**;
**10,228 swaps totales**, **3,955 planos `k_8`**). `lookup_compiled`: **9.0% -> 1.2%** en el hilo
principal (**7.5× menos**). `0x005A`: **30.9 M -> 7.32 M** (**-76%**). `texture decode`: **12.39 s
-> 6.88 s** (**-44%**). `draw`: **39.07 s** para 744,747 dibujos; `gpu wait`: **24.4 ms**; 0 OOM
de wgpu, 0 texturas placeholder, 2 cortes de audio, `jd2015.obj` **135.12 MiB** (`162.19 MiB`
enlazado), **186/186 tests** del workspace en verde.

## ADR-031: Texturas 3D y cube nativas, direcciones `cube_dir` en WGSL y resolves de profundidad (`k_24_8`/`k_24_8_FLOAT`)
Status: accepted (2026-12-10)
Context: Al cerrar el paso 6.3 de la GPU quedaban dos recortes en `crates/gpu`:
1. Las fetches de texturas 3D (`dimension = 2`) y cubemaps (`dimension = 3`) devolvían un
   placeholder blanco (`1×1`) y `tfetchCube` pasaba directamente las coordenadas `(s+1, t+1, face)`
   que producen `cube` + `rcp` + `mad 1.5` en Xenos a `texture_cube<f32>` sin convertirlas a vector
   de dirección 3D.
2. Los resolves de profundidad (`RB_COPY_CONTROL` `src = 4`) se saltaban (`depth resolve`), y los
   formatos `k_24_8` (22) y `k_24_8_FLOAT` (23) no se decodificaban al volver a muestrearse como
   texturas. Además, WebGPU prohíbe `copy_texture_to_buffer` sobre el aspecto `DepthOnly` de
   `Depth24PlusStencil8`.
Decision:
1. En `crates/gpu/src/texture.rs`: añadir `depth` a `TextureFetch` (`10` bits en `d[2]>>22` para 3D,
   `6` caras para cube), implementar `tiled_3d` (macro-tiles de `32×16×4` bloques con alineación de
   altura a 32 bloques y permutación hardware de `bank`/`pipe`), paso entre caras de cubemap alineado
   a 4 KiB (`slice_stride`), `f32_to_f24`/`f24_to_f32` (formato flotante 20e4 `[0, 2)` de Xenos), y
   decodificación multi-capa en `to_rgba8` (incluida la ruta rápida `k_8` de 8 píxeles),
   `k16_to_rgba32f` y el nuevo `d24_to_rgba32f` (precisión completa de 24 bits cuando el adaptador
   soporta `FLOAT32_FILTERABLE`).
2. En `crates/gpu/src/translate.rs`: añadir `cube_dir(vec3)` en el preludio WGSL para invertir
   `cube` + `mad 1.5` en las 6 caras (`+X,-X,+Y,-Y,+Z,-Z`) y soportar `unnormalized`/`offset` en
   fetches 3D.
3. En `crates/gpu/src/xenos.rs`: subir y reutilizar en sitio texturas `D3` y `Cube`
   (`make_texture_dim`), añadir `TEXTURE_BINDING` a las superficies de profundidad
   `Depth24PlusStencil8`, y resolver `src = 4` mediante una pasada ligera `DEPTH_EXTRACT_WGSL` que
   lee los aspectos `DepthOnly` (`texture_depth_2d`) y `StencilOnly` (`texture_2d<u32>`) hacia un
   target `Rg32Uint` portátil (sin extensiones opcionales), remuestrea MSAA si `sx*sy > 1` y escribe
   `k_24_8` (22), `k_24_8_FLOAT` (23), `k_32_FLOAT` (36) o alias `k_8_8_8_8` (6) en la memoria
   invitada con tiling antes de ejecutar `RB_DEPTH_CLEAR`.
4. En `crates/gpu/src/renderer.rs`: serializar `WgpuBackend::new_headless()` con un `Mutex` estático
   para evitar bloqueos del driver DXGI/Vulkan cuando los 16+ tests de `wgpu` inicializan en
   paralelo.
Consequences: Los 9 tests nuevos (permutación `tiled_3d`, decodificación 3D/cube y `f24`, validación
WGSL de `tfetch3D`/`tfetchCube`, y 3 pruebas reales en `wgpu` cubriendo volumen 3D, las 6 caras de
cubemap y el ciclo completo render-profundidad -> resolve `k_24_8`/`k_24_8_FLOAT` -> muestreo ->
clear) pasan en verde; el workspace alcanza **186/186 tests** con `fmt` y `clippy -D warnings`
limpios. Quedan sin implementar únicamente los niveles mip no-base (los shaders y texturas de JD2015
usan nivel base / cola empaquetada).

## ADR-032: Kinect para Xbox 360 propio por WinUSB, sin el SDK 1.8
Status: accepted (2026-12-10)
Context: El usuario tiene un Kinect para Xbox 360 conectado y quiere usarlo con el port. El SDK
1.8 está instalado pero su driver de cámara `kinectcamera.sys` (1.6.0.476) no arranca: con la
Integridad de memoria (HVCI) activada Windows lo bloquea (código 39, CodeIntegrity 3111). El
usuario pidió no depender del SDK por ser un driver antiguo. El motor (045E:02B0) y dos interfaces
del audio ya usan WinUSB por el INF del SDK; solo la cámara (045E:02AE) queda bloqueada.
Decision: `crates/kinect` habla el protocolo USB del Kinect 360 (OpenKinect/libfreenect, Apache
2.0, como referencia) en Rust sobre WinUSB, compatible con HVCI: `usb.rs` (todo el `unsafe`:
dispositivo, control, bulk, isócrono con 8 transferencias de 32 paquetes), `kinect360.rs`
(comandos "GM"/"RB" de la cámara, registros de inicio de profundidad 11 bits y Bayer, ensamblado
de paquetes con resincronización, 11 bits a mm con el ajuste de Burrus, Bayer GRBG a RGB, motor,
LED y acelerómetro por el dispositivo motor o por el de audio en modelos nuevos) y `fusion.rs`
(registro profundidad a color con la calibración media de Burrus; cada articulación de MediaPipe
toma la profundidad medida en su píxel, mediana 9x9, salvo que difiera >0.35 m del modelo del
cuerpo; la silueta del jugador para el juego sale de un flood fill de la profundidad desde el
torso, cortado en los pies). `Kinect::open_sensor` usa el color del Kinect para MediaPipe y la
profundidad para medir; `KinectFrame.depth` lleva la imagen 320x240 del juego (mm << 3 | jugador)
y `XenRuntime::update_kinect_at` la entrega a los streams de profundidad (80x60 se remuestrea de
la de 320x240). `jd2015_native.exe run --kinect` lo usa y cae a la webcam si no abre;
`kinect-view --kinect` muestra color o profundidad y mueve motor y LED. La webcam sigue por
defecto. Instalación (Zadig a WinUSB solo para la cámara): `docs/KINECT_USB.md`.
Consequences: Probado en el hardware del usuario: el motor responde por WinUSB (acelerómetro ~1 g
en y, inclinación de -1.5° a -0.5°, LED). Con la cámara pasada a WinUSB con Zadig 2.9 (aparece
como "Xbox NUI Camera"): 30 cuadros de color por segundo con profundidad en cada uno, y
`kinect-view --kinect` da 30 esqueletos/s con 12 ms de retraso. Calibración media (milímetros de
error por unidad), un solo jugador. Ghidra 12.2 y Zadig quedaron en `tools/` (ignorado por git).

## ADR-033: Las articulaciones adivinadas no se mueven solas
Status: accepted (2026-12-10)
Context: Con la webcam el juego daba "Perfect" con el jugador quieto; con el jugador falso quieto
daba fallos. Medido en vivo con la webcam (`tracker::tests::webcam_jitter`, solo números): con las
manos fuera de cuadro MediaPipe las adivina (visibilidad baja) y la conjetura salta 18 cm por
cuadro ida y vuelta (697 saltos >4.2 cm en 300 cuadros); el filtro de quietud pasaba todo salto
>4.2 cm como baile, así que el juego recibía manos a ~5 m/s.
Decision: En `Tracker`, las articulaciones vistas (estado 2) siguen con el filtro de quietud de
siempre; las adivinadas (estado 1) siguen el paso filtrado de la cadera y se acercan a la
conjetura con el alfa de quietud, sin pasar saltos.
Consequences: Misma medición tras el cambio: pasos de mano/muñeca p50 0.5 cm, máx 2.1 cm, 0
cuadros >4.2 cm (antes p50 14.7 cm, 269 cuadros). Una mano que aparece pasa al filtro normal y
alcanza su posición real en un cuadro si se movió más de 4.2 cm. Falta la prueba física del
usuario de pie quieto durante una canción con las manos a la vista.

## ADR-034: Letra de las canciones: opción LYRICS del perfil y relleno karaoke con borde
Status: accepted (2026-12-10)
Context: En "Happy" no salía la letra (karaoke abajo a la izquierda). Dos causas:
1. Traza por dibujo (`XENOS_TRACE_EVERY=900`) en tres cuadros de la canción: el juego no emitía
   ningún dibujo de letra; los ~72 `prim 1` por cuadro con máscara 0 ya se saltaban cuando la letra
   salía (`frames_v2`, `052d3e4`). Los cuadros guardados muestran la letra hasta `frames_g1`
   (2026-12-09) y nunca desde `frames_g4`. En `frames_g3` (cuadros 03617 a 03679) un guion
   `XENRUST_PRESS` abrió OPTIONS (START en el carrusel) y desmarcó LYRICS; el juego lo guardó en
   el perfil de `generated/saves` (ADR-024), que cargan todas las corridas siguientes.
2. Con LYRICS marcada, las dos líneas salían enteras en color (cian y magenta) sin el avance al
   ritmo. El shader de la letra (`vs dd62f9f8`, `ps d7a04350`) mezcla blanco y el color de la canción
   (`c258`) según una máscara blanca de 16x16 con clamp X = 6 (`CLAMP_TO_BORDER`): las letras ya
   cantadas caen dentro de la máscara y las pendientes fuera, en el color de borde. El sampler
   pasaba todo clamp >= 2 a `ClampToEdge`, así que todo caía en blanco y toda la línea se coloreaba.
Decision: LYRICS se vuelve a marcar desde el menú del juego (START, UP, A, B en el carrusel; con el
jugador falso el foco entra en TUTORIALS), así el juego reescribe su propio perfil; respaldo del
perfil anterior en `generated/saves_backup_lyrics_off/`. En el `savedata`, el byte 455 (desde 1)
es LYRICS y el 463 es TUTORIALS (1 = marcada). En `crates/gpu`, el dispositivo pide
`ADDRESS_MODE_CLAMP_TO_BORDER` si el adaptador lo tiene, y el sampler traduce el clamp 6 a
`ClampToBorder` con el color de borde del fetch (dword 5, bits 0-1: 1 blanco opaco, el resto negro
transparente). Los modos espejo-una-vez y a-medio-texel siguen en `ClampToEdge`.
Consequences: Test `clamp_to_border_samples_the_border_color_outside_the_texture` (rojo antes del
cambio). Workspace 211 passed, 0 failed, 9 ignored; clippy limpio. En "Happy" sin ventana la letra
sale como en la consola: línea actual blanca que se llena de cian al ritmo, siguiente línea en gris,
con el micrófono. Las corridas automáticas comparten el perfil con el usuario: un guion que pulse en
OPTIONS lo cambia para siempre. Antes de buscar un fallo de render en algo del HUD que desaparece,
revisar las casillas de OPTIONS en los cuadros.

## ADR-035: Con el Kinect, solo cuenta lo que mide como una persona; el tuner del juego inclina el sensor
Status: accepted (2026-12-10)
Context: Con el Kinect el juego "detectaba una pared" y calificaba mal. El log de la partida
alternaba jugador y "nobody in view" y la distancia saltaba (0.7-2.7 m). Un cuadro del sensor
(`fusion::tests::kinect_snapshot`) mostró que MediaPipe tomaba una corona navideña de la pared por
una persona en 59 de 60 cuadros sin nadie delante; con un solo lugar de jugador, competía con el
jugador real. Además el demosaico daba un color por bloque 2x2 (320x240 efectivos) y el botón
"Kinect Config" del menú de pausa llamaba a `XamShowNuiTroubleshooterUI` (0x046B) /
`XamShowNuiGuideUI` (0x0356), stubs sin efecto.
Decision: `fusion::is_person`: con la profundidad medida, el torso (centro de hombros a centro de
cadera) debe medir 0.28-1.0 m (la corona: 0.19 m); si no, `PoseEstimator::reject` suelta ese
seguimiento e ignora la región 5 s para que el detector encuentre al jugador. Demosaico bilineal
GRBG a resolución completa. Las dos llamadas del tuner piden al hilo del Kinect
(`XenRuntime::request_kinect_tune`) que incline el motor hasta centrar al jugador de cabeza a pies
(`xenrust_kinect::centring_tilt`, hasta 4 movimientos con 1.5 s entre cada uno); sin nadie, nivela
el sensor.
Consequences: En vivo, sin nadie delante: 0 de 120 cuadros con jugador (antes la corona en 59 de
60). Sigue a 30 fps con el demosaico nuevo. El tuner no muestra interfaz: el resultado sale en la
consola (`[kinect] Kinect tuner: ...`). El jugador debe estar a 1.8-3 m: más cerca las manos salen
del cuadro y quedan adivinadas. Falta la prueba física en una canción.

## ADR-036: El juego corre con prioridad de proceso por encima de lo normal; las prioridades de hilo del juego no se aplican
Status: accepted (2026-12-10)
Context: En "Black Widow" el video del bailarín se congelaba por ratos y en "Happy" caía en
tramos (`run_vp8_burst.log`: 169-170 s, 176 s, 187-194 s, 199 s). Hipótesis inicial: el kernel
ignora `KeSetBasePriorityThread` (0x0099) y `KeSetAffinityThread` (0x0097). Herramientas nuevas:
`tools/thread_cpu.ps1` (CPU por hilo del host una vez por segundo, con nombre `xenrust-guest-N`,
prioridad Windows, % de CPU de toda la máquina y procesos externos con 100+ ms) y
`tools/measure_song.ps1 -Song happy|bw` (jugador falso, `XENRUST_VIDEO_FPS`, resumen de planos
`k_8` por segundo de canción). Black Widow está 11 canciones a la derecha de Happy en el carrusel
y empieza a los ~136 s. Medido en un i5-10300H (4C/8T) con el usuario usando el equipo (Minecraft,
Brave, la app de Claude):
1. Los tres hilos VP8 (`0x82CFF2F0`, p. ej. tid 44/46/47) gastan 0.5-0.7 núcleos cada uno; el hilo
   principal ~0.5 y `xenrust-gpu-cp` ~0.55. En los segundos con caída los hilos VP8 bajan a
   0.2-0.4 núcleos, los swaps bajan a 28-50 y la CPU de la máquina sube a 80-96% mientras el juego
   usa *menos*: otro proceso se lleva 3-4 CPUs lógicas. Black Widow con prioridades y afinidad:
   segundos con caída = 39.9% de CPU externa media; segundos sanos = 21.9% (17 de 19 caídas con
   más de 25% externo). Los culpables cambiaban según lo que hiciera el usuario: `javaw`
   (Minecraft, 1.1 núcleos fijos con ráfagas de 3.7), `brave` (1.0-1.6), `claude` (1.5).
2. VP8 reparte las filas de macrobloques entre los tres hilos y cada uno espera la fila de arriba
   con `Sleep(0)` (`0x82CFE9F8`, ADR-030); si Windows desaloja a uno durante un cuanto, el cuadro
   llega tarde y Pleo no lo copia (atraso de 1 cuadro) o salta ~1 s (`SeekAhead`, atraso > 5).
3. Las prioridades que pide el juego son relativas a sus propios hilos (VP8 a +0, varios a +16/+17
   = tiempo crítico) y no lo protegen de otros programas.
Decision: `raise_process_priority` en `crates/runner/src/main.rs` (`cmd_run`, ventana y sin
ventana) pone el proceso en `ABOVE_NORMAL_PRIORITY_CLASS`: todos sus hilos (juego, GPU, audio,
Kinect) se adelantan a los programas de prioridad normal, y su orden interno no cambia.
`KeSetBasePriorityThread`/`KeSetAffinityThread` siguen guardándose sin aplicarse. Se probaron y
descartaron: aplicarlas en el host (incremento -2..2 a `SetThreadPriority`, 16 o más como
`THREAD_PRIORITY_TIME_CRITICAL`, bit i del hilo Xenon como CPU lógica i con
`SetThreadAffinityMask`): sin mejora (68.7 planos/s, 27 s bajo 70); y con la clase de proceso, las
prioridades por hilo no cambian nada (74.8 contra 74.8). Además, en `crates/input`, con
`XENRUST_PRESS` el pad 0 ignora el teclado: `GetAsyncKeyState` ve las teclas de cualquier ventana
y un Enter y un Espacio tecleados en otra aplicación abrieron OPTIONS en una corrida sin ventana
(podían cambiar el perfil del usuario, ADR-034).
Consequences: Black Widow (210 s de canción, mismas condiciones de escritorio): sin el cambio
74.0 y 68.1 planos/s con 10 y 33 s bajo 70 (congelamientos de 5 s en 261-265 y de 40 s en
298-347); con prioridades y afinidad 68.7 y 27 s; con la clase de proceso 74.8 planos/s y 2 s bajo
70 en dos corridas, sin caída en 48 s con más de 25% de CPU externa, incluida una ráfaga de
Minecraft de 3-4 núcleos (194-198 s: 72-78 planos/s). Happy (128-296 s, sin el arranque): sin el
cambio 70.9 planos/s, 23 s bajo 70 y 15 bajo 60 (cinco congelamientos, con `brave` a 1.0-1.6
núcleos, la app de Claude a 1.5 y `ShellHost`); con el cambio 75.0 planos/s, 6 s bajo 70 (todos a
69, un cuadro) y 0 bajo 60. En otra corrida con el cambio hubo un congelamiento en 153-160 s con la
máquina al 100% durante 9 s y ~3 núcleos de procesos que `Get-Process` no puede leer (por eso el
muestreador pasó a los contadores `Process`, que ven `System` y `MsMpEng`): con todas las CPU
lógicas ocupadas, los hilos VP8 comparten núcleo físico (SMT) con esa carga y la prioridad no lo
evita; esa corrida quedó en 72.9 planos/s y 5 s bajo 60. Quedan dos tirones que no son esta causa:
el arranque del video (2-6 s, igual en todas las corridas) y
~151 s de Black Widow (1 s a 60-66 planos, swaps 47-49, `xenrust-gpu-cp` 781 ms y el hilo
principal 641 ms en ese segundo, sin carga externa: trabajo propio de esa escena). Un programa de
prioridad alta o tiempo real, o uno que sature todas las CPU con prioridad por encima de lo normal,
puede seguir tumbando el video. Test `a_game_run_outranks_normal_priority_programs`.

## ADR-037: Kinect que reabre tras un cierre sucio, teclado solo con el juego al frente, silueta pegada a los huesos y tuner que espera al jugador
Status: accepted (2026-12-10)
Context: Tras cerrar el juego, la siguiente partida con `--kinect` no recibía color ("Kinect sends
no colour frames") y no detectaba la mano: el proceso sale sin apagar los streams y la cámara,
que seguía enviando, no arranca el color si se lo pide mientras envía. El teclado se leía con
`GetAsyncKeyState`, que ve teclas escritas en cualquier ventana (un navegador movía el juego).
Una pared lateral a la profundidad del jugador entraba en su silueta. El botón "Kinect Guide"
(`XamShowNuiGuideUI`) sí llegaba al tuner, pero sin nadie frente al sensor (el jugador en el
teclado) nivelaba y terminaba al instante.
Decision: Al abrir, el stream de color se apaga (`0x05 = 0`) antes de configurarlo, como ya se
hacía con la profundidad. El gamepad virtual del teclado solo lee teclas si la ventana al frente
es de este proceso. La silueta se rellena cada 2 píxeles (lo que toma la imagen 320x240) y solo
con puntos a <= 0.3 m de algún hueso del esqueleto. El tuner pone el LED amarillo, espera hasta
15 s a que el jugador se ponga delante, inclina y vuelve a verde.
Consequences: Probado: un proceso que usa el Kinect, matado en pleno stream, y uno nuevo recibe 91
cuadros de color en 3 s. Los gamepads XInput se siguen leyendo sin foco (como en Windows). La
silueta puede incluir hasta 0.3 m de pared pegada al cuerpo.

## ADR-038: Con el Kinect inclinado, gravedad y piso del acelerómetro; inclinación manual con teclas
Status: accepted (2026-12-10)
Context: Tras el auto-calibrado (sensor inclinado) los pies del jugador salían enormes en la
silueta. El recorte del piso y el plano de piso del tracker usaban la y de la cámara como altura,
y la gravedad que recibe el juego era siempre (0, 1, 0): con la cámara inclinada, el piso detrás
de los pies quedaba "más alto" que los pies y entraba en la silueta, y el juego veía el cuerpo
inclinado. El usuario además pidió una forma manual de subir o bajar el sensor sin interfaz.
Decision: `MotorState::up()` da el arriba en el espacio Kinect desde el acelerómetro (medido: 3.5
grados hacia abajo leen z = -0.067 g = sin(-3.5)); `Kinect` lo relee una vez por segundo y lo pasa
a `Tracker::track` (gravedad del cuadro = arriba; plano de piso = arriba y la altura de los pies
a lo largo de él) y a `fusion::nui_depth` (altura de cada píxel a lo largo de arriba; el piso se
corta desde 1 cm por encima de los pies, antes 2 cm por debajo). Con la ventana del juego al
frente, RePág / AvPág inclinan 2 grados e Inicio nivela (`xenrust_input::game_key_down`).
Consequences: Tests: el piso alrededor de los pies queda fuera con la cámara inclinada 12 grados;
el juego recibe la gravedad inclinada y un piso a la altura real de la cámara. Se pierde hasta
1 cm de suela en la silueta. Sin prueba física del usuario todavía.
