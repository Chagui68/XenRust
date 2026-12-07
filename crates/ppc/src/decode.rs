use std::fmt;

use crate::opcode::Opcode;

/// Extracts inclusive IBM MSB-0 bit range `[a..=b]` (`0` = MSB, `31` = LSB).
#[inline]
pub const fn extract_bits(v: u32, a: u32, b: u32) -> u32 {
    (v >> (31 - b)) & ((1u32 << (b - a + 1)) - 1)
}

/// Sign-extends `val` from `bits` width (`1..=32`) to `i32`.
#[inline]
pub const fn sign_extend(val: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val << shift) as i32) >> shift
}

/// A decoded 32-bit Xenon PowerPC instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instruction {
    pub raw: u32,
    pub opcode: Opcode,
}

impl Instruction {
    #[inline]
    pub const fn primary(self) -> u32 {
        self.raw >> 26
    }

    /// Bits 6..=10: RT / RD / RS / FD / FS / VD / TO / BO / CRBD.
    #[inline]
    pub const fn rt(self) -> u8 {
        extract_bits(self.raw, 6, 10) as u8
    }

    /// Bits 11..=15: RA / FA / VA / BI / CRBA / UIMM5.
    #[inline]
    pub const fn ra(self) -> u8 {
        extract_bits(self.raw, 11, 15) as u8
    }

    /// Bits 16..=20: RB / FB / VB / SH / BB / CRBB.
    #[inline]
    pub const fn rb(self) -> u8 {
        extract_bits(self.raw, 16, 20) as u8
    }

    /// Bits 21..=25: FC / VC / MB.
    #[inline]
    pub const fn fc(self) -> u8 {
        extract_bits(self.raw, 21, 25) as u8
    }

    /// Bits 26..=30: ME.
    #[inline]
    pub const fn me(self) -> u8 {
        extract_bits(self.raw, 26, 30) as u8
    }

    /// Bit 31: Record bit (Rc) or Link bit (LK).
    #[inline]
    pub const fn rc(self) -> bool {
        (self.raw & 1) != 0
    }

    /// Bit 31: Link bit (LK) on branch instructions.
    #[inline]
    pub const fn lk(self) -> bool {
        (self.raw & 1) != 0
    }

    /// Bit 30: Absolute Address bit (AA) on I/B branch instructions.
    #[inline]
    pub const fn aa(self) -> bool {
        (self.raw & 2) != 0
    }

    /// Bit 21: Overflow Enable (OE) on XO arithmetic instructions.
    #[inline]
    pub const fn oe(self) -> bool {
        extract_bits(self.raw, 21, 21) != 0
    }

    /// CR destination field (`bits 6..=8`).
    #[inline]
    pub const fn crfd(self) -> u8 {
        extract_bits(self.raw, 6, 8) as u8
    }

    /// CR source field (`bits 11..=13`).
    #[inline]
    pub const fn crfs(self) -> u8 {
        extract_bits(self.raw, 11, 13) as u8
    }

    /// Bit 10: 64-bit comparison flag `L` on `cmp`/`cmpi`/`cmpl`/`cmpli`.
    #[inline]
    pub const fn cmp_l(self) -> bool {
        extract_bits(self.raw, 10, 10) != 0
    }

    /// Signed 16-bit immediate / displacement (`bits 16..=31`).
    #[inline]
    pub const fn simm(self) -> i16 {
        (self.raw & 0xFFFF) as i16
    }

    /// Unsigned 16-bit immediate (`bits 16..=31`).
    #[inline]
    pub const fn uimm(self) -> u16 {
        (self.raw & 0xFFFF) as u16
    }

    /// Signed 16-bit DS-form displacement (`(bits 16..=29) << 2`).
    #[inline]
    pub const fn ds(self) -> i16 {
        ((self.raw & 0xFFFC) as u16) as i16
    }

    /// 6-bit shift amount for 64-bit MD / XS instructions (`(bit 30 << 5) | bits 16..=20`).
    #[inline]
    pub const fn sh64(self) -> u8 {
        ((extract_bits(self.raw, 30, 30) << 5) | extract_bits(self.raw, 16, 20)) as u8
    }

