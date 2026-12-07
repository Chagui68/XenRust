use std::collections::{BTreeMap, BTreeSet};

use xenrust_xex::XexImage;

use crate::analysis::{BinaryAnalysis, find_address_xrefs, find_ascii_string, read_guest_u32};
use crate::decode::decode;
use crate::opcode::Opcode;

/// XAM `XMsg*` ordinals (`xam.xex`).
pub const XAM_XMSG_IN_PROCESS_CALL: u16 = 0x01F4;
pub const XAM_XMSG_SYSTEM_PROCESS_CALL: u16 = 0x01F6;
pub const XAM_XMSG_START_IO_REQUEST: u16 = 0x01F7;
pub const XAM_XMSG_START_IO_REQUEST_EX: u16 = 0x01FC;
/// `xboxkrnl.exe` `PsCamDeviceRequest` ordinal.
pub const KRNL_PS_CAM_DEVICE_REQUEST: u16 = 0x030D;
/// `xboxkrnl.exe` `LDIDecompress` ordinal.
pub const KRNL_LDI_DECOMPRESS: u16 = 0x00B7;

/// XAM app ID for system NUI messages.
pub const XAM_APP_NUI: u32 = 0xFE;
/// XAM NUI message IDs sent via `XMsg*(0xFE, msg_id, ...)`.
pub const XAM_NUI_MSG_INIT: u32 = 0x0002_B001;
pub const XAM_NUI_MSG_SKELETON_FRAME: u32 = 0x0002_B002;
pub const XAM_NUI_MSG_SHUTDOWN: u32 = 0x0002_B004;
pub const XAM_NUI_MSG_IDENTITY_REG: u32 = 0x0002_C009;

/// A call site or message constant referencing an XAM NUI message (`0x2B000..=0x2CFFF`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XamNuiMessageSite {
    pub func_start: u32,
    pub site_addr: u32,
    pub msg_id: u32,
    pub buffer_size: Option<u32>,
}

/// Discovered statically linked XDK NUI / ST functions inside an Xbox 360 executable.
#[derive(Debug, Clone, Default)]
pub struct NuiAnalysis {
    /// Guest thunk addresses for key Kinect imports.
    pub xmsg_in_process_thunk: Option<u32>,
    pub ps_cam_device_request_thunk: Option<u32>,
    pub ldi_decompress_thunk: Option<u32>,
    /// Functions sending or materializing XAM NUI message IDs (`0x2B001..0x2C00F`).
    pub nui_message_sites: Vec<XamNuiMessageSite>,
    /// Functions directly calling `PsCamDeviceRequest`.
    pub camera_request_callers: Vec<u32>,
    /// Functions directly calling `LDIDecompress`.
    pub ldi_decompress_callers: Vec<u32>,
    /// Named `.rdata` anchor strings -> referencing function addresses (direct or 1-hop `.rdata`).
    pub string_xrefs: BTreeMap<String, Vec<u32>>,
    /// Identified NUI worker function submitting `0x2B002` (`NUI_SKELETON_FRAME`) or `STFRAME3`.
    pub skeleton_frame_submit_funcs: Vec<u32>,
    /// Identified `NuiInitialize` / `NuiShutdown` candidates.
    pub nui_init_funcs: Vec<u32>,
    pub nui_shutdown_funcs: Vec<u32>,
    /// Functions interacting with `NuiFrameEndEvent` or `KinectAdapter_x360` (skeleton consumers).
    pub skeleton_consumer_candidates: Vec<u32>,
}

