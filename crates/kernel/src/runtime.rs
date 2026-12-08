use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use xenrust_audio::AudioSystem;
use xenrust_cpu::{CpuContext, GuestMemory, InterpreterHooks, MemoryError};
use xenrust_gpu::{CommandProcessor, Edram};
use xenrust_input::InputSystem;
use xenrust_kinect::frame::SkeletonFrame;
use xenrust_xex::{ImportKind, TlsInfo, XexImage};

use crate::objects::{
    HandleTable, KernelEvent, KernelFile, KernelMutant, KernelObject, KernelSemaphore,
    KernelThread, init_thread_context, setup_guest_thread, status,
};
use crate::vfs::VirtualFs;
use crate::xam::{dispatch_nui_hook, dispatch_xam};
use crate::xboxkrnl::dispatch_xboxkrnl;

/// Function signature of every Cranelift-recompiled Xbox 360 function.
pub type RecompiledFn = unsafe extern "C" fn(*mut CpuContext);

/// Entry in the static `XENRUST_FUNC_TABLE` emitted by `xenrust-recomp`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FuncTableEntry {
    pub guest_addr: u32,
    pub _pad: u32,
    pub host_fn: RecompiledFn,
}

/// Complete native runtime hosting a recompiled Xbox 360 title on Windows x64.
pub struct XenRuntime {
    pub memory: GuestMemory,
    pub vfs: VirtualFs,
    pub gpu: Mutex<CommandProcessor>,
    pub edram: Mutex<Edram>,
    pub audio: AudioSystem,
    pub input: Mutex<InputSystem>,
    handles: Mutex<HandleTable>,
    tls_bitmap: Mutex<Vec<bool>>,
    next_tid: AtomicU32,
    start_time: Instant,
    nui_streaming: AtomicBool,
    latest_skeleton: Mutex<SkeletonFrame>,
    title_id: AtomicU32,
    game_region: AtomicU32,
    main_module_handle: AtomicU32,
    execution_id_addr: AtomicU32,
    tls_info: Mutex<Option<TlsInfo>>,
    sections: Mutex<BTreeMap<String, (u32, u32)>>,
    xex_header_fields: Mutex<BTreeMap<u32, u32>>,
    func_table: Mutex<BTreeMap<u32, RecompiledFn>>,
    debug_log: Mutex<Vec<String>>,
    unhandled_imports: Mutex<Vec<(String, u16)>>,
    missing_targets: Mutex<Vec<u32>>,
    spawned_threads: Mutex<Vec<(u32, u32, u32)>>,
    import_call_count: AtomicU64,
}

impl XenRuntime {
    pub fn new() -> Result<Self, MemoryError> {
        let memory = GuestMemory::new()?;
        Ok(Self {
            memory,
            vfs: VirtualFs::new(),
            gpu: Mutex::new(CommandProcessor::new()),
            edram: Mutex::new(Edram::new()),
            audio: AudioSystem::new(),
            input: Mutex::new(InputSystem::default()),
            handles: Mutex::new(HandleTable::new()),
            tls_bitmap: Mutex::new(vec![false; 256]),
            next_tid: AtomicU32::new(1),
            start_time: Instant::now(),
            nui_streaming: AtomicBool::new(false),
            latest_skeleton: Mutex::new(SkeletonFrame::default()),
            title_id: AtomicU32::new(0),
            game_region: AtomicU32::new(0x00FF_FFFF),
            main_module_handle: AtomicU32::new(0x8000_1000),
            execution_id_addr: AtomicU32::new(0),
            tls_info: Mutex::new(None),
            sections: Mutex::new(BTreeMap::new()),
            xex_header_fields: Mutex::new(BTreeMap::new()),
            func_table: Mutex::new(BTreeMap::new()),
            debug_log: Mutex::new(Vec::new()),
            unhandled_imports: Mutex::new(Vec::new()),
            missing_targets: Mutex::new(Vec::new()),
            spawned_threads: Mutex::new(Vec::new()),
            import_call_count: AtomicU64::new(0),
        })
    }

