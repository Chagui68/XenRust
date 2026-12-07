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
