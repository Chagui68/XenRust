//! Which condition register fields and carries a game reads. Nearly every compare, shift and
//! `add.` sets some, and few of them are ever read again, so translated code skips the others.
//!
//! Calls and jumps to a known address are followed through the whole game, as compilers do pass
//! fields to parts and helpers of their own. For a call through a register only the calling
//! convention is left: no flag is passed, and fields 2 to 4 come back as they were.

use std::collections::BTreeMap;

use xenrust_ppc::{FunctionInfo, Instruction, Opcode, decode};

/// Flags as bits: 0 to 7 are the condition register fields, 8 is the carry.
pub type Flags = u16;
pub const CARRY: Flags = 1 << 8;
pub const ALL: Flags = 0x1FF;
/// The fields that a function gives back as they were.
const SAVED: Flags = 0b1_1100;

/// What is read where functions meet. Empty, every flag counts as read after each function.
#[derive(Debug, Default)]
pub struct FlagUse {
    functions: BTreeMap<u32, Meeting>,
}

#[derive(Debug, Default)]
struct Meeting {
    /// For each instruction, and the end: the flags that it or what it calls reads from there on,
    /// before they are set.
    before: Vec<Flags>,
    /// Those that its callers read once it has returned.
    on_return: Flags,
}

/// A function, its instructions with their addresses, and its switch tables by their `bctr`.
pub struct Code<'a> {
    pub func: &'a FunctionInfo,
    pub insns: Vec<(u32, Instruction)>,
    pub switches: BTreeMap<u32, &'a [u32]>,
}

impl<'a> Code<'a> {
    pub fn new(func: &'a FunctionInfo, code: &[u8]) -> Self {
        let words = code.as_chunks::<4>().0.iter().enumerate();
        Code {
            func,
            insns: words
                .map(|(i, w)| (func.start + 4 * i as u32, decode(u32::from_be_bytes(*w))))
                .collect(),
            switches: (func.switch_tables.iter())
                .map(|t| (t.bctr_addr, t.targets.as_slice()))
                .collect(),
        }
    }
}

