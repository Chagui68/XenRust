# XenRust

Juegos de Xbox 360 corriendo nativos en Windows, escrito en Rust.

XenRust no emula la consola mientras jugás. Traduce el código del juego a código nativo de PC una sola vez,
antes de jugar (recompilación estática), y reemplaza el sistema de la Xbox (kernel, XAM, GPU, audio, Kinect)
con implementaciones nativas. Es la misma idea que [bloodborne_pc](https://github.com/deadinside28/bloodborne_pc)
para PS4, adaptada a que la Xbox 360 usa PowerPC y no x86-64.

Primeros juegos: Just Dance 2015 y Kinect Sports, con una webcam común en lugar del Kinect.

## Estado

Planificación. Todavía no corre ningún juego. Ver [docs/MAP.md](docs/MAP.md) y
[docs/DECISIONS.md](docs/DECISIONS.md).

## Archivos del juego

Este repositorio no contiene ni va a contener archivos de juegos (ISO, XEX, recursos ni el código
recompilado a partir de ellos). Cada persona usa el volcado de su propia copia.

## Base

El comportamiento del sistema de la Xbox 360 se toma de [Xenia](https://github.com/xenia-project/xenia)
(licencia BSD 3-Clause), en particular de la copia con Kinect `xenia-kinect2`. El código que se
derive de Xenia llevará su aviso de licencia en `NOTICE`.
