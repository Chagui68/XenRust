# XenRust

**[☕ Support on Ko-fi](https://ko-fi.com/chagui68)**

XenRust is a high-performance native Windows x64 static recompilation port of Xbox 360 titles, written completely in Rust. Instead of emulating the PowerPC console at runtime, XenRust translates the game's PowerPC code to native x86-64 once ahead of time (via Cranelift COFF `.obj`) and replaces the Xbox 360 system layer (kernel, XAM, Xenos GPU on `wgpu`, XAudio2/XMA2 audio, XInput, XDVDFS ISO, and Kinect via webcam + BlazePose ONNX) with native Rust implementations.

**This repository contains no original game files, game code, game assets, saves, caches, or proprietary SDK binaries.** Supply your own copy (`.xex` or `.iso`) of the Xbox 360 title.

First target title: **Just Dance 2015** (playable end-to-end with native 60 Hz rendering, 25.0 fps VP8 video, XMA2 music, saves, and webcam Kinect tracking).

## Requirements

- **Windows 10 or 11 x64** and an **x86-64-v2** CPU (SSE4.2 + POPCNT).
- **Direct3D 12 / Vulkan GPU** supported by `wgpu` (tested on NVIDIA GeForce GTX 1650).
- **Webcam** (640×480 @ 30 fps) for native Kinect tracking via `crates/kinect` (BlazePose ONNX + DirectML).
- **Your own dump** of the Xbox 360 game (`.iso` or extracted `default.xex`).
- *(Optional, for XMA2 music)* FFmpeg runtime DLLs (`avcodec-62.dll`, `avutil-60.dll`, `swresample-6.dll`) placed beside `jd2015_native.exe` or in `XENRUST_FFMPEG_DIR`.

## Quick start

Open PowerShell in the XenRust folder. Set `XENRUST_XEX` if your game dump is not at the default path (`../Native-port/Just Dance 2015/out/extracted/default.xex`), or pass the path to `.xex` / `.iso` directly:

```powershell
# 1. Analyze the XEX and locate NUI/Kinect hooks
cargo run --release -p xenrust-runner -- analyze

# 2. Statically recompile all PowerPC functions to an x86-64 COFF object in generated/
cargo run --release -p xenrust-runner -- recompile --out generated/jd2015.obj

# 3. Link the recompiled object with the Rust runtime into a native Windows x64 executable
cargo run --release -p xenrust-runner -- link generated/jd2015.obj --out generated/jd2015_native.exe

# 4. Run the native executable in a 1280x720 wgpu window with webcam Kinect
.\generated\jd2015_native.exe run --window --webcam
```

### Other commands

```powershell
# Timed headless verification with kernel/VFS/GPU/thread summary
.\generated\jd2015_native.exe run --timeout-secs 12

# Live webcam skeleton viewer (verifies FPS, latency, and hip distance)
cargo run --release -p xenrust-kinect --bin kinect-view
```

## Controls & Kinect

- **Keyboard fallback** (when no Xbox controller is connected): `Enter` = `A`, `Esc` = `B`, `Space` = `Start`, `Arrow keys` = D-pad.
- **Webcam Kinect**: stand ~2 m from the camera with good lighting. Push your right hand forward at chest/stomach height to control the menu cursor. Every 2 seconds the terminal prints `[kinect] <fps>, latency <ms>, brightness <0..255>, <player distance & hand positions>`.
- **Pose backend override**: `XENRUST_POSE_BACKEND=auto|dgpu|igpu|cpu|cpu:N` (defaults to `auto` = DirectML dGPU).

## Performance

Measured on **NVIDIA GeForce GTX 1650** (Just Dance 2015, "Happy", 200 s native run):

| Metric | Measured Result |
| --- | --- |
| **Render cadence** | **60 Hz** (`58–61 swaps/s`, `SwapPacer` vblank-locked) |
| **Song video (VP8)** | **25.0 fps** native (`72–78 k_8 planes/s`) |
| **BlazePose inference (GTX 1650)** | **8.4 ms/frame** steady-state (`5.7 ms` detect, `8.3 ms` landmarks) |
| **GPU wait / VRAM OOMs** | **6.1 ms** total over 200 s (**0 OOMs**, 256 MiB LRU texture cache) |
| **Native x86-64 coverage** | **56,317 functions** (**99.64%** native Cranelift IR) |

## Workspace architecture (11 crates)

| Crate | Responsibility |
| --- | --- |
| `crates/kinect` | Webcam → `NUI_SKELETON_FRAME` (20 big-endian joints) with BlazePose DirectML, stillness damper, 320×240 depth silhouette, and `kinect-view` |
| `crates/xex` | XEX2 reader, AES-128-CBC decryption, basic decompression, PowerPC PE validation, and imports |
| `crates/iso` | Streaming XDVDFS reader for XGD1/XGD2/XGD3/XISO images |
| `crates/ppc` | Full Xenon PowerPC decoder (integer, FPU, AltiVec, VMX128), `.pdata`/switch/pointer analysis, and NUI/ST locator |
| `crates/cpu` | C-ABI `CpuContext`, 4 GiB big-endian `VirtualAlloc` address space, lock-free `commit`/`physical_to_virtual`, and reference interpreter |
| `crates/recomp` | Static PowerPC → x86-64 COFF `.obj` recompiler using Cranelift with 128-bit VMX128 SIMD and `XENRUST_FUNC_TABLE` |
| `crates/gpu` | PM4 command processor, Xenos microcode → WGSL translator, 10 MiB EDRAM, `wgpu` renderer (2D/3D/cube + depth resolves), and `SurfacePresenter` |
| `crates/audio` | XAudio2 driver over `cpal` (WASAPI), XMA2 context manager (runtime FFmpeg DLL), and video frame pipeline |
| `crates/input` | Native Windows XInput + big-endian keyboard fallback |
| `crates/kernel` | `xboxkrnl.exe` (207 ordinals), `xam.xex` (181 ordinals), native OS threads, sharded critical sections, bucketed `Dispatcher`, VFS ISO/IPK/saves, and NUI hooks |
| `crates/runner` | `xenrust` CLI (`analyze`, `recompile`, `link`, `run [--window] [--webcam]`, `boot`, `disasm`) |

## License & Acknowledgments

- Xbox 360 system behavior references [Xenia](https://github.com/xenia-project/xenia) (BSD 3-Clause), in particular `xenia-kinect2`.
- Static recompilation architecture inspired by [bloodborne_pc](https://github.com/deadinside28/bloodborne_pc).