/// The flags `insn` reads and those it always sets.
fn read_and_set(insn: Instruction) -> (Flags, Flags) {
    let of_bit = |bit: u8| 1 << ((bit & 31) >> 2);
    let field = |f: u8| 1 << f;
    let dot = Flags::from(insn.rc());
    match insn.opcode {
        Opcode::Bc | Opcode::Bclr | Opcode::Bcctr if insn.rt() & 0x10 == 0 => {
            (of_bit(insn.ra()), 0)
        }
        Opcode::Crand
        | Opcode::Crandc
        | Opcode::Creqv
        | Opcode::Crnand
        | Opcode::Crnor
        | Opcode::Cror
        | Opcode::Crorc
        | Opcode::Crxor => (of_bit(insn.ra()) | of_bit(insn.rb()) | of_bit(insn.rt()), 0),
        Opcode::Mcrf => (field(insn.crfs()), field(insn.crfd())),
        // `mfocrf` names the one field it wants, the first one as the highest bit.
        Opcode::Mfcr if insn.raw & 1 << 20 != 0 => {
            (Flags::from((insn.raw >> 12) as u8).reverse_bits() >> 8, 0)
        }
        Opcode::Mfcr => (ALL & !CARRY, 0),
        Opcode::Mcrxr => (CARRY, 0),
        Opcode::Mfspr if insn.spr() == 1 => (CARRY, 0),
        Opcode::Cmpi
        | Opcode::Cmpli
        | Opcode::Cmp
        | Opcode::Cmpl
        | Opcode::Fcmpu
        | Opcode::Fcmpo => (0, field(insn.crfd())),
        Opcode::Adde
        | Opcode::Addze
        | Opcode::Addme
        | Opcode::Subfe
        | Opcode::Subfze
        | Opcode::Subfme => (CARRY, dot),
        Opcode::Addc
        | Opcode::Subfc
        | Opcode::Sraw
        | Opcode::Srawi
        | Opcode::Srad
        | Opcode::Sradi => (0, CARRY | dot),
        Opcode::Addic | Opcode::Subfic => (0, CARRY),
        Opcode::AddicDot => (0, CARRY | 1),
        Opcode::AndiDot | Opcode::AndisDot => (0, 1),
        Opcode::Vcmpequb
        | Opcode::Vcmpequh
        | Opcode::Vcmpequw
        | Opcode::Vcmpeqfp
        | Opcode::Vcmpgefp
        | Opcode::Vcmpgtub
        | Opcode::Vcmpgtuh
        | Opcode::Vcmpgtuw
        | Opcode::Vcmpgtfp
        | Opcode::Vcmpgtsb
        | Opcode::Vcmpgtsh
        | Opcode::Vcmpgtsw
            if insn.vc_rc() =>
        {
            (0, field(6))
        }
        Opcode::Vcmpeqfp128 | Opcode::Vcmpgefp128 | Opcode::Vcmpgtfp128 | Opcode::Vcmpequw128
            if insn.vx128_rc() =>
        {
            (0, field(6))
        }
        // We don't know what it reads, and translated code goes on after it.
        Opcode::Unknown => (ALL, 0),
        Opcode::StwcxDot | Opcode::StdcxDot => (0, 1),
        Opcode::Add
        | Opcode::Subf
        | Opcode::Neg
        | Opcode::Mullw
        | Opcode::Mulhw
        | Opcode::Mulhwu
        | Opcode::Mulld
        | Opcode::Mulhd
        | Opcode::Mulhdu
        | Opcode::Divw
        | Opcode::Divwu
        | Opcode::Divd
        | Opcode::Divdu
        | Opcode::And
        | Opcode::Andc
        | Opcode::Or
        | Opcode::Orc
        | Opcode::Xor
        | Opcode::Nand
        | Opcode::Nor
        | Opcode::Eqv
        | Opcode::Extsb
        | Opcode::Extsh
        | Opcode::Extsw
        | Opcode::Cntlzw
        | Opcode::Cntlzd
        | Opcode::Slw
        | Opcode::Srw
        | Opcode::Sld
        | Opcode::Srd
        | Opcode::Rlwimi
        | Opcode::Rlwinm
        | Opcode::Rlwnm
        | Opcode::Rldicl
        | Opcode::Rldcl
        | Opcode::Rldicr
        | Opcode::Rldcr
        | Opcode::Rldic
        | Opcode::Rldimi => (0, dot),
        _ => (0, 0),
    }
}

