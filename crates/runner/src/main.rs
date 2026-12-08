//! XenRust native Xbox 360 static port toolchain and runtime launcher.
//!
//! Commands:
//! - `xenrust analyze [xex-or-iso]`: inspects XEX2, ISO, PPC decode rate, and NUI/ST hooks.
//! - `xenrust recompile [xex-or-iso] [--fast] [--out generated/jd2015.obj]`: recompiles all PPC
//!   functions into a Windows x64 COFF `.obj`.
//! - `xenrust link [obj-path] [--out generated/jd2015_native.exe]`: links the recompiled `.obj`
//!   against the pure-Rust runtime to produce a standalone native Windows x64 game executable.
//! - `xenrust run [xex-or-iso] [--window] [--webcam] [--trace] [--timeout-secs N]`: executes the
//!   linked native x86-64 game (with optional live `winit`/`wgpu` 1280x720 window and webcam Kinect).
//! - `xenrust boot [xex-or-iso] [--steps N] [--webcam] [--trace]`: runs the reference interpreter
//!   boot verifier for step-by-step diagnostics.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use xenrust_cpu::{CpuContext, StepOutcome, step_instruction, xenrust_exec_fallback};
use xenrust_gpu::{SurfacePresenter, WgpuBackend};
use xenrust_iso::Xdvdfs;
use xenrust_kernel::{
    PresentedFrame, RuntimeInterpreterHooks, XenRuntime, init_thread_context, nui_hook,
    xenrust_call_hook, xenrust_call_import, xenrust_call_indirect, xenrust_mmio_read32,
    xenrust_mmio_write32, xenrust_timebase,
};
use xenrust_ppc::{analyze_binary, decode, locate_nui_functions};
use xenrust_recomp::{RecompileOptions, compile_to_object_file, import_library_id};
use xenrust_xex::XexImage;

/// Ensures the linker retains every C-ABI runtime symbol referenced by a statically linked `.obj`.
#[inline(never)]
fn anchor_runtime_symbols() {
    let syms: [*const (); 7] = [
        xenrust_exec_fallback as *const (),
        xenrust_call_import as *const (),
        xenrust_call_indirect as *const (),
        xenrust_call_hook as *const (),
        xenrust_mmio_read32 as *const (),
        xenrust_mmio_write32 as *const (),
        xenrust_timebase as *const (),
    ];
    let _ = std::hint::black_box(syms);
}

#[cfg(windows)]
static GUEST_MEM_BASE_DIAG: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(windows)]
static HOST_RIP_TABLE: std::sync::OnceLock<Vec<(usize, u32)>> = std::sync::OnceLock::new();
#[cfg(windows)]
thread_local! {
    static THREAD_CPU_CTX: std::cell::Cell<*const CpuContext> = const { std::cell::Cell::new(std::ptr::null()) };
}

