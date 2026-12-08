use std::fmt::Write as _;

use crate::pm4::ShaderStage;

/// Decoded 48-bit Xenos Control Flow instruction (2 packed per 96-bit triple).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CfInstruction {
    Nop,
    Exec {
        address: u16,
        count: u8,
        sequence: u16,
        is_end: bool,
        is_cond: bool,
        bool_addr: u8,
        condition: bool,
        predicated: bool,
    },
    Alloc {
        size: u8,
        alloc_type: u8,
    },
    LoopStart {
        address: u16,
        loop_id: u8,
    },
    LoopEnd {
        address: u16,
        loop_id: u8,
    },
    CondCall {
        address: u16,
    },
    Return,
    CondJmp {
        address: u16,
    },
    MarkVsFetchDone,
}

/// Decoded 96-bit Xenos ALU instruction (dual-issue vector + scalar).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AluInstruction {
    pub vector_opc: u8,
    pub scalar_opc: u8,
    pub vector_dest: u8,
    pub scalar_dest: u8,
    pub vector_write_mask: u8,
    pub scalar_write_mask: u8,
    pub export_data: bool,
    pub vector_clamp: bool,
    pub scalar_clamp: bool,
    pub src_reg: [u8; 3],
    pub src_sel: [bool; 3], // true = temp r#, false = const c#
    pub src_swiz: [u8; 3],
    pub src_neg: [bool; 3],
    pub abs_constants: bool,
}

/// Decoded 96-bit Xenos Fetch instruction (vertex or texture).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchInstruction {
    Vertex {
        src_reg: u8,
        dst_reg: u8,
        dst_swiz: u16,
        vf_index: u8,
        format: u8,
        offset_dwords: i32,
        stride_dwords: u8,
        is_mini: bool,
    },
    Texture {
        src_reg: u8,
        src_swiz: u8,
        dst_reg: u8,
        dst_swiz: u16,
        tf_index: u8,
        dimension: u8,
    },
}

/// Result of translating a Xenos microcode binary into valid WGSL (ADR-011).
#[derive(Debug, Clone)]
pub struct TranslatedShader {
    pub stage: ShaderStage,
    pub cf_count: usize,
    pub alu_count: usize,
    pub fetch_count: usize,
    pub wgsl: String,
}

/// Unpacks a 48-bit control flow instruction from `(dw0: u32, dw1: u16)`.
pub fn decode_cf(dw0: u32, dw1: u16) -> CfInstruction {
    let opc = ((dw1 >> 12) & 0xF) as u8;
    match opc {
        0 => CfInstruction::Nop,
        1 | 2 | 3 | 4 | 5 | 6 | 13 | 14 => {
            let is_end = matches!(opc, 2 | 4 | 6 | 14);
            let is_cond = matches!(opc, 3 | 4 | 13 | 14);
            let predicated = matches!(opc, 5 | 6);
            CfInstruction::Exec {
                address: (dw0 & 0xFFF) as u16,
                count: ((dw0 >> 12) & 0x7) as u8,
                sequence: ((dw0 >> 16) & 0xFFF) as u16,
                is_end,
                is_cond,
                bool_addr: ((dw1 >> 2) & 0xFF) as u8,
                condition: ((dw1 >> 10) & 1) != 0,
                predicated,
            }
        }
        7 => CfInstruction::LoopStart {
            address: (dw0 & 0x1FFF) as u16,
            loop_id: ((dw0 >> 16) & 0x1F) as u8,
        },
        8 => CfInstruction::LoopEnd {
            address: (dw0 & 0x1FFF) as u16,
            loop_id: ((dw0 >> 16) & 0x1F) as u8,
        },
        9 => CfInstruction::CondCall {
            address: (dw0 & 0x1FFF) as u16,
        },
        10 => CfInstruction::Return,
        11 => CfInstruction::CondJmp {
            address: (dw0 & 0x1FFF) as u16,
        },
        12 => CfInstruction::Alloc {
            size: (dw0 & 0x7) as u8,
            alloc_type: ((dw1 >> 9) & 0x3) as u8,
        },
        15 => CfInstruction::MarkVsFetchDone,
        _ => CfInstruction::Nop,
    }
}

