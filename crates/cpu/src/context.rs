use std::ffi::c_void;
use std::mem::offset_of;

/// Guest Xenon PowerPC thread context, laid out with stable C ABI offsets for Cranelift codegen.
#[repr(C, align(16))]
pub struct CpuContext {
    /// 32 64-bit General Purpose Registers (`r0..r31`).
    pub r: [u64; 32],
    /// 32 64-bit IEEE-754 Floating Point Registers (`f0..f31`).
    pub f: [f64; 32],
    /// 128 128-bit VMX128 vector registers (`v0..v127`), stored as 4 host-endian 32-bit lanes `[X, Y, Z, W]`.
    pub vr: [[u32; 4]; 128],
    /// Link Register (SPR 8).
    pub lr: u64,
    /// Count Register (SPR 9).
    pub ctr: u64,
    /// Condition Register (`CR0` in bits 31..=28, `CR7` in bits 3..=0).
    pub cr: u32,
    /// Fixed-Point Exception Register (`SO` bit 31, `OV` bit 30, `CA` bit 29).
    pub xer: u32,
    /// Floating-Point Status and Control Register.
    pub fpscr: u32,
    /// Vector Status and Control Register.
    pub vscr: u32,
    /// Atomic reservation address (`lwarx`/`ldarx`).
    pub reserve_addr: u64,
    /// Atomic reservation value snapshot.
    pub reserve_val: u64,
    /// Non-zero when a load-linked reservation is active.
    pub reserve_valid: u32,
    /// Reserved padding for 8-byte alignment.
    pub _pad: u32,
    /// Current guest program counter (updated by interpreter and fault/halt paths).
    pub pc: u32,
    /// Non-zero when guest execution has halted (exit, trap, or missing static target).
    pub halted: u32,
    /// Opaque host pointer to the active XenRust runtime (kernel, GPU, indirect dispatch).
    pub runtime: *mut c_void,
    /// Base pointer of the reserved 4 GiB guest virtual address space.
    pub mem_base: *mut u8,
}

/// Stable byte offsets inside `CpuContext`, used directly by Cranelift IR codegen.
pub mod ctx_offset {
    use super::*;

    pub const R: i32 = offset_of!(CpuContext, r) as i32;
    pub const F: i32 = offset_of!(CpuContext, f) as i32;
    pub const VR: i32 = offset_of!(CpuContext, vr) as i32;
    pub const LR: i32 = offset_of!(CpuContext, lr) as i32;
    pub const CTR: i32 = offset_of!(CpuContext, ctr) as i32;
    pub const CR: i32 = offset_of!(CpuContext, cr) as i32;
    pub const XER: i32 = offset_of!(CpuContext, xer) as i32;
    pub const FPSCR: i32 = offset_of!(CpuContext, fpscr) as i32;
    pub const VSCR: i32 = offset_of!(CpuContext, vscr) as i32;
    pub const RESERVE_ADDR: i32 = offset_of!(CpuContext, reserve_addr) as i32;
    pub const RESERVE_VAL: i32 = offset_of!(CpuContext, reserve_val) as i32;
    pub const RESERVE_VALID: i32 = offset_of!(CpuContext, reserve_valid) as i32;
    pub const PC: i32 = offset_of!(CpuContext, pc) as i32;
    pub const HALTED: i32 = offset_of!(CpuContext, halted) as i32;
    pub const RUNTIME: i32 = offset_of!(CpuContext, runtime) as i32;
    pub const MEM_BASE: i32 = offset_of!(CpuContext, mem_base) as i32;

    #[inline]
    pub const fn gpr(n: u8) -> i32 {
        R + (n as i32) * 8
    }

    #[inline]
    pub const fn fpr(n: u8) -> i32 {
        F + (n as i32) * 8
    }

    #[inline]
    pub const fn vr(n: u8) -> i32 {
        VR + (n as i32) * 16
    }
}

pub const XER_SO: u32 = 0x8000_0000;
pub const XER_OV: u32 = 0x4000_0000;
pub const XER_CA: u32 = 0x2000_0000;

impl Default for CpuContext {
    fn default() -> Self {
        Self::new(std::ptr::null_mut(), std::ptr::null_mut())
    }
}

impl CpuContext {
    pub fn new(mem_base: *mut u8, runtime: *mut c_void) -> Self {
        Self {
            r: [0; 32],
            f: [0.0; 32],
            vr: [[0; 4]; 128],
            lr: 0,
            ctr: 0,
            cr: 0,
            xer: 0,
            fpscr: 0,
            vscr: 0,
            reserve_addr: 0,
            reserve_val: 0,
            reserve_valid: 0,
            _pad: 0,
            pc: 0,
            halted: 0,
            runtime,
            mem_base,
        }
    }

    /// Reads 4-bit CR field `field` (`0..=7`), returning `0..=15` (bits LT=8, GT=4, EQ=2, SO=1).
    #[inline]
    pub const fn cr_field(&self, field: u8) -> u8 {
        let shift = (7 - (field & 7)) * 4;
        ((self.cr >> shift) & 0xF) as u8
    }