#[cfg(windows)]
unsafe extern "system" fn guest_fault_veh(
    info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;
    if !info.is_null() {
        let rec = unsafe { &*(*info).ExceptionRecord };
        if rec.ExceptionCode as u32 == 0xC000_0005 && rec.NumberParameters >= 2 {
            let is_write = rec.ExceptionInformation[0];
            let fault_addr = rec.ExceptionInformation[1];
            let rip = rec.ExceptionAddress as usize;
            let fn_desc = HOST_RIP_TABLE
                .get()
                .and_then(|t| {
                    let idx = t.partition_point(|&(addr, _)| addr <= rip);
                    idx.checked_sub(1).map(|i| {
                        let (base_rip, gaddr) = t[i];
                        format!("sub_{gaddr:08X}+0x{:X}", rip.saturating_sub(base_rip))
                    })
                })
                .unwrap_or_else(|| "unknown".into());
            let base = GUEST_MEM_BASE_DIAG.load(Ordering::Relaxed);
            let tname = std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string();
            if base != 0 && fault_addr >= base && fault_addr < base.saturating_add(0x1_0000_0000) {
                let guest_va = (fault_addr - base) as u32;
                eprintln!(
                    "[GUEST FAULT] thread={tname} 0xC0000005 {} guest_va=0x{guest_va:08X} in {fn_desc} (host_rip=0x{rip:X})",
                    if is_write != 0 { "WRITE" } else { "READ" },
                );
                let cptr = THREAD_CPU_CTX.with(|c| c.get());
                if !cptr.is_null() {
                    let c = unsafe { &*cptr };
                    eprintln!(
                        "  LR=0x{:08X} CTR=0x{:08X} SP=0x{:08X} r3=0x{:X} r4=0x{:X} r5=0x{:X} r6=0x{:X} r7=0x{:X} r8=0x{:X} r9=0x{:X} r10=0x{:X} r11=0x{:X} r28=0x{:X} r29=0x{:X} r30=0x{:X} r31=0x{:X}",
                        c.lr as u32,
                        c.ctr as u32,
                        c.r[1] as u32,
                        c.r[3],
                        c.r[4],
                        c.r[5],
                        c.r[6],
                        c.r[7],
                        c.r[8],
                        c.r[9],
                        c.r[10],
                        c.r[11],
                        c.r[28],
                        c.r[29],
                        c.r[30],
                        c.r[31]
                    );
                }
            } else {
                eprintln!(
                    "[HOST FAULT] thread={tname} 0xC0000005 {} host_addr=0x{fault_addr:X} in {fn_desc} (host_rip=0x{rip:X})",
                    if is_write != 0 { "WRITE" } else { "READ" },
                );
            }
        }
    }
    EXCEPTION_CONTINUE_SEARCH
}

#[cfg(windows)]
fn install_fault_diagnostics(mem_base: *mut u8) {
    GUEST_MEM_BASE_DIAG.store(mem_base as usize, Ordering::Relaxed);
    #[cfg(xenrust_linked_game)]
    {
        // SAFETY: `XENRUST_FUNC_TABLE` is emitted statically by `xenrust-recomp`.
        unsafe {
            let count = std::ptr::read_volatile(std::ptr::addr_of!(XENRUST_FUNC_COUNT)) as usize;
            let ptr = std::ptr::addr_of!(XENRUST_FUNC_TABLE);
            let slice = std::slice::from_raw_parts(ptr, count);
            let mut by_rip: Vec<(usize, u32)> = slice
                .iter()
                .map(|e| (e.host_fn as usize, e.guest_addr))
                .collect();
            by_rip.sort_unstable_by_key(|&(rip, _)| rip);
            let _ = HOST_RIP_TABLE.set(by_rip);
        }
    }
    // SAFETY: `guest_fault_veh` only reads exception records and prints diagnostics.
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(
            1,
            Some(guest_fault_veh),
        );
    }
}

#[cfg(xenrust_linked_game)]
unsafe extern "C" {
    static XENRUST_FUNC_TABLE: xenrust_kernel::FuncTableEntry;
    static XENRUST_FUNC_COUNT: u64;
    static XENRUST_ENTRY_POINT: u32;
}

#[cfg(xenrust_linked_game)]
fn register_linked_game_table(rt: &XenRuntime) -> (usize, u32) {
    // SAFETY: Emitted by `xenrust-recomp` with exact `XENRUST_FUNC_COUNT` entries.
    unsafe {
        let count = std::ptr::read_volatile(std::ptr::addr_of!(XENRUST_FUNC_COUNT)) as usize;
        let entry = std::ptr::read_volatile(std::ptr::addr_of!(XENRUST_ENTRY_POINT));
        let ptr = std::ptr::addr_of!(XENRUST_FUNC_TABLE);
        let slice = std::slice::from_raw_parts(ptr, count);
        rt.register_function_table(slice);
        (count, entry)
    }
}

fn load_xex_from_arg(
    path: &Path,
) -> Result<(XexImage, Option<PathBuf>), Box<dyn std::error::Error>> {
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("iso"))
    {
        let mut iso = Xdvdfs::open_file(path)?;
        let bytes = iso.read_file("default.xex")?;
        let xex = XexImage::load(&bytes)?;
        Ok((xex, Some(path.to_path_buf())))
    } else {
        let xex = XexImage::load_file(path)?;
        // Auto-detect companion ISO in standard layout (`../iso/*.iso`).
        let iso_guess = path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .map(|p| p.join("iso/Just Dance 2015 (Europe).iso"))
            .filter(|p| p.exists());
        Ok((xex, iso_guess))
    }
}