impl FlagUse {
    /// Follows the functions of a game, in the order of their addresses. `imports` are the
    /// addresses of those that XenRust answers itself: they read no flags.
    pub fn of_game<'a>(
        functions: impl DoubleEndedIterator<Item = &'a Code<'a>> + Clone,
        imports: impl Iterator<Item = u32>,
    ) -> Self {
        let imports = imports.map(|start| (start, 1));
        let known = imports.chain(functions.clone().map(|c| (c.func.start, c.insns.len())));
        let mut uses = FlagUse::default();
        for (start, insns) in known {
            uses.functions.entry(start).or_default().before = vec![0; insns + 1];
        }
        // First what each reads by itself, as if nothing were read after it returns: that differs
        // from call to call. What a function reads can depend on the next one, so from the end.
        loop {
            let mut new = false;
            for code in functions.clone().rev() {
                let ReadAfter { before, .. } = uses.read_after(code);
                let known = uses.functions.get_mut(&code.func.start).expect("inserted");
                new |= known.before != before;
                known.before = before;
            }
            if !new {
                break;
            }
        }
        for known in uses.functions.values_mut() {
            known.on_return = SAVED;
        }
        while functions
            .clone()
            .fold(false, |new, c| uses.return_from(c) | new)
        {}
        uses
    }

    /// Adds what is read after the calls in `code`. True when some of it is new.
    fn return_from(&mut self, code: &Code<'_>) -> bool {
        let ReadAfter { before, .. } = self.read_after(code);
        let on_return = self.on_return(code.func.start);
        let calls = code
            .insns
            .iter()
            .enumerate()
            .filter_map(|(i, &(pc, insn))| {
                let target = insn.branch_target(pc)?;
                // A jump out of the function returns to the same callers.
                let read = if insn.lk() { before[i + 1] } else { on_return };
                (insn.lk() || !code.has(target)).then_some((target, read))
            });
        // So does running on into the next one.
        let ends = |&(_, insn): &(u32, Instruction)| insn.is_unconditional_terminator();
        let runs_on = !code.insns.last().is_some_and(ends);
        let next = runs_on.then_some((code.end(), on_return));
        let mut new = false;
        for (target, read) in calls.chain(next) {
            if let Some(f) = self.function_at(target) {
                let on_return = &mut self.functions.get_mut(&f).expect("just found").on_return;
                new |= read & !*on_return != 0;
                *on_return |= read;
            }
        }
        new
    }

    /// The start of the function that the instruction at `pc` is in.
    fn function_at(&self, pc: u32) -> Option<u32> {
        let (&start, known) = self.functions.range(..=pc).next_back()?;
        let words = known.before.len() as u32 - 1;
        (pc.is_multiple_of(4) && pc - start < 4 * words).then_some(start)
    }

    fn on_return(&self, function: u32) -> Flags {
        let known = self.functions.get(&function);
        known.map_or(ALL, |f| f.on_return)
    }

    /// What is read from `target` on, until that function returns.
    fn from(&self, target: u32) -> Flags {
        self.function_at(target).map_or(ALL, |start| {
            self.functions[&start].before[((target - start) / 4) as usize]
        })
    }

    /// For each instruction of `code`, the flags read after it before they are set again.
    pub fn read_after(&self, code: &Code<'_>) -> ReadAfter {
        let insns = &code.insns;
        let start = code.func.start;
        let on_return = self.on_return(start);
        let mut before = vec![0; insns.len() + 1];
        before[insns.len()] = self.from(code.end()) | on_return;
        let mut after = vec![0; insns.len()];
        loop {
            let mut changed = false;
            for (i, &(pc, insn)) in insns.iter().enumerate().rev() {
                let next = before[i + 1];
                let to = |target: u32| match code.has(target) {
                    true => before[((target - start) / 4) as usize],
                    false => self.from(target) | on_return,
                };
                let target = insn.branch_target(pc);
                after[i] = match insn.opcode {
                    // The called function may leave a flag as it is, for us to read.
                    Opcode::B | Opcode::Bc | Opcode::Bclr | Opcode::Bcctr if insn.lk() => {
                        next | target.map_or(0, |t| self.from(t))
                    }
                    Opcode::B | Opcode::Bc | Opcode::Bclr | Opcode::Bcctr => {
                        let read = match code.switches.get(&pc) {
                            Some(cases) => cases.iter().fold(0, |read, &t| read | to(t)),
                            // It may be a switch whose table was not found.
                            None if insn.opcode == Opcode::Bcctr => ALL,
                            None => 0,
                        };
                        let on = insn.opcode != Opcode::B && !insn.is_unconditional_bo();
                        read | target.map_or(on_return, to) | if on { next } else { 0 }
                    }
                    _ => next,
                };
                let (read, set) = read_and_set(insn);
                let now = after[i] & !set | read;
                changed |= now != before[i];
                before[i] = now;
            }
            if !changed {
                return ReadAfter { before, after };
            }
        }
    }
}

impl Code<'_> {
    fn end(&self) -> u32 {
        self.func.start + 4 * self.insns.len() as u32
    }

    fn has(&self, pc: u32) -> bool {
        pc >= self.func.start && pc < self.end() && pc.is_multiple_of(4)
    }
}

/// The flags read later on, for each instruction of a function.
pub struct ReadAfter {
    before: Vec<Flags>,
    after: Vec<Flags>,
}