    /// Loads a parsed `XexImage` into guest memory, patches all kernel variable slots,
    /// prepares the HV header, and creates the main guest thread ready to enter `entry_point`.
    pub fn load_xex(&self, xex: &XexImage) -> Result<(KernelThread, CpuContext), MemoryError> {
        // 1. Copy decrypted PE image to its guest virtual base address (e.g. 0x8200_0000).
        let base = xex.base_address();
        self.memory.write_bytes(base, &xex.pe_image)?;

        // 2. Initialize HV / kernel info page at 0x8000_0000 (Xenia convention).
        self.memory.commit(0x8000_0000, 0x4_0000)?;
        self.memory.write_be_u32(0x8000_001C, 0x2A6E_3F38);

        // 3. Record metadata, PE sections, and execution ID struct in guest RAM.
        if let Some(exec) = xex.header.execution_info {
            self.title_id.store(exec.title_id, Ordering::Relaxed);
            let exec_va = self.memory.alloc_system(0x18, 16)?;
            self.memory.write_be_u32(exec_va, exec.media_id);
            self.memory.write_be_u32(exec_va + 4, exec.version.raw);
            self.memory.write_be_u32(exec_va + 8, exec.base_version.raw);
            self.memory.write_be_u32(exec_va + 12, exec.title_id);
            self.memory.write_u8(exec_va + 16, exec.platform);
            self.memory.write_u8(exec_va + 17, exec.executable_table);
            self.memory.write_u8(exec_va + 18, exec.disc_number);
            self.memory.write_u8(exec_va + 19, exec.disc_count);
            self.memory.write_be_u32(exec_va + 20, exec.savegame_id);
            self.execution_id_addr.store(exec_va, Ordering::Relaxed);
            let mut fields = self
                .xex_header_fields
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            fields.insert(xenrust_xex::opt_key::EXECUTION_INFO, exec_va);
        }
        self.game_region
            .store(xex.header.security_info.region, Ordering::Relaxed);
        *self.tls_info.lock().unwrap_or_else(|e| e.into_inner()) = xex.header.tls_info;

        {
            let mut secs = self.sections.lock().unwrap_or_else(|e| e.into_inner());
            secs.clear();
            for sec in &xex.pe_info.sections {
                secs.insert(sec.name.clone(), (sec.virtual_address, sec.virtual_size));
            }
        }

        // 4. Patch all imported kernel data variables (`type 0` records with no thunk).
        self.patch_kernel_variables(xex)?;

        // 5. Create main thread (`r1` stack, `r13` PCR/KTHREAD/TLS, `pc = entry_point`).
        let stack_size = xex.header.default_stack_size.unwrap_or(0x4_0000);
        let tid = self.alloc_thread_id();
        let main_thread = setup_guest_thread(
            &self.memory,
            tid,
            stack_size,
            xex.header.tls_info,
            xex.entry_point(),
            0,
            false,
        )?;
        let mut ctx = CpuContext::new(
            self.memory.base_ptr(),
            (self as *const XenRuntime).cast_mut().cast(),
        );
        init_thread_context(&mut ctx, &main_thread);
        Ok((main_thread, ctx))
    }