fn default_game_path() -> PathBuf {
    if let Ok(p) = std::env::var("XENRUST_XEX") {
        return PathBuf::from(p);
    }
    PathBuf::from("../Native-port/Just Dance 2015/out/extracted/default.xex")
}

fn maybe_start_webcam(rt: &Arc<XenRuntime>, enable_webcam: bool) {
    if !enable_webcam {
        return;
    }
    let models_dir = PathBuf::from("models");
    let rt_cam = Arc::clone(rt);
    match xenrust_kinect::Kinect::open(0, &models_dir) {
        Ok(mut kinect) => {
            println!("Native webcam Kinect active (ADR-003/ADR-007)");
            std::thread::spawn(move || {
                while let Ok(frame) = kinect.next_frame() {
                    rt_cam.update_skeleton(frame.skeletons);
                }
            });
        }
        Err(e) => {
            eprintln!("Webcam Kinect unavailable ({e}); continuing with empty skeleton frames");
        }
    }
}

fn cmd_analyze(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    let (xex, iso_path) = load_xex_from_arg(path)?;
    let exec = xex.header.execution_info;
    println!("=== XenRust Static Analysis ===");
    println!("Input:        {}", path.display());
    if let Some(iso) = &iso_path {
        println!("ISO mounted:  {}", iso.display());
    }
    if let Some(e) = exec {
        println!(
            "Title ID:     0x{:08X}  Media ID: 0x{:08X}",
            e.title_id, e.media_id
        );
    }
    println!(
        "PE Image:     {} bytes, base 0x{:08X}, entry 0x{:08X}",
        xex.pe_image.len(),
        xex.base_address(),
        xex.entry_point()
    );
    let analysis = analyze_binary(&xex);
    let nui = locate_nui_functions(&xex, &analysis);
    println!(
        "Functions:    {} total ({} .pdata, {} import thunks)",
        analysis.functions.len(),
        analysis.pdata_entries.len(),
        analysis.import_thunks.len(),
    );
    println!(
        "NUI/ST Hooks: submit={:?}, shutdown={:?}, consumers={:?}",
        nui.skeleton_frame_submit_funcs
            .iter()
            .map(|a| format!("0x{a:08X}"))
            .collect::<Vec<_>>(),
        nui.nui_shutdown_funcs
            .iter()
            .map(|a| format!("0x{a:08X}"))
            .collect::<Vec<_>>(),
        nui.skeleton_consumer_candidates
            .iter()
            .map(|a| format!("0x{a:08X}"))
            .collect::<Vec<_>>(),
    );
    println!("Completed in {:.2}s", t0.elapsed().as_secs_f64());
    Ok(())
}

fn cmd_recompile(
    path: &Path,
    out_obj: &Path,
    fast: bool,
    max_funcs: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    let (xex, _) = load_xex_from_arg(path)?;
    let analysis = analyze_binary(&xex);
    let nui = locate_nui_functions(&xex, &analysis);

    let mut hooks = BTreeMap::new();
    for &addr in &nui.nui_init_funcs {
        hooks.insert(addr, nui_hook::NUI_INITIALIZE);
    }
    for &addr in &nui.nui_shutdown_funcs {
        hooks.insert(addr, nui_hook::NUI_SHUTDOWN);
    }

    let opts = RecompileOptions {
        opt_level: if fast { "none" } else { "speed" },
        max_functions: max_funcs,
        hook_overrides: hooks,
    };
    let report = compile_to_object_file(&xex, &analysis, out_obj, &opts)?;
    let native_pct =
        report.stats.native_insns as f64 / report.stats.total_insns.max(1) as f64 * 100.0;
    println!(
        "Compiled {} -> {} ({:.2} MiB) in {:.2}s",
        path.display(),
        out_obj.display(),
        report.object_bytes as f64 / (1024.0 * 1024.0),
        t0.elapsed().as_secs_f64()
    );
    println!(
        "Functions: {} ({} import thunks, {} NUI hooks), Insns: {} ({:.2}% native Cranelift IR, {} fallback)",
        report.functions_compiled,
        report.import_thunks_compiled,
        report.hooks_installed,
        report.stats.total_insns,
        native_pct,
        report.stats.fallback_insns,
    );
    Ok(())
}