    /// 6-bit mask begin/end for 64-bit MD / MDS instructions (`(bit 26 << 5) | bits 21..=25`).
    #[inline]
    pub const fn mb64(self) -> u8 {
        ((extract_bits(self.raw, 26, 26) << 5) | extract_bits(self.raw, 21, 25)) as u8
    }

    /// Decoded 10-bit SPR / TBR register number (`mfspr`, `mtspr`, `mftb`).
    /// Standard SPR numbers: XER = 1, LR = 8, CTR = 9, VRSAVE = 256, TBL = 268, TBU = 269.
    #[inline]
    pub const fn spr(self) -> u16 {
        let raw_spr = extract_bits(self.raw, 11, 20);
        (((raw_spr & 0x1F) << 5) | ((raw_spr >> 5) & 0x1F)) as u16
    }

    /// 8-bit CR field mask for `mtcrf` / `mfocrf` (`bits 12..=19`).
    #[inline]
    pub const fn crm(self) -> u8 {
        extract_bits(self.raw, 12, 19) as u8
    }

    /// 8-bit FPSCR field mask for `mtfsf` (`bits 7..=14`).
    #[inline]
    pub const fn fm(self) -> u8 {
        extract_bits(self.raw, 7, 14) as u8
    }

    /// `sc` level field (`bits 20..=26`).
    #[inline]
    pub const fn sc_lev(self) -> u8 {
        extract_bits(self.raw, 20, 26) as u8
    }

    /// Returns the static branch target address for `b[l][a]` and `bc[l][a]`.
    #[inline]
    pub const fn branch_target(self, cia: u32) -> Option<u32> {
        match self.opcode {
            Opcode::B => {
                let li = extract_bits(self.raw, 6, 29) << 2;
                let off = sign_extend(li, 26) as u32;
                Some(if self.aa() {
                    off
                } else {
                    cia.wrapping_add(off)
                })
            }
            Opcode::Bc => {
                let bd = extract_bits(self.raw, 16, 29) << 2;
                let off = sign_extend(bd, 16) as u32;
                Some(if self.aa() {
                    off
                } else {
                    cia.wrapping_add(off)
                })
            }
            _ => None,
        }
    }

    /// Whether a `bc`/`bclr`/`bcctr` instruction is unconditional (`(BO & 0x14) == 0x14`).
    #[inline]
    pub const fn is_unconditional_bo(self) -> bool {
        (self.rt() & 0x14) == 0x14
    }

    /// Whether this instruction unconditionally terminates linear control flow in a basic block
    /// (without falling through to `cia + 4`).
    #[inline]
    pub const fn is_unconditional_terminator(self) -> bool {
        match self.opcode {
            Opcode::B => !self.lk(),
            Opcode::Bc | Opcode::Bclr | Opcode::Bcctr => !self.lk() && self.is_unconditional_bo(),
            _ => false,
        }
    }

    /// VMX128 7-bit destination register `VD128` (`0..=127`).
    #[inline]
    pub const fn vd128(self) -> u8 {
        (extract_bits(self.raw, 6, 10) | (extract_bits(self.raw, 28, 29) << 5)) as u8
    }

    /// VMX128 7-bit source register `VA128` (`0..=127`).
    #[inline]
    pub const fn va128(self) -> u8 {
        (extract_bits(self.raw, 11, 15)
            | (extract_bits(self.raw, 26, 26) << 5)
            | (extract_bits(self.raw, 21, 21) << 6)) as u8
    }

    /// VMX128 7-bit source register `VB128` (`0..=127`).
    #[inline]
    pub const fn vb128(self) -> u8 {
        (extract_bits(self.raw, 16, 20) | (extract_bits(self.raw, 30, 31) << 5)) as u8
    }

    /// VMX128 3-bit permute control register `VC128` (`0..=7`, for `vperm128`).
    #[inline]
    pub const fn vc128(self) -> u8 {
        extract_bits(self.raw, 23, 25) as u8
    }

    /// VMX128 8-bit immediate word permute mask (`vpermwi128`).
    #[inline]
    pub const fn vperm_imm(self) -> u8 {
        (extract_bits(self.raw, 11, 15) | (extract_bits(self.raw, 23, 25) << 5)) as u8
    }

    /// VMX128 4-bit octet shift (`vsldoi128`).
    #[inline]
    pub const fn vsldoi128_sh(self) -> u8 {
        extract_bits(self.raw, 22, 25) as u8
    }