    fn patch_kernel_variables(&self, xex: &XexImage) -> Result<(), MemoryError> {
        let mut var_addrs: BTreeMap<u16, u32> = BTreeMap::new();

        // Allocate clean guest structs for the 13 xboxkrnl.exe data variables used by Xbox 360 titles.
        let hw_info = self.memory.alloc_system(0x20, 16)?;
        self.memory.write_be_u32(hw_info, 0x0000_0020); // Flags: 6-core retail Xenon
        self.memory.write_u8(hw_info + 4, 6); // NumberOfProcessors
        var_addrs.insert(0x0156, hw_info); // XboxHardwareInfo

        let krnl_ver = self.memory.alloc_system(0x10, 16)?;
        self.memory.write_be_u16(krnl_ver, 2);
        self.memory.write_be_u16(krnl_ver + 2, 0);
        self.memory.write_be_u16(krnl_ver + 4, 21256);
        self.memory.write_be_u16(krnl_ver + 6, 0);
        var_addrs.insert(0x0158, krnl_ver); // XboxKrnlVersion

        let ts_bundle = self.memory.alloc_system(0x20, 16)?;
        self.memory.write_be_u32(ts_bundle + 16, 1); // tick count
        var_addrs.insert(0x00AD, ts_bundle); // KeTimeStampBundle

        let gpu_mhz = self.memory.alloc_system(0x10, 16)?;
        self.memory.write_be_u32(gpu_mhz, 500);
        var_addrs.insert(0x01C0, gpu_mhz); // VdGpuClockInMHz

        let cmdline = self.memory.alloc_system(0x100, 16)?;
        let _ = self.memory.write_bytes(cmdline, b"default.xex\0");
        var_addrs.insert(0x01AE, cmdline); // ExLoadedCommandLine

        let mod_handle_slot = self.memory.alloc_system(0x10, 16)?;
        self.memory
            .write_be_u32(mod_handle_slot, self.main_module_handle());
        var_addrs.insert(0x0193, mod_handle_slot); // XexExecutableModuleHandle

        for ord in [0x000Eu16, 0x001B, 0x0059, 0x01BE, 0x01BF, 0x01C1, 0x0266] {
            let slot = self.memory.alloc_system(0x40, 16)?;
            var_addrs.insert(ord, slot);
        }

        for lib in &xex.import_libraries {
            if !lib.name.eq_ignore_ascii_case("xboxkrnl.exe") {
                continue;
            }
            for imp in &lib.imports {
                if imp.kind == ImportKind::Variable
                    && let Some(val_addr) = imp.value_address
                    && let Some(&target_va) = var_addrs.get(&imp.ordinal)
                {
                    self.memory.write_be_u32(val_addr, target_va);
                }
            }
        }
        Ok(())
    }

    /// Registers a static compiled function pointer table (`XENRUST_FUNC_TABLE`).
    pub fn register_function_table(&self, entries: &[FuncTableEntry]) {
        let mut table = self.func_table.lock().unwrap_or_else(|e| e.into_inner());
        for e in entries {
            table.insert(e.guest_addr, e.host_fn);
        }
    }

    /// Registers a single compiled function pointer for `guest_addr`.
    pub fn register_function(&self, guest_addr: u32, host_fn: RecompiledFn) {
        let mut table = self.func_table.lock().unwrap_or_else(|e| e.into_inner());
        table.insert(guest_addr, host_fn);
    }

    /// Updates the latest native Kinect `SkeletonFrame` delivered by `crates/kinect`.
    pub fn update_skeleton(&self, frame: SkeletonFrame) {
        *self
            .latest_skeleton
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = frame;
    }