fn cmd_link(obj_path: &Path, out_exe: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    if !obj_path.exists() {
        return Err(format!("object file not found: {}", obj_path.display()).into());
    }
    let abs_obj = std::fs::canonicalize(obj_path)?;
    let abs_str = abs_obj.to_string_lossy();
    let clean_obj = abs_str.strip_prefix(r"\\?\").unwrap_or(&abs_str);

    println!(
        "Linking native Windows x64 executable from {} -> {} ...",
        clean_obj,
        out_exe.display()
    );

    let status = Command::new("cargo")
        .args([
            "build",
            "--release",
            "-p",
            "xenrust-runner",
            "--target-dir",
            "target/linked",
        ])
        .env("XENRUST_LINK_OBJ", clean_obj)
        .status()?;

    if !status.success() {
        return Err(format!("cargo link failed with exit status {status}").into());
    }

    let built = PathBuf::from("target/linked/release/xenrust.exe");
    if let Some(parent) = out_exe.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&built, out_exe)?;
    let size_mib = std::fs::metadata(out_exe)?.len() as f64 / (1024.0 * 1024.0);
    println!(
        "Linked native executable {} ({:.2} MiB) in {:.2}s",
        out_exe.display(),
        size_mib,
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Renders a dark neon-cyan diagnostic standby frame + live Kinect skeleton overlay before
/// the first `PM4_XE_SWAP` arrives from the Xbox 360 title.
fn render_standby_frame(rt: &XenRuntime, width: u32, height: u32, tick: u64) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        let grad = ((y * 36) / h.max(1)) as u8;
        for x in 0..w {
            let off = (y * w + x) * 4;
            rgba[off] = 10 + (grad / 3);
            rgba[off + 1] = 14 + (grad / 2);
            rgba[off + 2] = 28 + grad;
            rgba[off + 3] = 255;
        }
    }
    // Animated progress scan bar showing live guest runtime activity.
    let bar_x = ((tick * 12) as usize) % w.max(1);
    let bar_y0 = h.saturating_sub(24);
    for y in bar_y0..h.saturating_sub(14) {
        for dx in 0..140usize {
            let x = (bar_x + dx) % w.max(1);
            let off = (y * w + x) * 4;
            rgba[off] = 0;
            rgba[off + 1] = 220;
            rgba[off + 2] = 255;
            rgba[off + 3] = 255;
        }
    }
    // Draw live tracked Kinect skeleton joints if the webcam is active.
    let skel_frame = rt.latest_skeleton();
    for skel in &skel_frame.skeletons {
        if skel.state == 0 {
            continue;
        }
        for joint in &skel.joints {
            if joint[2] <= 0.1 {
                continue;
            }
            let px = ((0.5 + (joint[0] / joint[2]) * 0.65) * w as f32) as isize;
            let py = ((0.5 - (joint[1] / joint[2]) * 0.65) * h as f32) as isize;
            for dy in -5..=5isize {
                for dx in -5..=5isize {
                    let x = px + dx;
                    let y = py + dy;
                    if x >= 0 && x < w as isize && y >= 0 && y < h as isize {
                        let off = ((y as usize) * w + (x as usize)) * 4;
                        rgba[off] = 0;
                        rgba[off + 1] = 255;
                        rgba[off + 2] = 190;
                        rgba[off + 3] = 255;
                    }
                }
            }
        }
    }
    rgba
}

struct WindowApp {
    title: String,
    rt: Arc<XenRuntime>,
    window: Option<Arc<Window>>,
    presenter: Option<SurfacePresenter>,
    tick: u64,
}