    /// VMX128 5-bit signed immediate (`vspltisw128`, `vspltisb`, `vspltish`, `vspltisw`).
    #[inline]
    pub const fn simm5(self) -> i32 {
        sign_extend(extract_bits(self.raw, 11, 15), 5)
    }

    /// VMX128 `VX128_4` 2-bit rotate/shift `z` (`vpkd3d128`, `vrlimi128`).
    #[inline]
    pub const fn vx128_z(self) -> u8 {
        extract_bits(self.raw, 24, 25) as u8
    }

    /// VMX128 comparison Rc bit (CR6 update on `VX128_R`, IBM bit 25).
    #[inline]
    pub const fn vx128_rc(self) -> bool {
        extract_bits(self.raw, 25, 25) != 0
    }

    /// AltiVec `VC` comparison Rc bit (CR6 update on standard `vcmp*`, IBM bit 21).
    #[inline]
    pub const fn vc_rc(self) -> bool {
        extract_bits(self.raw, 21, 21) != 0
    }
}

impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (0x{:08X})", self.opcode, self.raw)
    }
}

/// Decodes a single 32-bit big-endian Xenon PowerPC instruction word.
pub fn decode(raw: u32) -> Instruction {
    let opcode = match raw >> 26 {
        2 => Opcode::Tdi,
        3 => Opcode::Twi,
        4 => decode_op4(raw),
        5 => decode_op5(raw),
        6 => decode_op6(raw),
        7 => Opcode::Mulli,
        8 => Opcode::Subfic,
        10 => Opcode::Cmpli,
        11 => Opcode::Cmpi,
        12 => Opcode::Addic,
        13 => Opcode::AddicDot,
        14 => Opcode::Addi,
        15 => Opcode::Addis,
        16 => Opcode::Bc,
        17 => Opcode::Sc,
        18 => Opcode::B,
        19 => decode_op19(raw),
        20 => Opcode::Rlwimi,
        21 => Opcode::Rlwinm,
        23 => Opcode::Rlwnm,
        24 => Opcode::Ori,
        25 => Opcode::Oris,
        26 => Opcode::Xori,
        27 => Opcode::Xoris,
        28 => Opcode::AndiDot,
        29 => Opcode::AndisDot,
        30 => decode_op30(raw),
        31 => decode_op31(raw),
        32 => Opcode::Lwz,
        33 => Opcode::Lwzu,
        34 => Opcode::Lbz,
        35 => Opcode::Lbzu,
        36 => Opcode::Stw,
        37 => Opcode::Stwu,
        38 => Opcode::Stb,
        39 => Opcode::Stbu,
        40 => Opcode::Lhz,
        41 => Opcode::Lhzu,
        42 => Opcode::Lha,
        43 => Opcode::Lhau,
        44 => Opcode::Sth,
        45 => Opcode::Sthu,
        46 => Opcode::Lmw,
        47 => Opcode::Stmw,
        48 => Opcode::Lfs,
        49 => Opcode::Lfsu,
        50 => Opcode::Lfd,
        51 => Opcode::Lfdu,
        52 => Opcode::Stfs,
        53 => Opcode::Stfsu,
        54 => Opcode::Stfd,
        55 => Opcode::Stfdu,
        58 => decode_op58(raw),
        59 => decode_op59(raw),
        62 => decode_op62(raw),
        63 => decode_op63(raw),
        _ => Opcode::Unknown,
    };
    Instruction { raw, opcode }
}