/// Decodes a 96-bit Xenos ALU instruction from 3 host-endian dwords.
pub fn decode_alu(dw: [u32; 3]) -> AluInstruction {
    AluInstruction {
        vector_dest: (dw[0] & 0x3F) as u8,
        abs_constants: ((dw[0] >> 7) & 1) != 0,
        scalar_dest: ((dw[0] >> 8) & 0x3F) as u8,
        export_data: ((dw[0] >> 15) & 1) != 0,
        vector_write_mask: ((dw[0] >> 16) & 0xF) as u8,
        scalar_write_mask: ((dw[0] >> 20) & 0xF) as u8,
        vector_clamp: ((dw[0] >> 24) & 1) != 0,
        scalar_clamp: ((dw[0] >> 25) & 1) != 0,
        scalar_opc: ((dw[0] >> 26) & 0x3F) as u8,
        src_swiz: [
            ((dw[1] >> 16) & 0xFF) as u8,
            ((dw[1] >> 8) & 0xFF) as u8,
            (dw[1] & 0xFF) as u8,
        ],
        src_neg: [
            ((dw[1] >> 26) & 1) != 0,
            ((dw[1] >> 25) & 1) != 0,
            ((dw[1] >> 24) & 1) != 0,
        ],
        src_reg: [
            ((dw[2] >> 16) & 0xFF) as u8,
            ((dw[2] >> 8) & 0xFF) as u8,
            (dw[2] & 0xFF) as u8,
        ],
        vector_opc: ((dw[2] >> 24) & 0x1F) as u8,
        src_sel: [
            ((dw[2] >> 31) & 1) != 0,
            ((dw[2] >> 30) & 1) != 0,
            ((dw[2] >> 29) & 1) != 0,
        ],
    }
}

/// Decodes a 96-bit Xenos Vertex/Texture Fetch instruction from 3 host-endian dwords.
pub fn decode_fetch(dw: [u32; 3]) -> FetchInstruction {
    let opcode = (dw[0] & 0x1F) as u8;
    let src_reg = ((dw[0] >> 5) & 0x3F) as u8;
    let dst_reg = ((dw[0] >> 12) & 0x3F) as u8;
    let dst_swiz = (dw[1] & 0xFFF) as u16;
    if opcode == 0 {
        let const_idx = ((dw[0] >> 20) & 0x1F) as u8;
        let const_sel = ((dw[0] >> 25) & 0x3) as u8;
        let raw_off = ((dw[2] >> 8) & 0x7F_FFFF) as i32;
        let offset_dwords = (raw_off << 9) >> 9;
        FetchInstruction::Vertex {
            src_reg,
            dst_reg,
            dst_swiz,
            vf_index: const_idx * 3 + const_sel,
            format: ((dw[1] >> 16) & 0x3F) as u8,
            offset_dwords,
            stride_dwords: (dw[2] & 0xFF) as u8,
            is_mini: ((dw[1] >> 30) & 1) != 0,
        }
    } else {
        FetchInstruction::Texture {
            src_reg,
            src_swiz: ((dw[0] >> 26) & 0x3F) as u8,
            dst_reg,
            dst_swiz,
            tf_index: ((dw[0] >> 20) & 0x1F) as u8,
            dimension: ((dw[2] >> 14) & 0x3) as u8,
        }
    }
}

