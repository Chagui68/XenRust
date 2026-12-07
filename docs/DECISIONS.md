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