fn decode_op4(c: u32) -> Opcode {
    // 1. VX128_1 (VMX128 loads/stores): bits 30..=31 == 0b11 and bits 26..=27 == 0b00
    let vx128_1 = (extract_bits(c, 21, 27) << 4) | extract_bits(c, 30, 31);
    match vx128_1 {
        0x003 => return Opcode::Lvsl128,
        0x043 => return Opcode::Lvsr128,
        0x083 => return Opcode::Lvewx128,
        0x0C3 => return Opcode::Lvx128,
        0x183 => return Opcode::Stvewx128,
        0x1C3 => return Opcode::Stvx128,
        0x2C3 => return Opcode::Lvxl128,
        0x3C3 => return Opcode::Stvxl128,
        0x403 => return Opcode::Lvlx128,
        0x443 => return Opcode::Lvrx128,
        0x503 => return Opcode::Stvlx128,
        0x543 => return Opcode::Stvrx128,
        0x603 => return Opcode::Lvlxl128,
        0x643 => return Opcode::Lvrxl128,
        0x703 => return Opcode::Stvlxl128,
        0x743 => return Opcode::Stvrxl128,
        _ => {}
    }

    // 2. VX128_5 (vsldoi128): bit 27 == 1
    if extract_bits(c, 27, 27) == 1 {
        return Opcode::Vsldoi128;
    }

    // 3. VA-form (bits 26..=31)
    match extract_bits(c, 26, 31) {
        32 => return Opcode::Vmhaddshs,
        33 => return Opcode::Vmhraddshs,
        34 => return Opcode::Vmladduhm,
        36 => return Opcode::Vmsumubm,
        37 => return Opcode::Vmsummbm,
        38 => return Opcode::Vmsumuhm,
        39 => return Opcode::Vmsumuhs,
        40 => return Opcode::Vmsumshm,
        41 => return Opcode::Vmsumshs,
        42 => return Opcode::Vsel,
        43 => return Opcode::Vperm,
        44 => return Opcode::Vsldoi,
        46 => return Opcode::Vmaddfp,
        47 => return Opcode::Vnmsubfp,
        _ => {}
    }

    // 4. VC-form (bits 22..=31; bit 21 is Rc)
    match extract_bits(c, 22, 31) {
        6 => return Opcode::Vcmpequb,
        70 => return Opcode::Vcmpequh,
        134 => return Opcode::Vcmpequw,
        198 => return Opcode::Vcmpeqfp,
        454 => return Opcode::Vcmpgefp,
        518 => return Opcode::Vcmpgtub,
        582 => return Opcode::Vcmpgtuh,
        646 => return Opcode::Vcmpgtuw,
        710 => return Opcode::Vcmpgtfp,
        774 => return Opcode::Vcmpgtsb,
        838 => return Opcode::Vcmpgtsh,
        902 => return Opcode::Vcmpgtsw,
        966 => return Opcode::Vcmpbfp,
        _ => {}
    }

    // 5. VX-form (bits 21..=31)
    match extract_bits(c, 21, 31) {
        0 => Opcode::Vaddubm,
        2 => Opcode::Vmaxub,
        4 => Opcode::Vrlb,
        8 => Opcode::Vmuloub,
        10 => Opcode::Vaddfp,
        12 => Opcode::Vmrghb,
        14 => Opcode::Vpkuhum,
        64 => Opcode::Vadduhm,
        66 => Opcode::Vmaxuh,
        68 => Opcode::Vrlh,
        72 => Opcode::Vmulouh,
        74 => Opcode::Vsubfp,
        76 => Opcode::Vmrghh,
        78 => Opcode::Vpkuwum,
        128 => Opcode::Vadduwm,
        130 => Opcode::Vmaxuw,
        132 => Opcode::Vrlw,
        140 => Opcode::Vmrghw,
        142 => Opcode::Vpkuhus,
        206 => Opcode::Vpkuwus,
        258 => Opcode::Vmaxsb,
        260 => Opcode::Vslb,
        264 => Opcode::Vmulosb,
        266 => Opcode::Vrefp,
        268 => Opcode::Vmrglb,
        270 => Opcode::Vpkshus,
        322 => Opcode::Vmaxsh,
        324 => Opcode::Vslh,
        328 => Opcode::Vmulosh,
        330 => Opcode::Vrsqrtefp,
        332 => Opcode::Vmrglh,
        334 => Opcode::Vpkswus,
        384 => Opcode::Vaddcuw,
        386 => Opcode::Vmaxsw,
        388 => Opcode::Vslw,
        394 => Opcode::Vexptefp,
        396 => Opcode::Vmrglw,
        398 => Opcode::Vpkshss,
        452 => Opcode::Vsl,
        458 => Opcode::Vlogefp,
        462 => Opcode::Vpkswss,
        512 => Opcode::Vaddubs,
        514 => Opcode::Vminub,
        516 => Opcode::Vsrb,
        520 => Opcode::Vmuleub,
        522 => Opcode::Vrfin,
        524 => Opcode::Vspltb,
        526 => Opcode::Vupkhsb,
        576 => Opcode::Vadduhs,
        578 => Opcode::Vminuh,
        580 => Opcode::Vsrh,
        584 => Opcode::Vmuleuh,
        586 => Opcode::Vrfiz,
        588 => Opcode::Vsplth,
        590 => Opcode::Vupkhsh,
        640 => Opcode::Vadduws,
        642 => Opcode::Vminuw,
        644 => Opcode::Vsrw,
        650 => Opcode::Vrfip,
        652 => Opcode::Vspltw,
        654 => Opcode::Vupklsb,
        708 => Opcode::Vsr,
        714 => Opcode::Vrfim,
        718 => Opcode::Vupklsh,
        768 => Opcode::Vaddsbs,
        770 => Opcode::Vminsb,
        772 => Opcode::Vsrab,
        776 => Opcode::Vmulesb,
        778 => Opcode::Vcfux,
        780 => Opcode::Vspltisb,
        782 => Opcode::Vpkpx,
        832 => Opcode::Vaddshs,
        834 => Opcode::Vminsh,
        836 => Opcode::Vsrah,
        840 => Opcode::Vmulesh,
        842 => Opcode::Vcfsx,
        844 => Opcode::Vspltish,
        846 => Opcode::Vupkhpx,
        896 => Opcode::Vaddsws,
        898 => Opcode::Vminsw,
        900 => Opcode::Vsraw,
        906 => Opcode::Vctuxs,
        908 => Opcode::Vspltisw,
        970 => Opcode::Vctsxs,
        974 => Opcode::Vupklpx,
        1024 => Opcode::Vsububm,
        1026 => Opcode::Vavgub,
        1028 => Opcode::Vand,
        1034 => Opcode::Vmaxfp,
        1036 => Opcode::Vslo,
        1088 => Opcode::Vsubuhm,
        1090 => Opcode::Vavguh,
        1092 => Opcode::Vandc,
        1098 => Opcode::Vminfp,
        1100 => Opcode::Vsro,
        1152 => Opcode::Vsubuwm,
        1154 => Opcode::Vavguw,
        1156 => Opcode::Vor,
        1220 => Opcode::Vxor,
        1282 => Opcode::Vavgsb,
        1284 => Opcode::Vnor,
        1346 => Opcode::Vavgsh,
        1408 => Opcode::Vsubcuw,
        1410 => Opcode::Vavgsw,
        1536 => Opcode::Vsububs,
        1540 => Opcode::Mfvscr,
        1544 => Opcode::Vsum4ubs,
        1600 => Opcode::Vsubuhs,
        1604 => Opcode::Mtvscr,
        1608 => Opcode::Vsum4shs,
        1664 => Opcode::Vsubuws,
        1672 => Opcode::Vsum2sws,
        1792 => Opcode::Vsubsbs,
        1800 => Opcode::Vsum4sbs,
        1856 => Opcode::Vsubshs,
        1920 => Opcode::Vsubsws,
        1928 => Opcode::Vsumsws,
        _ => Opcode::Unknown,
    }
}

