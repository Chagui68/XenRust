# Mapa de XenRust

Meta: Just Dance 2015 y Kinect Sports corriendo nativos en Windows, con una webcam como Kinect.

Este archivo es el plan y lo que cada sesión tomó. Las decisiones están en
[DECISIONS.md](DECISIONS.md) (ADR-001 a ADR-005) y no se copian acá.

## Partes

| # | Parte | Estado |
| ---: | --- | --- |
| 1 | Kinect nativo: webcam a esqueleto Kinect (ADR-003) | open |
| 2 | Lector de XEX: descifrar, descomprimir, imagen PE, imports | open |
| 3 | Encontrar funciones: límites (`.pdata`), librerías NUI/ST del XDK | open |
| 4 | Recompilador PowerPC a x86-64 | open |
| 5 | Kernel y XAM nativos (207 + 181 imports en Just Dance 2015) | open |
| 6 | GPU Xenos nativa (comandos, shaders, EDRAM, texturas) | open |
| 7 | Audio (XAudio2, XMA2) y video | open |
| 8 | Disco: ISO XDVDFS, paquetes IPK de UbiArt | open |
| 9 | Controles | open |

El orden puede cambiar con las respuestas de la ronda abierta.

## Preguntas abiertas

- Q5: primer juego.
- Q6: cómo se reemplaza el Kinect dentro del juego.
- Q7: cómo genera código el recompilador.
- Q8: API gráfica.
- Q9: si el Kinect nativo también se conecta al Xenia actual mientras XenRust crece.

## Fuera de alcance por ahora

Otros sistemas operativos (ADR-004), juego en línea, otros juegos.