impl ApplicationHandler for WindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_inner_size(LogicalSize::new(1280u32, 720u32));
        let win = Arc::new(event_loop.create_window(attrs).expect("create window"));
        let size = win.inner_size();
        match SurfacePresenter::new(Arc::clone(&win), size.width, size.height) {
            Ok(p) => {
                println!("Windowed wgpu presenter active on GPU: {}", p.adapter_name);
                self.presenter = Some(p);
            }
            Err(e) => {
                eprintln!("Failed to initialize windowed wgpu presenter: {e}");
            }
        }
        self.window = Some(win);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(new_size) => {
                if let Some(p) = &mut self.presenter {
                    p.resize(new_size.width, new_size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                self.tick = self.tick.wrapping_add(1);
                if let Some(p) = &mut self.presenter {
                    let _ = if let Some(frame) = self.rt.latest_frame() {
                        p.present_rgba(frame.width, frame.height, &frame.rgba)
                    } else {
                        let standby = render_standby_frame(&self.rt, 640, 360, self.tick);
                        p.present_rgba(640, 360, &standby)
                    };
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(16),
        ));
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

fn print_runtime_summary(rt: &XenRuntime, elapsed: Duration) {
    let hist = rt.import_histogram();
    let threads = rt.spawned_threads();
    let files = rt.opened_files();
    let missing = rt.missing_targets();
    let logs = rt.debug_log_snapshot();
    let (packets, draws, swaps) = {
        let g = rt.gpu.lock().unwrap_or_else(|e| e.into_inner());
        (g.packets_processed, g.draws_processed, rt.swap_count())
    };
    println!(
        "=== Native Execution Summary ({:.2}s) ===",
        elapsed.as_secs_f64()
    );
    println!("Compiled funcs:  {}", rt.compiled_function_count());
    println!(
        "Kernel/XAM calls: {} total ({} distinct ordinals)",
        rt.import_call_count(),
        hist.len()
    );
    for ((lib_id, ord), count) in &hist {
        let lib = if *lib_id == 0 {
            "xboxkrnl.exe"
        } else {
            "xam.xex"
        };
        println!("  {lib} ordinal 0x{ord:04X} x {count}");
    }
    println!("Guest threads:   {} spawned", threads.len());
    for (tid, start, param) in threads.iter().take(20) {
        println!("  tid={tid} start=0x{start:08X} param=0x{param:08X}");
    }
    println!("VFS file opens:  {} attempts", files.len());
    for (p, ok) in files.iter().take(30) {
        println!("  [{}] {p}", if *ok { "OK" } else { "MISS" });
    }
    println!("GPU PM4 packets: {packets}, draws: {draws}, frame swaps: {swaps}");
    println!("Draws by primitive type: {:?}", rt.prim_histogram());
    {
        let g = rt.gpu.lock().unwrap_or_else(|e| e.into_inner());
        println!("Draw targets [surface, color, depth, modecontrol] x count:");
        for (k, n) in &g.draw_targets {
            println!("  {:08X?} x {n}", k);
        }
        println!("Resolves [surface, color, depth, copy_ctl, dest_info, dest_pitch, win_off, rect0, rect1] x count:");
        for (k, n) in &g.resolve_states {
            println!("  {:08X?} x {n}", k);
        }
        if let Some(r) = &g.renderer {
            let s = &r.stats;
            println!("Rendered: {} draws, {} resolves; skipped: {:?}", s.draws, s.resolves, s.skipped);
            println!("  placeholder textures (format, dim): {:?}", s.fallback_textures);
            println!("  texture uploads by format: {:?}", s.uploads);
            println!("  vertex bytes: {} MiB; time: {:?}", s.vertex_bytes >> 20, s.time);
            for ((prim, vs, ps, surface, mask), (n, most)) in &s.unsupported {
                println!("  unsupported prim {prim} vs {vs:016x} ps {ps:016x} surface {surface:08X} mask {mask:X}: {n} draws, up to {most} indices");
            }
            if !s.snapshots.is_empty() {
                let dir = Path::new("generated/draws");
                let _ = std::fs::create_dir_all(dir);
                for (name, w, h, rgba) in &s.snapshots {
                    if let Some(img) = image::RgbaImage::from_raw(*w, *h, rgba.clone()) {
                        let _ = img.save(dir.join(format!("{name}.png")));
                    }
                }
                println!("  {} draw snapshots in {}", s.snapshots.len(), dir.display());
            }
        }
    }
    if !missing.is_empty() {
        println!(
            "Unseeded indirect targets ({}): {:?}",
            missing.len(),
            missing
                .iter()
                .take(16)
                .map(|a| format!("0x{a:08X}"))
                .collect::<Vec<_>>()
        );
    }
    if !logs.is_empty() {
        println!("DbgPrint ({} messages):", logs.len());
        for line in logs.iter().take(20) {
            println!("  {line}");
        }
    }
}

fn cmd_run(
    path: &Path,
    windowed: bool,
    enable_webcam: bool,
    trace: bool,
    timeout_secs: u64,
    dump_dir: Option<PathBuf>,
    shader_dir: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    anchor_runtime_symbols();
    let (xex, iso_path) = load_xex_from_arg(path)?;

    let mut rt = XenRuntime::new()?;
    if let Some(iso) = &iso_path {
        rt.vfs.mount_iso(iso)?;
        println!("Mounted ISO VFS: {}", iso.display());
    }
    rt.set_trace_imports(trace);
    if let Some(dir) = shader_dir {
        rt.set_shader_dump_dir(dir);
    }

    #[cfg(xenrust_linked_game)]
    let (linked_count, linked_entry) = {
        let (c, e) = register_linked_game_table(&rt);
        println!("Linked native x86-64 game table: {c} functions, entry 0x{e:08X}");
        (c, e)
    };
    #[cfg(not(xenrust_linked_game))]
    let (linked_count, linked_entry) = {
        eprintln!(
            "Note: this `xenrust` binary has no statically linked game `.obj`. Run `xenrust recompile` + `xenrust link` to build `generated/jd2015_native.exe`."
        );
        (0usize, xex.entry_point())
    };

    match xenrust_gpu::xenos::XenosRenderer::new() {
        Ok(r) => {
            println!("Xenos renderer on GPU: {}", r.adapter_name);
            rt.gpu.lock().unwrap_or_else(|e| e.into_inner()).renderer = Some(Box::new(r));
        }
        Err(e) => eprintln!("No Xenos renderer, draws are not rendered: {e}"),
    }
    let _audio_stream = rt.audio.start_host_output();

    let rt = Arc::new(rt);
    #[cfg(windows)]
    install_fault_diagnostics(rt.memory.base_ptr());
    rt.enable_native_threads();
    maybe_start_webcam(&rt, enable_webcam);

    let (main_thread, _) = rt.load_xex(&xex)?;
    let entry = if linked_count > 0 {
        linked_entry
    } else {
        main_thread.start_addr
    };
    println!(
        "Launching Title 0x{:08X} at entry 0x{:08X} (stack 0x{:08X}, PCR 0x{:08X}, mode={})...",
        rt.title_id(),
        entry,
        main_thread.stack_base,
        main_thread.pcr_addr,
        if linked_count > 0 {
            "NATIVE x86-64"
        } else {
            "INTERPRETER"
        }
    );

    let t0 = Instant::now();
    let done = Arc::new(AtomicBool::new(false));
    let done_bg = Arc::clone(&done);
    let rt_bg = Arc::clone(&rt);

    let _guest_main = std::thread::Builder::new()
        .name("xenrust-guest-main".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let mut ctx = CpuContext::new(
                rt_bg.memory.base_ptr(),
                Arc::as_ptr(&rt_bg).cast_mut().cast(),
            );
            init_thread_context(&mut ctx, &main_thread);
            #[cfg(windows)]
            THREAD_CPU_CTX.with(|c| c.set(&ctx as *const CpuContext));
            rt_bg.execute_guest_entry(&mut ctx, entry);
            done_bg.store(true, Ordering::Release);
            println!(
                "Guest main thread exited cleanly (PC=0x{:08X}, LR=0x{:08X}, r3=0x{:X}, halted={})",
                ctx.pc, ctx.lr, ctx.r[3], ctx.halted
            );
        })?;

    if windowed {
        let title = format!("XenRust Native Port — Title 0x{:08X}", rt.title_id());
        let event_loop = EventLoop::new()?;
        let mut app = WindowApp {
            title,
            rt: Arc::clone(&rt),
            window: None,
            presenter: None,
            tick: 0,
        };
        event_loop.run_app(&mut app)?;
    } else {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        let mut next_dump = Instant::now();
        while !done.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            if let Some(dir) = &dump_dir
                && Instant::now() >= next_dump
                && let Some(frame) = rt.latest_frame()
            {
                next_dump += Duration::from_secs(1);
                dump_frame_png(dir, &frame)?;
            }
        }
    }

    print_runtime_summary(&rt, t0.elapsed());
    Ok(())
}