fn decode_op5(c: u32) -> Opcode {
    // VX128_2 (vperm128): bit 22 == 0 and bit 27 == 0
    if extract_bits(c, 22, 22) == 0 && extract_bits(c, 27, 27) == 0 {
        return Opcode::Vperm128;
    }
    let key = (extract_bits(c, 22, 25) << 2) | extract_bits(c, 27, 27);
    match key {
        0x01 => Opcode::Vaddfp128,
        0x05 => Opcode::Vsubfp128,
        0x09 => Opcode::Vmulfp128,
        0x0D => Opcode::Vmaddfp128,
        0x11 => Opcode::Vmaddcfp128,
        0x15 => Opcode::Vnmsubfp128,
        0x19 => Opcode::Vmsum3fp128,
        0x1D => Opcode::Vmsum4fp128,
        0x20 => Opcode::Vpkshss128,
        0x21 => Opcode::Vand128,
        0x24 => Opcode::Vpkshus128,
        0x25 => Opcode::Vandc128,
        0x28 => Opcode::Vpkswss128,
        0x29 => Opcode::Vnor128,
        0x2C => Opcode::Vpkswus128,
        0x2D => Opcode::Vor128,
        0x30 => Opcode::Vpkuhum128,
        0x31 => Opcode::Vxor128,
        0x34 => Opcode::Vpkuhus128,
        0x35 => Opcode::Vsel128,
        0x38 => Opcode::Vpkuwum128,
        0x39 => Opcode::Vslo128,
        0x3C => Opcode::Vpkuwus128,
        0x3D => Opcode::Vsro128,
        _ => Opcode::Unknown,
    }
}

