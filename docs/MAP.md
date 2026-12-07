# Mapa de XenRust

Meta: Just Dance 2015 y Kinect Sports corriendo nativos en Windows, con una webcam como Kinect.

Este archivo es el plan y lo que cada sesión tomó. Las decisiones están en
[DECISIONS.md](DECISIONS.md) (ADR-001 a ADR-009) y no se copian acá.

## Partes

| # | Parte | Estado |
| ---: | --- | --- |
| 1 | Kinect nativo: webcam a esqueleto Kinect (ADR-003). [Diseño](superpowers/specs/2026-12-07-kinect-nativo-design.md), [plan](superpowers/plans/2026-12-07-kinect-nativo.md) | open |
| 2 | Lector de XEX: descifrar, descomprimir, imagen PE, imports | open |
| 3 | Encontrar funciones: límites (`.pdata`), librerías NUI/ST del XDK | open |
| 4 | Recompilador PowerPC a x86-64 | open |
| 5 | Kernel y XAM nativos (207 + 181 imports en Just Dance 2015) | open |
| 6 | GPU Xenos nativa (comandos, shaders, EDRAM, texturas) | open |
| 7 | Audio (XAudio2, XMA2) y video | open |
| 8 | Disco: ISO XDVDFS, paquetes IPK de UbiArt | open |
| 9 | Controles | open |

## Preguntas abiertas

- Q7: cómo genera código el recompilador. Se decide al empezar la parte 4.
- Q8: API gráfica. Se decide al empezar la parte 6.

Cerradas: Q5 (ADR-006), Q6 (ADR-007), Q9 (ADR-008).

## Fuera de alcance por ahora

Otros sistemas operativos (ADR-004), juego en línea, otros juegos.