    pub fn latest_skeleton(&self) -> SkeletonFrame {
        self.latest_skeleton
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn alloc_thread_id(&self) -> u32 {
        self.next_tid.fetch_add(1, Ordering::Relaxed)
    }

    pub fn insert_object(&self, obj: KernelObject) -> u32 {
        let mut h = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        h.insert(obj)
    }

    pub fn close_handle(&self, handle: u32) -> bool {
        let mut h = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        h.remove(handle)
    }

    pub fn get_event(&self, handle: u32) -> Option<Arc<KernelEvent>> {
        let h = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        match h.get(handle)? {
            KernelObject::Event(e) => Some(Arc::clone(e)),
            _ => None,
        }
    }

    pub fn get_semaphore(&self, handle: u32) -> Option<Arc<KernelSemaphore>> {
        let h = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        match h.get(handle)? {
            KernelObject::Semaphore(s) => Some(Arc::clone(s)),
            _ => None,
        }
    }

    pub fn get_mutant(&self, handle: u32) -> Option<Arc<KernelMutant>> {
        let h = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        match h.get(handle)? {
            KernelObject::Mutant(m) => Some(Arc::clone(m)),
            _ => None,
        }
    }

    pub fn get_thread(&self, handle: u32) -> Option<Arc<Mutex<KernelThread>>> {
        let h = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        match h.get(handle)? {
            KernelObject::Thread(t) => Some(Arc::clone(t)),
            _ => None,
        }
    }

    pub fn get_file(&self, handle: u32) -> Option<Arc<Mutex<KernelFile>>> {
        let h = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        match h.get(handle)? {
            KernelObject::File(f) => Some(Arc::clone(f)),
            _ => None,
        }
    }

    pub fn wait_handle(&self, handle: u32, tid: u32, timeout: Option<Duration>) -> u32 {
        if let Some(ev) = self.get_event(handle) {
            return ev.wait(timeout);
        }
        if let Some(s) = self.get_semaphore(handle) {
            return s.wait(timeout);
        }
        if let Some(m) = self.get_mutant(handle) {
            return m.acquire(tid, timeout);
        }
        status::SUCCESS
    }

    pub fn tls_alloc(&self) -> u32 {
        let mut bm = self.tls_bitmap.lock().unwrap_or_else(|e| e.into_inner());
        for (i, used) in bm.iter_mut().enumerate() {
            if !*used {
                *used = true;
                return i as u32;
            }
        }
        u32::MAX
    }

    pub fn tls_free(&self, slot: u32) -> bool {
        let mut bm = self.tls_bitmap.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = bm.get_mut(slot as usize) {
            *entry = false;
            true
        } else {
            false
        }
    }

    pub fn timebase(&self) -> u64 {
        // 50 MHz Xbox 360 Xenon timebase clock.
        let ns = self.start_time.elapsed().as_nanos() as u64;
        ns / 20
    }

    pub fn title_id(&self) -> u32 {
        self.title_id.load(Ordering::Relaxed)
    }

    pub fn game_region(&self) -> u32 {
        self.game_region.load(Ordering::Relaxed)
    }

    pub fn main_module_handle(&self) -> u32 {
        self.main_module_handle.load(Ordering::Relaxed)
    }

    pub fn execution_id_guest_addr(&self) -> u32 {
        self.execution_id_addr.load(Ordering::Relaxed)
    }

    pub fn tls_info(&self) -> Option<TlsInfo> {
        *self.tls_info.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn lookup_section(&self, name: &str) -> Option<(u32, u32)> {
        self.sections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .copied()
    }

    pub fn lookup_xex_header_field(&self, key: u32) -> u32 {
        self.xex_header_fields
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied()
            .unwrap_or(0)
    }

    pub fn nui_streaming(&self) -> bool {
        self.nui_streaming.load(Ordering::Relaxed)
    }

    pub fn set_nui_streaming(&self, streaming: bool) {
        self.nui_streaming.store(streaming, Ordering::Relaxed);
    }

    pub fn log_debug(&self, msg: &str) {
        self.debug_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(msg.to_string());
    }

    pub fn record_unhandled_import(&self, lib: &str, ordinal: u16) {
        self.unhandled_imports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((lib.to_string(), ordinal));
    }

    pub fn record_spawned_thread(&self, tid: u32, start: u32, param: u32) {
        self.spawned_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((tid, start, param));
    }

    pub fn import_call_count(&self) -> u64 {
        self.import_call_count.load(Ordering::Relaxed)
    }

    pub fn missing_targets(&self) -> Vec<u32> {
        self.missing_targets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Dispatches an import call (`lib_id`: 0 = `xboxkrnl.exe`, 1 = `xam.xex`).
    pub fn handle_import(&self, ctx: &mut CpuContext, lib_id: u32, ordinal: u16) {
        self.import_call_count.fetch_add(1, Ordering::Relaxed);
        match lib_id {
            0 => dispatch_xboxkrnl(self, ctx, ordinal),
            1 => dispatch_xam(self, ctx, ordinal),
            _ => self.record_unhandled_import("unknown", ordinal),
        }
    }

    /// Dispatches an indirect call (`bctrl`/`bctr`) through the static compiled function table.
    /// Per ADR-010, halts and records the missing address if a target was not recompiled.
    pub fn handle_indirect(&self, ctx: &mut CpuContext, target: u32) {
        let maybe_fn = {
            let table = self.func_table.lock().unwrap_or_else(|e| e.into_inner());
            table.get(&target).copied()
        };
        if let Some(f) = maybe_fn {
            // SAFETY: `f` was statically compiled by `xenrust-recomp` with matching C ABI.
            unsafe {
                f(ctx);
            }
        } else {
            ctx.pc = target;
            ctx.halted = 1;
            self.missing_targets
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(target);
        }
    }
}

/// Bridges `XenRuntime` into `xenrust-cpu`'s reference interpreter for diagnostics and testing.
pub struct RuntimeInterpreterHooks<'a> {
    pub runtime: &'a XenRuntime,
}

impl InterpreterHooks for RuntimeInterpreterHooks<'_> {
    fn mmio_read32(&mut self, addr: u32) -> u32 {
        let gpu = self.runtime.gpu.lock().unwrap_or_else(|e| e.into_inner());
        gpu.mmio_read32(addr)
    }

    fn mmio_write32(&mut self, addr: u32, val: u32) {
        let mut gpu = self.runtime.gpu.lock().unwrap_or_else(|e| e.into_inner());
        gpu.mmio_write32(addr, val, &self.runtime.memory);
    }

    fn timebase(&self) -> u64 {
        self.runtime.timebase()
    }
}

// =========================================================================
// C-ABI entry points linked directly by Cranelift-recompiled `.obj` files
// =========================================================================

/// # Safety
/// `ctx` must point to an active `CpuContext` whose `runtime` points to a live `XenRuntime`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xenrust_call_import(ctx: *mut CpuContext, lib_id: u32, ordinal: u32) {
    // SAFETY: Caller passes valid thread `CpuContext` with initialized `runtime`.
    let ctx_ref = unsafe { &mut *ctx };
    if ctx_ref.runtime.is_null() {
        return;
    }
    let rt = unsafe { &*(ctx_ref.runtime.cast::<XenRuntime>()) };
    rt.handle_import(ctx_ref, lib_id, ordinal as u16);
}