fn decode_op6(c: u32) -> Opcode {
    // 1. VX128_P (vpermwi128)
    let p_key = (extract_bits(c, 21, 22) << 5) | extract_bits(c, 26, 27);
    if p_key == 0x21 {
        return Opcode::Vpermwi128;
    }

    // 2. VX128_4 (vpkd3d128, vrlimi128)
    let k4 = (extract_bits(c, 21, 23) << 4) | extract_bits(c, 26, 27);
    match k4 {
        0x61 => return Opcode::Vpkd3d128,
        0x71 => return Opcode::Vrlimi128,
        _ => {}
    }

    // 3. VX128_3 (unary/convert/splat)
    match extract_bits(c, 21, 27) {
        0x23 => return Opcode::Vcfpsxws128,
        0x27 => return Opcode::Vcfpuxws128,
        0x2B => return Opcode::Vcsxwfp128,
        0x2F => return Opcode::Vcuxwfp128,
        0x33 => return Opcode::Vrfim128,
        0x37 => return Opcode::Vrfin128,
        0x3B => return Opcode::Vrfip128,
        0x3F => return Opcode::Vrfiz128,
        0x63 => return Opcode::Vrefp128,
        0x67 => return Opcode::Vrsqrtefp128,
        0x6B => return Opcode::Vexptefp128,
        0x6F => return Opcode::Vlogefp128,
        0x73 => return Opcode::Vspltw128,
        0x77 => return Opcode::Vspltisw128,
        0x7F => return Opcode::Vupkd3d128,
        _ => {}
    }

    // 4. VX128_R (comparisons)
    let kr = (extract_bits(c, 22, 24) << 3) | extract_bits(c, 27, 27);
    match kr {
        0x00 => return Opcode::Vcmpeqfp128,
        0x08 => return Opcode::Vcmpgefp128,
        0x10 => return Opcode::Vcmpgtfp128,
        0x18 => return Opcode::Vcmpbfp128,
        0x20 => return Opcode::Vcmpequw128,
        _ => {}
    }

    // 5. VX128
    let key = (extract_bits(c, 22, 25) << 2) | extract_bits(c, 27, 27);
    let va128 =
        extract_bits(c, 11, 15) | (extract_bits(c, 26, 26) << 5) | (extract_bits(c, 21, 21) << 6);
    match key {
        0x05 => Opcode::Vrlw128,
        0x0D => Opcode::Vslw128,
        0x15 => Opcode::Vsraw128,
        0x1D => Opcode::Vsrw128,
        0x28 => Opcode::Vmaxfp128,
        0x2C => Opcode::Vminfp128,
        0x30 => Opcode::Vmrghw128,
        0x34 => Opcode::Vmrglw128,
        0x38 => {
            if va128 == 0x60 {
                Opcode::Vupkhsh128
            } else {
                Opcode::Vupkhsb128
            }
        }
        0x3C => {
            if va128 == 0x60 {
                Opcode::Vupklsh128
            } else {
                Opcode::Vupklsb128
            }
        }
        _ => Opcode::Unknown,
    }
}

fn decode_op19(c: u32) -> Opcode {
    match extract_bits(c, 21, 30) {
        0 => Opcode::Mcrf,
        16 => Opcode::Bclr,
        33 => Opcode::Crnor,
        129 => Opcode::Crandc,
        150 => Opcode::Isync,
        193 => Opcode::Crxor,
        225 => Opcode::Crnand,
        257 => Opcode::Crand,
        289 => Opcode::Creqv,
        417 => Opcode::Crorc,
        449 => Opcode::Cror,
        528 => Opcode::Bcctr,
        _ => Opcode::Unknown,
    }
}

fn decode_op30(c: u32) -> Opcode {
    match extract_bits(c, 27, 29) {
        0 => Opcode::Rldicl,
        1 => Opcode::Rldicr,
        2 => Opcode::Rldic,
        3 => Opcode::Rldimi,
        _ => match extract_bits(c, 27, 30) {
            8 => Opcode::Rldcl,
            9 => Opcode::Rldcr,
            _ => Opcode::Unknown,
        },
    }
}

