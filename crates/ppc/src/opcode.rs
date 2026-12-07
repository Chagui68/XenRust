use std::fmt;

/// Every Xenon PowerPC instruction opcode decoded by XenRust (integer, branch, CR, SPR,
/// load/store, FPU, AltiVec, and Xbox 360 VMX128).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Opcode {
    Unknown,

    // --- Branches & system calls ---
    B,
    Bc,
    Bclr,
    Bcctr,
    Sc,
    Twi,
    Tdi,
    Tw,
    Td,

    // --- Condition register & synchronization ---
    Mcrf,
    Crnor,
    Crandc,
    Crxor,
    Crnand,
    Crand,
    Creqv,
    Crorc,
    Cror,
    Mfcr,
    Mtcrf,
    Mcrxr,
    Mfspr,
    Mtspr,
    Mftb,
    Mfmsr,
    Mtmsr,
    Mtmsrd,
    Isync,
    Sync,
    Eieio,

    // --- Cache & memory hints ---
    Dcbz,
    Dcbz128,
    Dcbf,
    Dcbst,
    Dcbt,
    Dcbtst,
    Dcbi,
    Icbi,

    // --- Integer immediate & arithmetic ---
    Addi,
    Addis,
    Addic,
    AddicDot,
    Subfic,
    Mulli,
    Cmpi,
    Cmpli,
    Cmp,
    Cmpl,
    Ori,
    Oris,
    Xori,
    Xoris,
    AndiDot,
    AndisDot,

    // --- Integer XO arithmetic ---
    Add,
    Addc,
    Adde,
    Addme,
    Addze,
    Subf,
    Subfc,
    Subfe,
    Subfme,
    Subfze,
    Neg,
    Mullw,
    Mulhw,
    Mulhwu,
    Mulld,
    Mulhd,
    Mulhdu,
    Divw,
    Divwu,
    Divd,
    Divdu,

    // --- Integer logical, sign-extend, bit count, shifts & rotates ---
    And,
    Andc,
    Or,
    Orc,
    Xor,
    Nand,
    Nor,
    Eqv,
    Extsb,
    Extsh,
    Extsw,
    Cntlzw,
    Cntlzd,
    Slw,
    Srw,
    Sraw,
    Srawi,
    Sld,
    Srd,
    Srad,
    Sradi,
    Rlwimi,
    Rlwinm,
    Rlwnm,
    Rldicl,
    Rldicr,
    Rldic,
    Rldimi,
    Rldcl,
    Rldcr,

    // --- Integer loads & stores ---
    Lbz,
    Lbzu,
    Lbzx,
    Lbzux,
    Lhz,
    Lhzu,
    Lhzx,
    Lhzux,
    Lha,
    Lhau,
    Lhax,
    Lhaux,
    Lwz,
    Lwzu,
    Lwzx,
    Lwzux,
    Lwa,
    Lwax,
    Lwaux,
    Ld,
    Ldu,
    Ldx,
    Ldux,
    Lhbrx,
    Lwbrx,
    Ldbrx,
    Lwarx,
    Ldarx,
    Lmw,
    Lswi,
    Lswx,

    Stb,
    Stbu,
    Stbx,
    Stbux,
    Sth,
    Sthu,
    Sthx,
    Sthux,
    Stw,
    Stwu,
    Stwx,
    Stwux,
    Std,
    Stdu,
    Stdx,
    Stdux,
    Sthbrx,
    Stwbrx,
    Stdbrx,
    StwcxDot,
    StdcxDot,
    Stmw,
    Stswi,
    Stswx,

    // --- Floating-point loads & stores ---
    Lfs,
    Lfsu,
    Lfsx,
    Lfsux,
    Lfd,
    Lfdu,
    Lfdx,
    Lfdux,
    Stfs,
    Stfsu,
    Stfsx,
    Stfsux,
    Stfd,
    Stfdu,
    Stfdx,
    Stfdux,
    Stfiwx,

    // --- Single-precision FPU (op 59) ---
    Fdivs,
    Fsubs,
    Fadds,
    Fsqrts,
    Fres,
    Fmuls,
    Fmsubs,
    Fmadds,
    Fnmsubs,
    Fnmadds,

    // --- Double-precision FPU & FPSCR (op 63) ---
    Fcmpu,
    Fcmpo,
    Frsp,
    Fctiw,
    Fctiwz,
    Fctid,
    Fctidz,
    Fcfid,
    Fneg,
    Fmr,
    Fnabs,
    Fabs,
    Fdiv,
    Fsub,
    Fadd,
    Fsqrt,
    Fsel,
    Fmul,
    Frsqrte,
    Fmsub,
    Fmadd,
    Fnmsub,
    Fnmadd,
    Mffs,
    Mtfsf,
    Mtfsfi,
    Mtfsb0,
    Mtfsb1,
    Mcrfs,

    // --- Standard AltiVec / VMX memory (op 31) ---
    Lvsl,
    Lvsr,
    Lvebx,
    Lvehx,
    Lvewx,
    Lvx,
    Lvxl,
    Lvlx,
    Lvlxl,
    Lvrx,
    Lvrxl,
    Stvebx,
    Stvehx,
    Stvewx,
    Stvx,
    Stvxl,
    Stvlx,
    Stvlxl,
    Stvrx,
    Stvrxl,

    // --- Standard AltiVec / VMX (op 4) ---
    Vaddubm,
    Vadduhm,
    Vadduwm,
    Vaddcuw,
    Vaddubs,
    Vadduhs,
    Vadduws,
    Vaddsbs,
    Vaddshs,
    Vaddsws,
    Vaddfp,
    Vsububm,
    Vsubuhm,
    Vsubuwm,
    Vsubcuw,
    Vsububs,
    Vsubuhs,
    Vsubuws,
    Vsubsbs,
    Vsubshs,
    Vsubsws,
    Vsubfp,
    Vmaxub,
    Vmaxuh,
    Vmaxuw,
    Vmaxsb,
    Vmaxsh,
    Vmaxsw,
    Vmaxfp,
    Vminub,
    Vminuh,
    Vminuw,
    Vminsb,
    Vminsh,
    Vminsw,
    Vminfp,
    Vavgub,
    Vavguh,
    Vavguw,
    Vavgsb,
    Vavgsh,
    Vavgsw,
    Vrlb,
    Vrlh,
    Vrlw,
    Vslb,
    Vslh,
    Vslw,
    Vsl,
    Vslo,
    Vsrb,
    Vsrh,
    Vsrw,
    Vsr,
    Vsro,
    Vsrab,
    Vsrah,
    Vsraw,
    Vand,
    Vandc,
    Vor,
    Vxor,
    Vnor,
    Vmuloub,
    Vmulouh,
    Vmulosb,
    Vmulosh,
    Vmuleub,
    Vmuleuh,
    Vmulesb,
    Vmulesh,
    Vmhaddshs,
    Vmhraddshs,
    Vmladduhm,
    Vmsumubm,
    Vmsummbm,
    Vmsumuhm,
    Vmsumuhs,
    Vmsumshm,
    Vmsumshs,
    Vsum4ubs,
    Vsum4shs,
    Vsum4sbs,
    Vsum2sws,
    Vsumsws,
    Vmaddfp,
    Vnmsubfp,
    Vrefp,
    Vrsqrtefp,
    Vexptefp,
    Vlogefp,
    Vrfin,
    Vrfiz,
    Vrfip,
    Vrfim,
    Vcfux,
    Vcfsx,
    Vctuxs,
    Vctsxs,
    Vmrghb,
    Vmrghh,
    Vmrghw,
    Vmrglb,
    Vmrglh,
    Vmrglw,
    Vpkuhum,
    Vpkuwum,
    Vpkuhus,
    Vpkuwus,
    Vpkshus,
    Vpkswus,
    Vpkshss,
    Vpkswss,
    Vpkpx,
    Vupkhsb,
    Vupkhsh,
    Vupklsb,
    Vupklsh,
    Vupkhpx,
    Vupklpx,
    Vspltb,
    Vsplth,
    Vspltw,
    Vspltisb,
    Vspltish,
    Vspltisw,
    Vsel,
    Vperm,
    Vsldoi,
    Vcmpequb,
    Vcmpequh,
    Vcmpequw,
    Vcmpeqfp,
    Vcmpgefp,
    Vcmpgtub,
    Vcmpgtuh,
    Vcmpgtuw,
    Vcmpgtfp,
    Vcmpgtsb,
    Vcmpgtsh,
    Vcmpgtsw,
    Vcmpbfp,
    Mfvscr,
    Mtvscr,

    // --- Xenon VMX128 (ops 4, 5, 6) ---
    Lvsl128,
    Lvsr128,
    Lvewx128,
    Lvx128,
    Lvxl128,
    Lvlx128,
    Lvlxl128,
    Lvrx128,
    Lvrxl128,
    Stvewx128,
    Stvx128,
    Stvxl128,
    Stvlx128,
    Stvlxl128,
    Stvrx128,
    Stvrxl128,
    Vsldoi128,
    Vperm128,
    Vaddfp128,
    Vsubfp128,
    Vmulfp128,
    Vmaddfp128,
    Vmaddcfp128,
    Vnmsubfp128,
    Vmsum3fp128,
    Vmsum4fp128,
    Vpkshss128,
    Vpkshus128,
    Vpkswss128,
    Vpkswus128,
    Vpkuhum128,
    Vpkuhus128,
    Vpkuwum128,
    Vpkuwus128,
    Vand128,
    Vandc128,
    Vnor128,
    Vor128,
    Vxor128,
    Vsel128,
    Vslo128,
    Vsro128,
    Vpermwi128,
    Vpkd3d128,
    Vrlimi128,
    Vcfpsxws128,
    Vcfpuxws128,
    Vcsxwfp128,
    Vcuxwfp128,
    Vrfim128,
    Vrfin128,
    Vrfip128,
    Vrfiz128,
    Vrefp128,
    Vrsqrtefp128,
    Vexptefp128,
    Vlogefp128,
    Vspltw128,
    Vspltisw128,
    Vupkd3d128,
    Vcmpeqfp128,
    Vcmpgefp128,
    Vcmpgtfp128,
    Vcmpbfp128,
    Vcmpequw128,
    Vrlw128,
    Vslw128,
    Vsraw128,
    Vsrw128,
    Vmaxfp128,
    Vminfp128,
    Vmrghw128,
    Vmrglw128,
    Vupkhsb128,
    Vupkhsh128,
    Vupklsb128,
    Vupklsh128,
}

