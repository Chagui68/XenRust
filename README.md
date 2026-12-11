# XenRust
[☕ Suport on Ko-fi](https://ko-fi.com/chagui68)

Juegos de Xbox 360 corriendo nativos en Windows, escrito completamente en Rust.

XenRust no emula la consola mientras jugás. Traduce el código del juego a código nativo de PC una sola vez,
antes de jugar (recompilación estática con Cranelift a COFF x86-64), y reemplaza el sistema de la Xbox
(kernel, XAM, GPU Xenos sobre `wgpu`, audio XAudio2/XMA2, XInput, ISO XDVDFS y Kinect nativo con webcam)
con implementaciones nativas en Rust. Es la misma arquitectura que
[bloodborne_pc](https://github.com/deadinside28/bloodborne_pc) para PS4, adaptada a PowerPC Xenon.

Primer juego objetivo: Just Dance 2015 (con Kinect Sports como siguiente título), usando una webcam común
en lugar del sensor Kinect.

## Arquitectura del workspace (11 crates)

| Crate | Responsabilidad |
| --- | --- |
| `crates/kinect` | Webcam -> `NUI_SKELETON_FRAME` (20 articulaciones big-endian) con MediaPipe + DirectML y visor `kinect-view` |
| `crates/xex` | Lector XEX2, descifrado AES-128-CBC, expansión básica, validación PE PowerPC e imports |
| `crates/iso` | Lector streaming XDVDFS para imágenes ISO XGD1/XGD2/XGD3/XISO |
| `crates/ppc` | Decodificador completo Xenon PowerPC (enteros, FPU, AltiVec, VMX128), análisis `.pdata`/switch y localizador NUI/ST |
| `crates/cpu` | `CpuContext` C-ABI, espacio reservado de 4 GiB big-endian (`VirtualAlloc`) e intérprete de referencia |
| `crates/recomp` | Recompilador estático PowerPC -> x86-64 COFF `.obj` con Cranelift y tabla `XENRUST_FUNC_TABLE` |
| `crates/gpu` | Procesador de comandos PM4, traductor de microcódigo Xenos -> WGSL, EDRAM 10 MiB, backend `wgpu` y `SurfacePresenter` |
| `crates/audio` | Driver XAudio2 sobre `cpal` (WASAPI), gestor de contextos XMA2 y pipeline de video Bink/WMV -> RGBA8 |
| `crates/input` | XInput nativo de Windows + respaldo de teclado serializado big-endian |
| `crates/kernel` | Kernel (`xboxkrnl.exe`, 207 ordinals), XAM (`xam.xex`, 181 ordinals), hilos nativos OS, PCR/TLS, VFS ISO/IPK y puente Kinect |
| `crates/runner` | Binario `xenrust`: `analyze`, `recompile`, `link`, `run [--window] [--webcam]`, `boot` y `disasm` |

## Uso

Definí `XENRUST_XEX` si tu volcado está en otra ruta, o pasá la ruta a `.xex` o `.iso`:

```powershell
# Analizar el ejecutable y localizar los hooks de Kinect/NUI
cargo run --release -p xenrust-runner -- analyze

# Recompilar todas las funciones PowerPC a un archivo objeto x86-64 en generated/ (fuera de git)
cargo run --release -p xenrust-runner -- recompile --fast --out generated/jd2015.obj

# Enlazar el objeto recompilado con el runtime Rust a un ejecutable nativo Windows x64
cargo run --release -p xenrust-runner -- link generated/jd2015.obj --out generated/jd2015_native.exe

# Ejecutar el ejecutable nativo x86-64 en ventana wgpu 1280x720 con Kinect nativo por webcam
.\generated\jd2015_native.exe run --window --webcam

# O ejecutar una verificación headless cronometrada con resumen de kernel/VFS/GPU/hilos
.\generated\jd2015_native.exe run --timeout-secs 12

# Probar el Kinect nativo con visor en vivo
cargo run --release -p xenrust-kinect --bin kinect-view
```

Ver [docs/MAP.md](docs/MAP.md), [docs/DECISIONS.md](docs/DECISIONS.md) y [docs/LOOP.md](docs/LOOP.md).

## Archivos del juego

Este repositorio no contiene ni va a contener archivos de juegos (ISO, XEX, recursos ni el código
recompilado en `/generated/`). Cada persona usa el volcado de su propia copia.

## Base y licencia

El comportamiento del sistema de la Xbox 360 toma como referencia [Xenia](https://github.com/xenia-project/xenia)
(licencia BSD 3-Clause), en particular `xenia-kinect2`. El aviso de licencia se conserva en [NOTICE](NOTICE).