/// Translates Xenos shader microcode dwords into a compilable WGSL shader module.
pub fn translate_xenos_to_wgsl(stage: ShaderStage, dwords: &[u32]) -> TranslatedShader {
    let triple_count = dwords.len() / 3;
    let mut cf_insns = Vec::new();
    let mut min_exec_addr = triple_count;

    // 1. Unpack CF instructions up to the first EXEC target triple.
    for triple in 0..triple_count {
        if triple >= min_exec_addr {
            break;
        }
        let d0 = dwords[triple * 3];
        let d1 = dwords[triple * 3 + 1];
        let d2 = dwords[triple * 3 + 2];

        let cf0 = decode_cf(d0, (d1 & 0xFFFF) as u16);
        if let CfInstruction::Exec { address, .. } = cf0 {
            min_exec_addr = min_exec_addr.min(usize::from(address));
        }
        cf_insns.push(cf0);

        let cf1 = decode_cf((d1 >> 16) | (d2 << 16), (d2 >> 16) as u16);
        if let CfInstruction::Exec { address, .. } = cf1 {
            min_exec_addr = min_exec_addr.min(usize::from(address));
        }
        cf_insns.push(cf1);
    }

    let mut wgsl = String::with_capacity(4096);
    wgsl.push_str("// Generated from Xbox 360 Xenos microcode by XenRust\n");
    wgsl.push_str("struct AluConstants { c: array<vec4<f32>, 256> }\n");
    wgsl.push_str("@group(0) @binding(0) var<uniform> alu_const: AluConstants;\n");

    match stage {
        ShaderStage::Vertex => {
            wgsl.push_str(
                "struct VsIn { @location(0) v0: vec4<f32>, @location(1) v1: vec4<f32> }\n\
                 struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) o0: vec4<f32>, @location(1) o1: vec4<f32> }\n\
                 @vertex fn vs_main(in_v: VsIn) -> VsOut {\n\
                     var r: array<vec4<f32>, 64>;\n\
                     r[0] = in_v.v0;\n\
                     r[1] = in_v.v1;\n\
                     var oPos: vec4<f32> = vec4<f32>(0.0, 0.0, 0.0, 1.0);\n\
                     var o0: vec4<f32> = vec4<f32>(0.0, 0.0, 0.0, 1.0);\n\
                     var o1: vec4<f32> = vec4<f32>(0.0, 0.0, 0.0, 1.0);\n\
                     var ps_val: f32 = 0.0;\n",
            );
        }
        ShaderStage::Pixel => {
            wgsl.push_str(
                "@group(0) @binding(1) var tex0: texture_2d<f32>;\n\
                 @group(0) @binding(2) var samp0: sampler;\n\
                 struct FsIn { @location(0) o0: vec4<f32>, @location(1) o1: vec4<f32> }\n\
                 @fragment fn fs_main(in_f: FsIn) -> @location(0) vec4<f32> {\n\
                     var r: array<vec4<f32>, 64>;\n\
                     r[0] = in_f.o0;\n\
                     r[1] = in_f.o1;\n\
                     var oC0: vec4<f32> = vec4<f32>(1.0, 1.0, 1.0, 1.0);\n\
                     var ps_val: f32 = 0.0;\n",
            );
        }
    }

    let mut alu_count = 0usize;
    let mut fetch_count = 0usize;

    for cf in &cf_insns {
        if let CfInstruction::Exec {
            address,
            count,
            sequence,
            is_end,
            ..
        } = *cf
        {
            for slot in 0..usize::from(count) {
                let idx = usize::from(address) + slot;
                if idx >= triple_count {
                    break;
                }
                let dw = [dwords[idx * 3], dwords[idx * 3 + 1], dwords[idx * 3 + 2]];
                let is_fetch = ((sequence >> (slot * 2)) & 1) != 0;
                if is_fetch {
                    fetch_count += 1;
                    emit_fetch_wgsl(&mut wgsl, stage, decode_fetch(dw));
                } else {
                    alu_count += 1;
                    emit_alu_wgsl(&mut wgsl, stage, decode_alu(dw));
                }
            }
            if is_end {
                break;
            }
        }
    }

    match stage {
        ShaderStage::Vertex => {
            wgsl.push_str("    _ = ps_val;\n    return VsOut(oPos, o0, o1);\n}\n");
        }
        ShaderStage::Pixel => {
            wgsl.push_str("    _ = ps_val;\n    return oC0;\n}\n");
        }
    }

    TranslatedShader {
        stage,
        cf_count: cf_insns.len(),
        alu_count,
        fetch_count,
        wgsl,
    }
}

fn swizzle_str(swiz: u8) -> String {
    const CH: [char; 4] = ['x', 'y', 'z', 'w'];
    let mut s = String::with_capacity(4);
    for c in 0..4u8 {
        let abs_c = (((swiz >> (2 * c)) + c) & 3) as usize;
        s.push(CH[abs_c]);
    }
    s
}

fn format_alu_src(alu: &AluInstruction, i: usize) -> String {
    let base = if alu.src_sel[i] {
        let idx = alu.src_reg[i] & 0x3F;
        let is_abs = (alu.src_reg[i] & 0x80) != 0;
        if is_abs {
            format!("abs(r[{idx}])")
        } else {
            format!("r[{idx}]")
        }
    } else {
        let idx = alu.src_reg[i];
        if alu.abs_constants {
            format!("abs(alu_const.c[{idx}])")
        } else {
            format!("alu_const.c[{idx}]")
        }
    };
    let sw = swizzle_str(alu.src_swiz[i]);
    if alu.src_neg[i] {
        format!("(-({base}.{sw}))")
    } else {
        format!("({base}.{sw})")
    }
}

fn emit_masked_assign(out: &mut String, lhs: &str, expr: &str, mask: u8) {
    const CH: [char; 4] = ['x', 'y', 'z', 'w'];
    if mask == 0xF {
        let _ = writeln!(out, "    {lhs} = {expr};");
    } else {
        let _ = write!(out, "    {{ let tmp = {expr};");
        for (i, ch) in CH.iter().enumerate() {
            if ((mask >> i) & 1) != 0 {
                let _ = write!(out, " {lhs}.{ch} = tmp.{ch};");
            }
        }
        out.push_str(" }\n");
    }
}