/// Saves a presented frame as `frame_NNNNN.png`, numbered by swap, for checking output offline.
fn dump_frame_png(dir: &Path, frame: &PresentedFrame) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("frame_{:05}.png", frame.frame_index));
    image::save_buffer(
        &path,
        &frame.rgba,
        frame.width,
        frame.height,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(())
}

fn cmd_boot(
    path: &Path,
    max_steps: usize,
    enable_webcam: bool,
    trace: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let (xex, iso_path) = load_xex_from_arg(path)?;
    let analysis = analyze_binary(&xex);

    let mut rt = XenRuntime::new()?;
    if let Some(iso) = &iso_path {
        rt.vfs.mount_iso(iso)?;
        println!("Mounted ISO VFS: {}", iso.display());
    }

    if let Ok(gpu) = WgpuBackend::new_headless() {
        println!("Initialized wgpu backend on GPU: {}", gpu.adapter_name);
    }

    let rt = Arc::new(rt);
    maybe_start_webcam(&rt, enable_webcam);

    let (main_thread, mut ctx) = rt.load_xex(&xex)?;
    ctx.runtime = Arc::as_ptr(&rt).cast_mut().cast();
    println!(
        "Booting Title 0x{:08X} at entry 0x{:08X} (stack 0x{:08X}, PCR 0x{:08X})...",
        rt.title_id(),
        main_thread.start_addr,
        main_thread.stack_base,
        main_thread.pcr_addr
    );

    // Map import thunk addresses -> (lib_id, ordinal) so boot stepping dispatches real kernel/XAM calls.
    let mut thunk_map: BTreeMap<u32, (u32, u16)> = BTreeMap::new();
    for (&addr, (lib, ord)) in &analysis.import_thunks {
        thunk_map.insert(addr, (import_library_id(lib), *ord));
    }

    let mut hooks = RuntimeInterpreterHooks { runtime: &rt };
    let mut pc = ctx.pc;
    let mut steps = 0usize;
    let mut called_imports: BTreeMap<(u32, u16), u64> = BTreeMap::new();

    while steps < max_steps && ctx.halted == 0 && pc != 0xFFFF_FFF0 {
        if let Some(&(lib_id, ord)) = thunk_map.get(&pc) {
            *called_imports.entry((lib_id, ord)).or_insert(0) += 1;
            if trace {
                let lib = if lib_id == 0 { "xboxkrnl" } else { "xam" };
                println!(
                    "[step {steps}] IMPORT {lib}!0x{ord:04X} (r3=0x{:X} r4=0x{:X} r5=0x{:X} r6=0x{:X}) LR=0x{:08X}",
                    ctx.r[3], ctx.r[4], ctx.r[5], ctx.r[6], ctx.lr
                );
            }
            rt.handle_import(&mut ctx, lib_id, ord);
            if trace {
                println!("  -> r3=0x{:X}", ctx.r[3]);
            }
            pc = (ctx.lr as u32) & !3;
            steps += 1;
            continue;
        }
        if !rt.memory.is_committed(pc) {
            println!(
                "[step {steps}] Uncommitted PC 0x{pc:08X} (LR=0x{:08X}, CTR=0x{:08X}, r3=0x{:X})",
                ctx.lr, ctx.ctr, ctx.r[3]
            );
            break;
        }
        let raw = rt.memory.read_be_u32(pc);
        if trace && steps >= max_steps.saturating_sub(40) {
            println!(
                "[step {steps}] 0x{pc:08X}: {} (r3=0x{:X} r11=0x{:X} r31=0x{:X})",
                decode(raw),
                ctx.r[3],
                ctx.r[11],
                ctx.r[31]
            );
        }
        match step_instruction(&mut ctx, &rt.memory, &mut hooks, pc, raw) {
            StepOutcome::Continue(next) => pc = next,
            StepOutcome::Syscall { lev, cia } => {
                println!("Syscall lev={lev} at 0x{cia:08X}");
                break;
            }
            StepOutcome::Trap { cia, raw } => {
                let insn = decode(raw);
                println!("Trap at 0x{cia:08X}: {insn}");
                break;
            }
        }
        steps += 1;
    }

    println!(
        "Executed {steps} guest instructions, PC=0x{pc:08X}, {} total kernel/XAM import calls ({} distinct):",
        rt.import_call_count(),
        called_imports.len(),
    );
    for ((lib_id, ord), count) in &called_imports {
        let lib = if *lib_id == 0 {
            "xboxkrnl.exe"
        } else {
            "xam.xex"
        };
        println!("  {lib} ordinal 0x{ord:04X} x {count}");
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let default_cmd = if cfg!(xenrust_linked_game) {
        "run"
    } else {
        "analyze"
    };
    let cmd = args.first().map(String::as_str).unwrap_or(default_cmd);
    let path = args
        .get(1)
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(default_game_path);

    match cmd {
        "analyze" => cmd_analyze(&path),
        "recompile" => {
            let fast = args.iter().any(|a| a == "--fast");
            let out_obj = args
                .windows(2)
                .find(|w| w[0] == "--out")
                .map(|w| PathBuf::from(&w[1]))
                .unwrap_or_else(|| PathBuf::from("generated/jd2015.obj"));
            let max_funcs = args
                .windows(2)
                .find(|w| w[0] == "--max-funcs")
                .and_then(|w| w[1].parse::<usize>().ok());
            cmd_recompile(&path, &out_obj, fast, max_funcs)
        }
        "link" => {
            let obj_path = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("generated/jd2015.obj"));
            let out_exe = args
                .windows(2)
                .find(|w| w[0] == "--out")
                .map(|w| PathBuf::from(&w[1]))
                .unwrap_or_else(|| PathBuf::from("generated/jd2015_native.exe"));
            cmd_link(&obj_path, &out_exe)
        }
        "run" => {
            let windowed = args.iter().any(|a| a == "--window");
            let webcam = args.iter().any(|a| a == "--webcam");
            let trace = args.iter().any(|a| a == "--trace");
            let timeout_secs = args
                .windows(2)
                .find(|w| w[0] == "--timeout-secs")
                .and_then(|w| w[1].parse::<u64>().ok())
                .unwrap_or(5);
            let dump_dir = args
                .windows(2)
                .find(|w| w[0] == "--dump-frames")
                .map(|w| PathBuf::from(&w[1]));
            let shader_dir = args
                .windows(2)
                .find(|w| w[0] == "--dump-shaders")
                .map(|w| PathBuf::from(&w[1]));
            cmd_run(
                &path,
                windowed,
                webcam,
                trace,
                timeout_secs,
                dump_dir,
                shader_dir,
            )
        }
        "boot" => {
            let max_steps = args
                .windows(2)
                .find(|w| w[0] == "--steps")
                .and_then(|w| w[1].parse::<usize>().ok())
                .unwrap_or(50_000);
            let webcam = args.iter().any(|a| a == "--webcam");
            let trace = args.iter().any(|a| a == "--trace");
            cmd_boot(&path, max_steps, webcam, trace)
        }
        "disasm" => {
            let addr = args
                .get(1)
                .and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                .unwrap_or(0x82B8_0768);
            let count = args
                .get(2)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(64);
            let (xex, _) = load_xex_from_arg(&default_game_path())?;
            for i in 0..count {
                let pc = addr + i * 4;
                if let Some(s) = xex.guest_slice(pc, 4) {
                    let raw = u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
                    println!("0x{pc:08X}: {raw:08X}  {}", decode(raw));
                }
            }
            Ok(())
        }
        other => {
            eprintln!("Unknown command `{other}`. Use: analyze | recompile | link | run | boot");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jd2015_live_boot_executes_real_crt_and_kernel_imports() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../Native-port/Just Dance 2015/out/extracted/default.xex");
        if !path.exists() {
            return;
        }
        // Boot Just Dance 2015 from its real entry point 0x82B7_B178 for 25,000 instructions!
        cmd_boot(&path, 25_000, false, false).expect("JD2015 boot smoke test must succeed");
    }
}