/// Locates statically linked XDK NUI / ST and skeleton-frame functions in `xex`.
pub fn locate_nui_functions(xex: &XexImage, analysis: &BinaryAnalysis) -> NuiAnalysis {
    let mut out = NuiAnalysis::default();
    let mut xmsg_thunks = BTreeSet::new();

    for (&thunk, (lib, ord)) in &analysis.import_thunks {
        if lib.eq_ignore_ascii_case("xam.xex") {
            if *ord == XAM_XMSG_IN_PROCESS_CALL {
                out.xmsg_in_process_thunk = Some(thunk);
                xmsg_thunks.insert(thunk);
            } else if matches!(
                *ord,
                XAM_XMSG_SYSTEM_PROCESS_CALL
                    | XAM_XMSG_START_IO_REQUEST
                    | XAM_XMSG_START_IO_REQUEST_EX
            ) {
                xmsg_thunks.insert(thunk);
            }
        } else if lib.eq_ignore_ascii_case("xboxkrnl.exe") && *ord == KRNL_PS_CAM_DEVICE_REQUEST {
            out.ps_cam_device_request_thunk = Some(thunk);
        } else if lib.eq_ignore_ascii_case("xboxkrnl.exe") && *ord == KRNL_LDI_DECOMPRESS {
            out.ldi_decompress_thunk = Some(thunk);
        }
    }

    // 1. Direct import caller lists
    for (&func_start, func) in &analysis.functions {
        if let Some(t) = out.ps_cam_device_request_thunk
            && func.direct_calls.contains(&t)
        {
            out.camera_request_callers.push(func_start);
        }
        if let Some(t) = out.ldi_decompress_thunk
            && func.direct_calls.contains(&t)
        {
            out.ldi_decompress_callers.push(func_start);
        }
    }

    // 2. Scan every caller of `XMsg*` AND functions materializing exact NUI message IDs
    //    (`0x2B001`, `0x2B002`, `0x2B004`, `0x2C009`) in registers.
    for (&func_start, func) in &analysis.functions {
        if func.is_import_thunk {
            continue;
        }
        let calls_xmsg = func.direct_calls.iter().any(|c| xmsg_thunks.contains(c));
        let sites = scan_nui_msg_sites(xex, func_start, func.end, &xmsg_thunks, calls_xmsg);
        out.nui_message_sites.extend(sites);
    }

    let mut submit_set = BTreeSet::new();
    let mut init_set = BTreeSet::new();
    let mut shutdown_set = BTreeSet::new();
    for site in &out.nui_message_sites {
        match site.msg_id {
            XAM_NUI_MSG_SKELETON_FRAME => {
                submit_set.insert(site.func_start);
            }
            XAM_NUI_MSG_INIT => {
                init_set.insert(site.func_start);
            }
            XAM_NUI_MSG_SHUTDOWN => {
                shutdown_set.insert(site.func_start);
            }
            _ => {}
        }
    }

    // 3. Locate NUI / ST anchor strings in `.rdata` and resolve BOTH direct `.text` xrefs
    //    and 1-hop `.rdata` pointer-table xrefs (used by ETX descriptors & vtables).
    const ANCHORS: &[&str] = &[
        "STFRAME3",
        "NUIINIT",
        "NUISHUTDN",
        "NuiFrameEndEvent",
        "KinectAdapter_x360",
        "database.gmsodf",
        "WRN: Skeleton tracking must be enabled",
    ];
    let mut target_vas = BTreeSet::new();
    let mut va_to_label: BTreeMap<u32, String> = BTreeMap::new();
    for &label in ANCHORS {
        if let Some(va) = find_ascii_string(xex, label.as_bytes()) {
            target_vas.insert(va);
            va_to_label.insert(va, label.to_string());
            // Also find 4-byte BE pointers to `va` inside `.rdata` (1-hop descriptor structs).
            for ptr_va in find_rdata_pointers_to(xex, va) {
                target_vas.insert(ptr_va);
                va_to_label
                    .entry(ptr_va)
                    .or_insert_with(|| label.to_string());
                // ETX descriptor structs sometimes store the string pointer at offset +4 or +8.
                for back in [4u32, 8, 12, 16] {
                    let struct_va = ptr_va.saturating_sub(back);
                    target_vas.insert(struct_va);
                    va_to_label
                        .entry(struct_va)
                        .or_insert_with(|| label.to_string());
                }
            }
        }
    }

    let xrefs = find_address_xrefs(xex, analysis, &target_vas);
    let mut merged_labels: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for (va, funcs) in xrefs {
        if let Some(label) = va_to_label.get(&va) {
            merged_labels
                .entry(label.clone())
                .or_default()
                .extend(funcs);
        }
    }
    for (label, funcs) in merged_labels {
        let vec: Vec<u32> = funcs.into_iter().collect();
        if label == "NUIINIT" {
            init_set.extend(vec.iter().copied());
        } else if label == "NUISHUTDN" {
            shutdown_set.extend(vec.iter().copied());
        } else if label == "STFRAME3" {
            submit_set.extend(vec.iter().copied());
        }
        out.string_xrefs.insert(label, vec);
    }

    let mut consumers = BTreeSet::new();
    if let Some(funcs) = out.string_xrefs.get("NuiFrameEndEvent") {
        consumers.extend(funcs.iter().copied());
    }
    if let Some(funcs) = out.string_xrefs.get("KinectAdapter_x360") {
        consumers.extend(funcs.iter().copied());
    }
    out.skeleton_frame_submit_funcs = submit_set.into_iter().collect();
    out.nui_init_funcs = init_set.into_iter().collect();
    out.nui_shutdown_funcs = shutdown_set.into_iter().collect();
    out.skeleton_consumer_candidates = consumers.into_iter().collect();

    out
}