impl Opcode {
    pub const fn is_branch(self) -> bool {
        matches!(self, Self::B | Self::Bc | Self::Bclr | Self::Bcctr)
    }

    pub const fn is_vmx128(self) -> bool {
        matches!(
            self,
            Self::Lvsl128
                | Self::Lvsr128
                | Self::Lvewx128
                | Self::Lvx128
                | Self::Lvxl128
                | Self::Lvlx128
                | Self::Lvlxl128
                | Self::Lvrx128
                | Self::Lvrxl128
                | Self::Stvewx128
                | Self::Stvx128
                | Self::Stvxl128
                | Self::Stvlx128
                | Self::Stvlxl128
                | Self::Stvrx128
                | Self::Stvrxl128
                | Self::Vsldoi128
                | Self::Vperm128
                | Self::Vaddfp128
                | Self::Vsubfp128
                | Self::Vmulfp128
                | Self::Vmaddfp128
                | Self::Vmaddcfp128
                | Self::Vnmsubfp128
                | Self::Vmsum3fp128
                | Self::Vmsum4fp128
                | Self::Vpkshss128
                | Self::Vpkshus128
                | Self::Vpkswss128
                | Self::Vpkswus128
                | Self::Vpkuhum128
                | Self::Vpkuhus128
                | Self::Vpkuwum128
                | Self::Vpkuwus128
                | Self::Vand128
                | Self::Vandc128
                | Self::Vnor128
                | Self::Vor128
                | Self::Vxor128
                | Self::Vsel128
                | Self::Vslo128
                | Self::Vsro128
                | Self::Vpermwi128
                | Self::Vpkd3d128
                | Self::Vrlimi128
                | Self::Vcfpsxws128
                | Self::Vcfpuxws128
                | Self::Vcsxwfp128
                | Self::Vcuxwfp128
                | Self::Vrfim128
                | Self::Vrfin128
                | Self::Vrfip128
                | Self::Vrfiz128
                | Self::Vrefp128
                | Self::Vrsqrtefp128
                | Self::Vexptefp128
                | Self::Vlogefp128
                | Self::Vspltw128
                | Self::Vspltisw128
                | Self::Vupkd3d128
                | Self::Vcmpeqfp128
                | Self::Vcmpgefp128
                | Self::Vcmpgtfp128
                | Self::Vcmpbfp128
                | Self::Vcmpequw128
                | Self::Vrlw128
                | Self::Vslw128
                | Self::Vsraw128
                | Self::Vsrw128
                | Self::Vmaxfp128
                | Self::Vminfp128
                | Self::Vmrghw128
                | Self::Vmrglw128
                | Self::Vupkhsb128
                | Self::Vupkhsh128
                | Self::Vupklsb128
                | Self::Vupklsh128
        )
    }
}

impl fmt::Display for Opcode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