    /// Writes 4-bit CR field `field` (`0..=7`).
    #[inline]
    pub fn set_cr_field(&mut self, field: u8, val: u8) {
        let shift = (7 - (field & 7)) * 4;
        self.cr = (self.cr & !(0xFu32 << shift)) | (u32::from(val & 0xF) << shift);
    }

    /// Reads a single CR bit `bi` (`0..=31`, IBM MSB-0 bit numbering).
    #[inline]
    pub const fn cr_bit(&self, bi: u8) -> bool {
        ((self.cr >> (31 - (bi & 31))) & 1) != 0
    }

    /// Writes a single CR bit `bi` (`0..=31`, IBM MSB-0 bit numbering).
    #[inline]
    pub fn set_cr_bit(&mut self, bi: u8, val: bool) {
        let mask = 1u32 << (31 - (bi & 31));
        if val {
            self.cr |= mask;
        } else {
            self.cr &= !mask;
        }
    }

    #[inline]
    pub const fn xer_so(&self) -> bool {
        (self.xer & XER_SO) != 0
    }

    #[inline]
    pub const fn xer_ca(&self) -> bool {
        (self.xer & XER_CA) != 0
    }

    #[inline]
    pub fn set_xer_ca(&mut self, carry: bool) {
        if carry {
            self.xer |= XER_CA;
        } else {
            self.xer &= !XER_CA;
        }
    }

    #[inline]
    pub fn set_xer_ov(&mut self, overflow: bool) {
        if overflow {
            self.xer |= XER_OV | XER_SO;
        } else {
            self.xer &= !XER_OV;
        }
    }

    /// Updates CR0 for a result in Xbox 360 32-bit computation mode (`MSR.SF = 0`):
    /// signed 32-bit compare of the low word against 0, copying `XER[SO]`.
    #[inline]
    pub fn update_cr0(&mut self, result: u64) {
        let s = result as i32;
        let mut bits = if s < 0 {
            0b1000
        } else if s > 0 {
            0b0100
        } else {
            0b0010
        };
        if self.xer_so() {
            bits |= 0b0001;
        }
        self.set_cr_field(0, bits);
    }

    /// Compares two signed values and writes CR field `crfd`.
    #[inline]
    pub fn set_cr_signed(&mut self, crfd: u8, a: i64, b: i64) {
        let mut bits = if a < b {
            0b1000
        } else if a > b {
            0b0100
        } else {
            0b0010
        };
        if self.xer_so() {
            bits |= 0b0001;
        }
        self.set_cr_field(crfd, bits);
    }

    /// Compares two unsigned values and writes CR field `crfd`.
    #[inline]
    pub fn set_cr_unsigned(&mut self, crfd: u8, a: u64, b: u64) {
        let mut bits = if a < b {
            0b1000
        } else if a > b {
            0b0100
        } else {
            0b0010
        };
        if self.xer_so() {
            bits |= 0b0001;
        }
        self.set_cr_field(crfd, bits);
    }

    /// Compares two floats and writes CR field `crfd` (LT=8, GT=4, EQ=2, UN=1).
    #[inline]
    pub fn set_cr_float(&mut self, crfd: u8, a: f64, b: f64) {
        let bits = if a.is_nan() || b.is_nan() {
            0b0001
        } else if a < b {
            0b1000
        } else if a > b {
            0b0100
        } else {
            0b0010
        };
        self.set_cr_field(crfd, bits);
    }

    /// Reads vector register `idx` as 4 `f32` lanes `[X, Y, Z, W]`.
    #[inline]
    pub fn vr_f32(&self, idx: u8) -> [f32; 4] {
        let w = self.vr[usize::from(idx & 127)];
        [
            f32::from_bits(w[0]),
            f32::from_bits(w[1]),
            f32::from_bits(w[2]),
            f32::from_bits(w[3]),
        ]
    }

    /// Writes 4 `f32` lanes `[X, Y, Z, W]` into vector register `idx`.
    #[inline]
    pub fn set_vr_f32(&mut self, idx: u8, v: [f32; 4]) {
        self.vr[usize::from(idx & 127)] = [
            v[0].to_bits(),
            v[1].to_bits(),
            v[2].to_bits(),
            v[3].to_bits(),
        ];
    }

    /// Reads vector register `idx` as 16 big-endian bytes (byte 0 = MSB of lane 0).
    #[inline]
    pub fn vr_bytes(&self, idx: u8) -> [u8; 16] {
        let w = self.vr[usize::from(idx & 127)];
        let b0 = w[0].to_be_bytes();
        let b1 = w[1].to_be_bytes();
        let b2 = w[2].to_be_bytes();
        let b3 = w[3].to_be_bytes();
        [
            b0[0], b0[1], b0[2], b0[3], b1[0], b1[1], b1[2], b1[3], b2[0], b2[1], b2[2], b2[3],
            b3[0], b3[1], b3[2], b3[3],
        ]
    }

    /// Writes 16 big-endian bytes into vector register `idx`.
    #[inline]
    pub fn set_vr_bytes(&mut self, idx: u8, b: [u8; 16]) {
        self.vr[usize::from(idx & 127)] = [
            u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
            u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
            u32::from_be_bytes([b[8], b[9], b[10], b[11]]),
            u32::from_be_bytes([b[12], b[13], b[14], b[15]]),
        ];
    }
}