fn find_rdata_pointers_to(xex: &XexImage, target_va: u32) -> Vec<u32> {
    let Some(sec) = xex.pe_info.section(".rdata") else {
        return Vec::new();
    };
    let Some(rdata) = xex.section_bytes(".rdata") else {
        return Vec::new();
    };
    let needle = target_va.to_be_bytes();
    let mut hits = Vec::new();
    for (idx, chunk) in rdata.as_chunks::<4>().0.iter().enumerate() {
        if *chunk == needle {
            hits.push(sec.virtual_address + (idx as u32) * 4);
        }
    }
    hits
}

fn scan_nui_msg_sites(
    xex: &XexImage,
    func_start: u32,
    func_end: u32,
    xmsg_thunks: &BTreeSet<u32>,
    calls_xmsg: bool,
) -> Vec<XamNuiMessageSite> {
    let mut regs: [Option<u32>; 32] = [None; 32];
    let mut sites = Vec::new();
    let mut pc = func_start;

    while pc < func_end {
        let Some(raw) = read_guest_u32(xex, pc) else {
            break;
        };
        let insn = decode(raw);
        let mut materialized: Option<u32> = None;

        match insn.opcode {
            Opcode::Addi => {
                let rt = usize::from(insn.rt());
                let ra = usize::from(insn.ra());
                let imm = insn.simm() as i32 as u32;
                let val = if ra == 0 {
                    Some(imm)
                } else {
                    regs[ra].map(|v| v.wrapping_add(imm))
                };
                regs[rt] = val;
                materialized = val;
            }
            Opcode::Addis => {
                let rt = usize::from(insn.rt());
                let ra = usize::from(insn.ra());
                let imm = u32::from(insn.uimm()) << 16;
                let val = if ra == 0 {
                    Some(imm)
                } else {
                    regs[ra].map(|v| v.wrapping_add(imm))
                };
                regs[rt] = val;
            }
            Opcode::Ori => {
                let rs = usize::from(insn.rt());
                let ra = usize::from(insn.ra());
                let val = regs[rs].map(|v| v | u32::from(insn.uimm()));
                regs[ra] = val;
                materialized = val;
            }
            Opcode::Oris => {
                let rs = usize::from(insn.rt());
                let ra = usize::from(insn.ra());
                regs[ra] = regs[rs].map(|v| v | (u32::from(insn.uimm()) << 16));
            }
            Opcode::Or if insn.rt() == insn.rb() => {
                regs[usize::from(insn.ra())] = regs[usize::from(insn.rt())];
            }
            Opcode::B if insn.lk() => {
                if calls_xmsg
                    && let Some(target) = insn.branch_target(pc)
                    && xmsg_thunks.contains(&target)
                    && regs[3] == Some(XAM_APP_NUI)
                    && let Some(msg_id) = regs[4]
                    && (0x0002_B000..=0x0002_CFFF).contains(&msg_id)
                {
                    sites.push(XamNuiMessageSite {
                        func_start,
                        site_addr: pc,
                        msg_id,
                        buffer_size: regs[6],
                    });
                }
                for r in &mut regs[3..=12] {
                    *r = None;
                }
            }
            Opcode::B | Opcode::Bclr | Opcode::Bcctr if insn.is_unconditional_terminator() => {
                regs = [None; 32];
            }
            _ => {}
        }

        // Catch exact NUI message IDs even when passed through a wrapper around XMsg*.
        if let Some(val) = materialized
            && matches!(
                val,
                XAM_NUI_MSG_INIT
                    | XAM_NUI_MSG_SKELETON_FRAME
                    | XAM_NUI_MSG_SHUTDOWN
                    | XAM_NUI_MSG_IDENTITY_REG
            )
            && !sites
                .iter()
                .any(|s| s.func_start == func_start && s.msg_id == val)
        {
            sites.push(XamNuiMessageSite {
                func_start,
                site_addr: pc,
                msg_id: val,
                buffer_size: regs[6],
            });
        }

        pc += 4;
    }

    sites
}