fn decode_op31(c: u32) -> Opcode {
    // XS-form (sradi[.])
    if extract_bits(c, 21, 29) == 413 {
        return Opcode::Sradi;
    }

    let xo10 = extract_bits(c, 21, 30);
    if xo10 == 1014 {
        return if extract_bits(c, 6, 10) == 1 {
            Opcode::Dcbz128
        } else {
            Opcode::Dcbz
        };
    }

    // X / XFX forms (10-bit extended opcode)
    match xo10 {
        0 => return Opcode::Cmp,
        4 => return Opcode::Tw,
        6 => return Opcode::Lvsl,
        7 => return Opcode::Lvebx,
        19 => return Opcode::Mfcr,
        20 => return Opcode::Lwarx,
        21 => return Opcode::Ldx,
        23 => return Opcode::Lwzx,
        24 => return Opcode::Slw,
        26 => return Opcode::Cntlzw,
        27 => return Opcode::Sld,
        28 => return Opcode::And,
        32 => return Opcode::Cmpl,
        38 => return Opcode::Lvsr,
        39 => return Opcode::Lvehx,
        53 => return Opcode::Ldux,
        54 => return Opcode::Dcbst,
        55 => return Opcode::Lwzux,
        58 => return Opcode::Cntlzd,
        60 => return Opcode::Andc,
        68 => return Opcode::Td,
        71 => return Opcode::Lvewx,
        83 => return Opcode::Mfmsr,
        84 => return Opcode::Ldarx,
        86 => return Opcode::Dcbf,
        87 => return Opcode::Lbzx,
        103 => return Opcode::Lvx,
        119 => return Opcode::Lbzux,
        124 => return Opcode::Nor,
        135 => return Opcode::Stvebx,
        144 => return Opcode::Mtcrf,
        146 => return Opcode::Mtmsr,
        149 => return Opcode::Stdx,
        150 => return Opcode::StwcxDot,
        151 => return Opcode::Stwx,
        167 => return Opcode::Stvehx,
        178 => return Opcode::Mtmsrd,
        181 => return Opcode::Stdux,
        183 => return Opcode::Stwux,
        199 => return Opcode::Stvewx,
        214 => return Opcode::StdcxDot,
        215 => return Opcode::Stbx,
        231 => return Opcode::Stvx,
        246 => return Opcode::Dcbtst,
        247 => return Opcode::Stbux,
        278 => return Opcode::Dcbt,
        279 => return Opcode::Lhzx,
        284 => return Opcode::Eqv,
        311 => return Opcode::Lhzux,
        316 => return Opcode::Xor,
        339 => return Opcode::Mfspr,
        341 => return Opcode::Lwax,
        343 => return Opcode::Lhax,
        359 => return Opcode::Lvxl,
        371 => return Opcode::Mftb,
        373 => return Opcode::Lwaux,
        375 => return Opcode::Lhaux,
        407 => return Opcode::Sthx,
        412 => return Opcode::Orc,
        439 => return Opcode::Sthux,
        444 => return Opcode::Or,
        467 => return Opcode::Mtspr,
        470 => return Opcode::Dcbi,
        476 => return Opcode::Nand,
        487 => return Opcode::Stvxl,
        512 => return Opcode::Mcrxr,
        519 => return Opcode::Lvlx,
        532 => return Opcode::Ldbrx,
        533 => return Opcode::Lswx,
        534 => return Opcode::Lwbrx,
        535 => return Opcode::Lfsx,
        536 => return Opcode::Srw,
        539 => return Opcode::Srd,
        551 => return Opcode::Lvrx,
        567 => return Opcode::Lfsux,
        597 => return Opcode::Lswi,
        598 => return Opcode::Sync,
        599 => return Opcode::Lfdx,
        631 => return Opcode::Lfdux,
        647 => return Opcode::Stvlx,
        660 => return Opcode::Stdbrx,
        661 => return Opcode::Stswx,
        662 => return Opcode::Stwbrx,
        663 => return Opcode::Stfsx,
        679 => return Opcode::Stvrx,
        695 => return Opcode::Stfsux,
        725 => return Opcode::Stswi,
        727 => return Opcode::Stfdx,
        759 => return Opcode::Stfdux,
        775 => return Opcode::Lvlxl,
        790 => return Opcode::Lhbrx,
        792 => return Opcode::Sraw,
        794 => return Opcode::Srad,
        807 => return Opcode::Lvrxl,
        824 => return Opcode::Srawi,
        854 => return Opcode::Eieio,
        903 => return Opcode::Stvlxl,
        918 => return Opcode::Sthbrx,
        922 => return Opcode::Extsh,
        935 => return Opcode::Stvrxl,
        954 => return Opcode::Extsb,
        982 => return Opcode::Icbi,
        983 => return Opcode::Stfiwx,
        986 => return Opcode::Extsw,
        _ => {}
    }

    // XO-form (9-bit extended opcode, bit 21 is OE)
    match extract_bits(c, 22, 30) {
        8 => Opcode::Subfc,
        9 => Opcode::Mulhdu,
        10 => Opcode::Addc,
        11 => Opcode::Mulhwu,
        40 => Opcode::Subf,
        73 => Opcode::Mulhd,
        75 => Opcode::Mulhw,
        104 => Opcode::Neg,
        136 => Opcode::Subfe,
        138 => Opcode::Adde,
        200 => Opcode::Subfze,
        202 => Opcode::Addze,
        232 => Opcode::Subfme,
        233 => Opcode::Mulld,
        234 => Opcode::Addme,
        235 => Opcode::Mullw,
        266 => Opcode::Add,
        457 => Opcode::Divdu,
        459 => Opcode::Divwu,
        489 => Opcode::Divd,
        491 => Opcode::Divw,
        _ => Opcode::Unknown,
    }
}