/// # Safety
/// `ctx` must point to an active `CpuContext` whose `runtime` points to a live `XenRuntime`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xenrust_call_indirect(ctx: *mut CpuContext, target: u32) {
    // SAFETY: Caller passes valid thread `CpuContext` with initialized `runtime`.
    let ctx_ref = unsafe { &mut *ctx };
    if ctx_ref.runtime.is_null() {
        ctx_ref.halted = 1;
        return;
    }
    let rt = unsafe { &*(ctx_ref.runtime.cast::<XenRuntime>()) };
    rt.handle_indirect(ctx_ref, target);
}

/// # Safety
/// `ctx` must point to an active `CpuContext` whose `runtime` points to a live `XenRuntime`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xenrust_call_hook(ctx: *mut CpuContext, hook_id: u32) {
    // SAFETY: Caller passes valid thread `CpuContext` with initialized `runtime`.
    let ctx_ref = unsafe { &mut *ctx };
    if ctx_ref.runtime.is_null() {
        return;
    }
    let rt = unsafe { &*(ctx_ref.runtime.cast::<XenRuntime>()) };
    dispatch_nui_hook(rt, ctx_ref, hook_id);
}

/// # Safety
/// `ctx` must point to an active `CpuContext` whose `runtime` points to a live `XenRuntime`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xenrust_mmio_read32(ctx: *mut CpuContext, addr: u32) -> u32 {
    // SAFETY: Caller passes valid thread `CpuContext` with initialized `runtime`.
    let ctx_ref = unsafe { &mut *ctx };
    if ctx_ref.runtime.is_null() {
        return 0;
    }
    let rt = unsafe { &*(ctx_ref.runtime.cast::<XenRuntime>()) };
    let gpu = rt.gpu.lock().unwrap_or_else(|e| e.into_inner());
    gpu.mmio_read32(addr)
}

/// # Safety
/// `ctx` must point to an active `CpuContext` whose `runtime` points to a live `XenRuntime`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xenrust_mmio_write32(ctx: *mut CpuContext, addr: u32, val: u32) {
    // SAFETY: Caller passes valid thread `CpuContext` with initialized `runtime`.
    let ctx_ref = unsafe { &mut *ctx };
    if ctx_ref.runtime.is_null() {
        return;
    }
    let rt = unsafe { &*(ctx_ref.runtime.cast::<XenRuntime>()) };
    let mut gpu = rt.gpu.lock().unwrap_or_else(|e| e.into_inner());
    gpu.mmio_write32(addr, val, &rt.memory);
}

/// # Safety
/// `ctx` must point to an active `CpuContext` whose `runtime` points to a live `XenRuntime`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn xenrust_timebase(ctx: *mut CpuContext) -> u64 {
    // SAFETY: Caller passes valid thread `CpuContext` with initialized `runtime`.
    let ctx_ref = unsafe { &mut *ctx };
    if ctx_ref.runtime.is_null() {
        return 0;
    }
    let rt = unsafe { &*(ctx_ref.runtime.cast::<XenRuntime>()) };
    rt.timebase()
}
