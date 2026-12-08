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