fn decode_op58(c: u32) -> Opcode {
    match extract_bits(c, 30, 31) {
        0 => Opcode::Ld,
        1 => Opcode::Ldu,
        2 => Opcode::Lwa,
        _ => Opcode::Unknown,
    }
}

fn decode_op59(c: u32) -> Opcode {
    match extract_bits(c, 26, 30) {
        18 => Opcode::Fdivs,
        20 => Opcode::Fsubs,
        21 => Opcode::Fadds,
        22 => Opcode::Fsqrts,
        24 => Opcode::Fres,
        25 => Opcode::Fmuls,
        28 => Opcode::Fmsubs,
        29 => Opcode::Fmadds,
        30 => Opcode::Fnmsubs,
        31 => Opcode::Fnmadds,
        _ => Opcode::Unknown,
    }
}

fn decode_op62(c: u32) -> Opcode {
    match extract_bits(c, 30, 31) {
        0 => Opcode::Std,
        1 => Opcode::Stdu,
        _ => Opcode::Unknown,
    }
}

fn decode_op63(c: u32) -> Opcode {
    if extract_bits(c, 26, 26) == 1 {
        match extract_bits(c, 26, 30) {
            18 => Opcode::Fdiv,
            20 => Opcode::Fsub,
            21 => Opcode::Fadd,
            22 => Opcode::Fsqrt,
            23 => Opcode::Fsel,
            25 => Opcode::Fmul,
            26 => Opcode::Frsqrte,
            28 => Opcode::Fmsub,
            29 => Opcode::Fmadd,
            30 => Opcode::Fnmsub,
            31 => Opcode::Fnmadd,
            _ => Opcode::Unknown,
        }
    } else {
        match extract_bits(c, 21, 30) {
            0 => Opcode::Fcmpu,
            12 => Opcode::Frsp,
            14 => Opcode::Fctiw,
            15 => Opcode::Fctiwz,
            32 => Opcode::Fcmpo,
            38 => Opcode::Mtfsb1,
            40 => Opcode::Fneg,
            64 => Opcode::Mcrfs,
            70 => Opcode::Mtfsb0,
            72 => Opcode::Fmr,
            134 => Opcode::Mtfsfi,
            136 => Opcode::Fnabs,
            264 => Opcode::Fabs,
            583 => Opcode::Mffs,
            711 => Opcode::Mtfsf,
            814 => Opcode::Fctid,
            815 => Opcode::Fctidz,
            846 => Opcode::Fcfid,
            _ => Opcode::Unknown,
        }
    }
}