fn emit_alu_wgsl(out: &mut String, stage: ShaderStage, alu: AluInstruction) {
    if alu.vector_write_mask != 0 {
        let s0 = format_alu_src(&alu, 0);
        let s1 = format_alu_src(&alu, 1);
        let s2 = format_alu_src(&alu, 2);
        let expr = match alu.vector_opc {
            0 => format!("({s0} + {s1})"),                              // ADDv
            1 => format!("({s0} * {s1})"),                              // MULv
            2 => format!("max({s0}, {s1})"),                            // MAXv
            3 => format!("min({s0}, {s1})"),                            // MINv
            4 => format!("vec4<f32>({s0} == {s1})"),                    // SEQv
            5 => format!("vec4<f32>({s0} > {s1})"),                     // SGTv
            6 => format!("vec4<f32>({s0} >= {s1})"),                    // SGEv
            7 => format!("vec4<f32>({s0} != {s1})"),                    // SNEv
            8 => format!("fract({s0})"),                                // FRACv
            9 => format!("trunc({s0})"),                                // TRUNCv
            10 => format!("floor({s0})"),                               // FLOORv
            11 => format!("({s0} * {s1} + {s2})"),                      // MULADDv
            16 => format!("vec4<f32>(dot({s0}, {s1}))"),                // DOT4v
            17 => format!("vec4<f32>(dot({s0}.xyz, {s1}.xyz))"),        // DOT3v
            18 => format!("vec4<f32>(dot({s0}.xy, {s1}.xy) + {s2}.z)"), // DOT2ADDv
            _ => s0,
        };
        let clamped = if alu.vector_clamp {
            format!("clamp({expr}, vec4<f32>(0.0), vec4<f32>(1.0))")
        } else {
            expr
        };
        if alu.export_data {
            let dst = match (stage, alu.vector_dest) {
                (ShaderStage::Vertex, 62) => Some("oPos"),
                (ShaderStage::Vertex, 0) => Some("o0"),
                (ShaderStage::Vertex, 1) => Some("o1"),
                (ShaderStage::Pixel, 0) => Some("oC0"),
                _ => None,
            };
            if let Some(name) = dst {
                emit_masked_assign(out, name, &clamped, alu.vector_write_mask);
            }
        } else {
            let d = alu.vector_dest & 0x3F;
            emit_masked_assign(out, &format!("r[{d}]"), &clamped, alu.vector_write_mask);
        }
    }

    if alu.scalar_write_mask != 0 && !alu.export_data {
        let s2 = format_alu_src(&alu, 2);
        let expr = match alu.scalar_opc {
            0 => format!("({s2}.w + {s2}.x)"),
            2 => format!("({s2}.w * {s2}.x)"),
            14 => format!("fract({s2}.w)"),
            15 => format!("trunc({s2}.w)"),
            16 => format!("floor({s2}.w)"),
            17 => format!("exp2({s2}.w)"),
            18 | 19 => format!("log2(max({s2}.w, 1e-30))"),
            20..=22 => format!("(1.0 / {s2}.w)"),
            23..=25 => format!("inverseSqrt(max({s2}.w, 1e-30))"),
            28 => format!("({s2}.w - {s2}.x)"),
            38 => format!("sin({s2}.w)"),
            39 => format!("cos({s2}.w)"),
            _ => format!("{s2}.w"),
        };
        let clamped = if alu.scalar_clamp {
            format!("clamp({expr}, 0.0, 1.0)")
        } else {
            expr
        };
        let d = alu.scalar_dest & 0x3F;
        let _ = writeln!(out, "    ps_val = {clamped};");
        emit_masked_assign(
            out,
            &format!("r[{d}]"),
            "vec4<f32>(ps_val)",
            alu.scalar_write_mask,
        );
    }
}

fn emit_fetch_wgsl(out: &mut String, stage: ShaderStage, fetch: FetchInstruction) {
    match fetch {
        FetchInstruction::Vertex { dst_reg, .. } => {
            let d = dst_reg & 0x3F;
            let _ = writeln!(out, "    r[{d}] = r[0];");
        }
        FetchInstruction::Texture {
            src_reg, dst_reg, ..
        } => {
            if stage == ShaderStage::Pixel {
                let s = src_reg & 0x3F;
                let d = dst_reg & 0x3F;
                let _ = writeln!(out, "    r[{d}] = textureSample(tex0, samp0, r[{s}].xy);");
            }
        }
    }
}