impl ReadAfter {
    /// After instruction `i` itself, on every way it can go.
    pub fn after(&self, i: usize) -> Flags {
        self.after[i]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xenrust_cpu::{CpuContext, GuestMemory, NoopHooks, StepOutcome, XER_CA, step_instruction};
    use xenrust_ppc::SwitchTable;

    const CMP_CR0: u32 = 0x2C03_0000; // cmpwi cr0, r3, 0
    const CMP_CR2: u32 = 0x2D03_0000;
    const CMP_CR6: u32 = 0x2F03_0000;
    const BEQ_CR0: u32 = 0x4182_0008; // beq cr0, .+8
    const BEQ_CR2: u32 = 0x418A_0008;
    const BEQ_CR6: u32 = 0x419A_0008;
    const NOP: u32 = 0x6000_0000;
    const BLR: u32 = 0x4E80_0020;
    const BCTR: u32 = 0x4E80_0420;
    const BCTRL: u32 = 0x4E80_0421;
    const CR0: Flags = 1;
    const CR2: Flags = 1 << 2;
    const CR6: Flags = 1 << 6;

    fn start(function: usize) -> u32 {
        0x8200_0000 + 0x100 * function as u32
    }

    /// `b` from instruction `at` of one function to another one.
    fn b(from: usize, at: u32, to: usize) -> u32 {
        0x4800_0000 | start(to).wrapping_sub(start(from) + 4 * at) & 0x03FF_FFFC
    }

    fn bl(from: usize, at: u32, to: usize) -> u32 {
        b(from, at, to) | 1
    }

    /// The flags read after each instruction of the functions of a small game.
    fn read_after(game: &[&[u32]]) -> Vec<Vec<Flags>> {
        read_after_switch(game, None)
    }

    /// The same with a switch in the first function, given as its `bctr` and its cases.
    fn read_after_switch(game: &[&[u32]], switch: Option<(u32, &[u32])>) -> Vec<Vec<Flags>> {
        let at = |insn: u32| start(0) + 4 * insn;
        let table = switch.map(|(bctr, cases)| SwitchTable {
            bctr_addr: at(bctr),
            table_addr: 0,
            targets: cases.iter().map(|&case| at(case)).collect(),
        });
        let infos: Vec<_> = (game.iter().enumerate())
            .map(|(i, words)| FunctionInfo {
                start: start(i),
                end: start(i) + 4 * words.len() as u32,
                from_pdata: true,
                is_import_thunk: false,
                direct_calls: Vec::new(),
                switch_tables: table.iter().filter(|_| i == 0).cloned().collect(),
            })
            .collect();
        let code: Vec<_> = (infos.iter().zip(game))
            .map(|(f, words)| {
                let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
                Code::new(f, &bytes)
            })
            .collect();
        let uses = FlagUse::of_game(code.iter(), std::iter::empty());
        code.iter().map(|c| uses.read_after(c).after).collect()
    }

    #[test]
    fn a_flag_is_read_up_to_where_it_is_set_again() {
        let read = read_after(&[&[CMP_CR6, CMP_CR0, CMP_CR6, BEQ_CR6, NOP, BLR]]);
        assert_eq!(
            read[0].iter().map(|r| r & CR6).collect::<Vec<_>>(),
            [0, 0, CR6, 0, 0, 0]
        );
        assert_eq!(read[0][1] & CR0, 0);
        // Both ways of a branch, and round a loop: beq cr6, .-8 reads what the first turn left.
        let read = read_after(&[&[CMP_CR6, BEQ_CR6, CMP_CR0, 0x419A_FFFC, BLR]]);
        assert_eq!(read[0][0] & CR6, CR6);
        assert_eq!(read[0][3] & CR6, CR6);
    }

    #[test]
    fn mfocrf_reads_the_one_field_it_names() {
        for (mfcr, read) in [
            (0x7C70_2026, CR6),
            (0x7C78_0026, CR0),
            (0x7C60_0026, ALL & !CARRY),
        ] {
            assert_eq!(read_and_set(decode(mfcr)), (read, 0));
        }
    }

    #[test]
    fn a_function_gives_back_the_saved_fields_and_what_a_caller_reads() {
        let set = [CMP_CR0, CMP_CR2, CMP_CR6, BLR];
        assert_eq!(read_after(&[&set])[0][2], SAVED);
        let reader = [bl(0, 0, 1), BEQ_CR6, NOP, BLR];
        assert_eq!(read_after(&[&reader, &set])[1][2], SAVED | CR6);
        // Through a function that only jumps on to it, too.
        assert_eq!(
            read_after(&[&reader, &[b(1, 0, 2)], &set])[2][2],
            SAVED | CR6
        );
        // One that runs on into the next.
        let long = [NOP; 0x40];
        assert_eq!(read_after(&[&reader, &long, &set])[2][2], SAVED | CR6);
        // But not one that ends in a jump.
        let mut ends = long;
        ends[0x3F] = BLR;
        assert_eq!(read_after(&[&reader, &ends, &set])[2][2], SAVED);
    }

    #[test]
    fn a_called_function_reads_its_callers_flags() {
        let reader = [BEQ_CR6, NOP, BLR];
        for game in [
            [&[CMP_CR6, bl(0, 1, 1), BLR][..], &reader, &[]],
            [&[CMP_CR6, b(0, 1, 1)], &reader, &[]],
            [&[CMP_CR6, bl(0, 1, 1), BLR], &[b(1, 0, 2)], &reader],
            [&[CMP_CR6, bl(0, 1, 1), BLR], &[NOP; 0x40], &reader],
        ] {
            assert_eq!(read_after(&game)[0][0] & CR6, CR6);
        }
    }

    #[test]
    fn a_switch_reads_what_its_cases_read() {
        // The cases are at 3, at 6 and at 9.
        let reads_cr6 = [BEQ_CR6, NOP, BLR];
        let switch = [
            [CMP_CR0, CMP_CR6, BCTR],
            reads_cr6,
            [BEQ_CR0, NOP, BLR],
            [b(0, 9, 1), NOP, NOP],
        ]
        .concat();
        let game = [&switch[..], &reads_cr6];
        for (cases, wanted) in [
            (&[3][..], CR6),
            (&[6], CR0),
            (&[9], CR6),
            (&[3, 6], CR0 | CR6),
            (&[5, 9, 6, 5], CR0 | CR6),
            (&[5], 0),
        ] {
            let read = read_after_switch(&game, Some((2, cases)));
            assert_eq!(read[0][1] & !SAVED, wanted, "{cases:?}");
        }
    }

    /// Nearly every function calls the helpers that save registers. What one of their callers
    /// reads after such a call is nothing to the others.
    #[test]
    fn what_a_caller_reads_is_not_read_by_the_other_callers() {
        let read = read_after(&[
            &[CMP_CR6, bl(0, 1, 2), BLR],
            &[CMP_CR6, bl(1, 1, 2), BEQ_CR6, NOP, BLR],
            &[NOP, BLR],
        ]);
        assert_eq!(read[0][0] & CR6, 0);
        assert_eq!(read[1][0] & CR6, CR6);
    }

    #[test]
    fn a_call_through_a_register_follows_the_calling_convention() {
        let read = read_after(&[&[CMP_CR6, CMP_CR2, BCTRL, BEQ_CR2, NOP, BLR]]);
        assert_eq!(read[0][1] & (CR2 | CR6), CR2);
    }

    #[test]
    fn what_cannot_be_followed_counts_as_read() {
        // A jump to where there is no code.
        assert_eq!(read_after(&[&[CMP_CR6, b(0, 1, 9)]])[0][1], ALL);
        // A jump through a register: it may be a switch whose table was not found.
        assert_eq!(read_after(&[&[CMP_CR6, BCTR]])[0][0], ALL);
        // An instruction that we don't know, between a compare and its branch in another block.
        // Translated code goes on after it.
        for unknown in [0, 0x0400_0000] {
            assert_eq!(decode(unknown).opcode, Opcode::Unknown);
            let read = read_after(&[&[CMP_CR6, BEQ_CR2, NOP, unknown, BEQ_CR6, NOP, BLR]]);
            assert_eq!(read[0][0], ALL);
            assert_eq!(read[0][3] & CR6, CR6);
        }
        // A function on its own.
        let info = FunctionInfo {
            start: start(0),
            end: start(0) + 8,
            from_pdata: true,
            is_import_thunk: false,
            direct_calls: Vec::new(),
            switch_tables: Vec::new(),
        };
        let code = Code::new(&info, &[CMP_CR2, BLR].map(u32::to_be_bytes).concat());
        assert_eq!(FlagUse::default().read_after(&code).after(0), ALL);
    }

    /// Runs millions of instructions twice in the interpreter, the second time with other values
    /// in the flags that they should not read. That may only show in flags they do not set.
    #[test]
    fn the_interpreter_reads_and_sets_the_same_flags() {
        let mem = GuestMemory::new().unwrap();
        // Any address is one register, or the sum of two, and at most 32 KiB away.
        let data = 0x2000_0000u32;
        for at in [data, 2 * data] {
            mem.commit(at - 0x1_0000, 0x3_0000).unwrap();
        }
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as u32
        };
        let bits = |flags: Flags| {
            let cr = (0..8).filter(|f| flags & 1 << f != 0);
            let ca = if flags & CARRY != 0 { XER_CA } else { 0 };
            (cr.fold(0u32, |all, f| all | 0xF000_0000 >> (4 * f)), ca)
        };
        let mut seen = std::collections::HashSet::new();
        for _ in 0..3_000_000 {
            let mut raw = random();
            if raw >> 26 >= 32 {
                raw |= 1 << 16; // an address of its own is outside of our memory
            }
            let insn = decode(raw);
            let (read, set) = read_and_set(insn);
            let registers = [(); 32].map(|()| u64::from(data + (random() & 0x7FF8)));
            let (old_cr, old_xer) = (random(), random() & 0xE000_007F);
            let with = |cr, xer| {
                let mut ctx = CpuContext::new(mem.base_ptr(), std::ptr::null_mut());
                (ctx.r, ctx.cr, ctx.xer) = (registers, cr, xer);
                ctx
            };
            let (cr, ca) = bits(!read);
            let mut a = with(old_cr, old_xer);
            let mut b = with(old_cr ^ random() & cr, old_xer ^ random() & ca);
            let run = |ctx: &mut CpuContext| {
                let mut hooks = NoopHooks { tick: 0x42 };
                match step_instruction(ctx, &mem, &mut hooks, 0x8200_0000, raw) {
                    StepOutcome::Continue(next) => Some(next),
                    _ => None,
                }
            };
            let next = (run(&mut a), run(&mut b));
            assert_eq!(next.0, next.1, "{raw:08X} {insn:?}");
            if next.0.is_none() {
                continue;
            }
            seen.insert(insn.opcode);
            if insn.opcode == Opcode::Mfcr {
                let (wanted, _) = bits(read);
                a.r[usize::from(insn.rt())] &= u64::from(wanted);
                b.r[usize::from(insn.rt())] &= u64::from(wanted);
            }
            let (cr, ca) = bits(set);
            let left = |c: &CpuContext| (c.r, c.vr, c.f.map(f64::to_bits), c.lr, c.ctr);
            let flags = |c: &CpuContext| (c.cr & cr, c.xer & (ca | !XER_CA), c.fpscr, c.vscr);
            assert!(
                left(&a) == left(&b),
                "{raw:08X} {insn:?} reads more than {read:#X}"
            );
            assert_eq!(
                flags(&a),
                flags(&b),
                "{raw:08X} {insn:?} sets less than {set:#X}"
            );
        }
        assert!(seen.len() > 450, "only {} opcodes were tried", seen.len());
    }
}
