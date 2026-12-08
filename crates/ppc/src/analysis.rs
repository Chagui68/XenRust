use std::collections::{BTreeMap, BTreeSet, VecDeque};

use xenrust_xex::XexImage;

use crate::decode::decode;
use crate::opcode::Opcode;

/// One 8-byte entry from the Xbox 360 `.pdata` unwind table (big-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdataEntry {
    pub begin_address: u32,
    pub unwind_word: u32,
    /// Prolog instruction count (`unwind_word & 0xFF`).
    pub prolog_len: u8,
    /// Function instruction count (`(unwind_word >> 8) & 0x3F_FFFF`).
    pub function_len: u32,
    /// Whether this function has an exception handler flag (`bit 31`).
    pub has_exception_handler: bool,
}

impl PdataEntry {
    /// End address implied by `begin_address + function_len * 4` (if `function_len > 0`).
    pub const fn end_address(&self) -> Option<u32> {
        if self.function_len == 0 {
            None
        } else {
            self.begin_address.checked_add(self.function_len * 4)
        }
    }
}

/// A discovered jump/switch table feeding an indirect `bctr` branch inside a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchTable {
    /// Address of the `bctr` instruction.
    pub bctr_addr: u32,
    /// Base guest address of the jump table in `.text` or `.rdata`.
    pub table_addr: u32,
    /// Resolved case target addresses within the enclosing function.
    pub targets: Vec<u32>,
}

/// Discovered metadata for a single PowerPC function in `.text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionInfo {
    pub start: u32,
    pub end: u32,
    pub from_pdata: bool,
    pub is_import_thunk: bool,
    pub direct_calls: Vec<u32>,
    pub switch_tables: Vec<SwitchTable>,
}

/// Complete static function and call-graph analysis of an Xbox 360 XEX2 executable.
#[derive(Debug, Clone)]
pub struct BinaryAnalysis {
    pub text_start: u32,
    pub text_end: u32,
    pub pdata_entries: Vec<PdataEntry>,
    pub functions: BTreeMap<u32, FunctionInfo>,
    pub import_thunks: BTreeMap<u32, (String, u16)>,
}

/// Parses `.pdata` (big-endian 8-byte `RUNTIME_FUNCTION` records) inside `xex`.
pub fn parse_pdata(xex: &XexImage) -> Vec<PdataEntry> {
    let Some(pdata) = xex.section_bytes(".pdata") else {
        return Vec::new();
    };
    let Some(text) = xex.pe_info.section(".text") else {
        return Vec::new();
    };
    let text_start = text.virtual_address;
    let text_end = text_start.saturating_add(text.virtual_size);

    let mut entries = Vec::with_capacity(pdata.len() / 8);
    for chunk in pdata.as_chunks::<8>().0 {
        let begin_address = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let unwind_word = u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        if begin_address == 0 {
            break;
        }
        if begin_address < text_start || begin_address >= text_end || (begin_address & 3) != 0 {
            continue;
        }
        let prolog_len = (unwind_word & 0xFF) as u8;
        let function_len = (unwind_word >> 8) & 0x003F_FFFF;
        let has_exception_handler = (unwind_word & 0x8000_0000) != 0;
        entries.push(PdataEntry {
            begin_address,
            unwind_word,
            prolog_len,
            function_len,
            has_exception_handler,
        });
    }
    entries
}

/// Discovers all functions, switch tables, and direct call edges in a loaded `XexImage`.
pub fn analyze_binary(xex: &XexImage) -> BinaryAnalysis {
    let text_sec = xex.pe_info.section(".text");
    let (text_start, text_end) = match text_sec {
        Some(s) => (
            s.virtual_address,
            s.virtual_address.saturating_add(s.virtual_size),
        ),
        None => (0, 0),
    };

    let pdata_entries = parse_pdata(xex);

    let mut import_thunks = BTreeMap::new();
    for lib in &xex.import_libraries {
        for imp in &lib.imports {
            if let Some(thunk) = imp.thunk_address {
                import_thunks.insert(thunk, (lib.name.clone(), imp.ordinal));
            }
        }
    }

    // Seed function starts from .pdata, entry point, import thunks, direct `bl`, and external tail `b`.
    let mut pdata_map: BTreeMap<u32, PdataEntry> = BTreeMap::new();
    let mut pdata_ranges: Vec<(u32, u32)> = Vec::with_capacity(pdata_entries.len());
    let mut seeds: BTreeSet<u32> = BTreeSet::new();

    for &entry in &pdata_entries {
        pdata_map.insert(entry.begin_address, entry);
        seeds.insert(entry.begin_address);
        if let Some(end) = entry.end_address()
            && end > entry.begin_address
            && end <= text_end
        {
            pdata_ranges.push((entry.begin_address, end));
        }
    }
    pdata_ranges.sort_unstable();

    let ep = xex.entry_point();
    if ep >= text_start && ep < text_end {
        seeds.insert(ep);
    }
    for &thunk in import_thunks.keys() {
        if thunk >= text_start && thunk < text_end {
            seeds.insert(thunk);
        }
    }

    // Scan `.text` for `bl` and external tail-call `b` targets to catch helper stubs
    // omitted from `.pdata` (e.g., `__savegprlr_*`, `__restgprlr_*`, thunks, leaf helpers).
    if let Some(text_bytes) = xex.section_bytes(".text") {
        for (idx, word_bytes) in text_bytes.as_chunks::<4>().0.iter().enumerate() {
            let cia = text_start + (idx as u32) * 4;
            let raw = u32::from_be_bytes(*word_bytes);
            let insn = decode(raw);
            if insn.opcode == Opcode::B
                && let Some(target) = insn.branch_target(cia)
                && target >= text_start
                && target < text_end
                && (target & 3) == 0
            {
                if insn.lk() {
                    seeds.insert(target);
                } else {
                    let caller_range = enclosing_pdata_range(&pdata_ranges, cia);
                    let is_external_tail = match caller_range {
                        Some((cs, ce)) => target < cs || target >= ce,
                        None => enclosing_pdata_range(&pdata_ranges, target).is_some(),
                    };
                    if is_external_tail {
                        seeds.insert(target);
                    }
                }
            }
        }
    }

    // Build ordered boundaries so non-.pdata functions stop cleanly at the next known start,
    // while mid-function entries inside a `.pdata` range (e.g., `__savegprlr_15..31`) compile
    // straight through to the enclosing `.pdata` end.
    let ordered_starts: Vec<u32> = seeds.iter().copied().collect();
    let mut functions = BTreeMap::new();

    for (i, &start) in ordered_starts.iter().enumerate() {
        let next_start = ordered_starts.get(i + 1).copied().unwrap_or(text_end);
        let is_import_thunk = import_thunks.contains_key(&start);

        if is_import_thunk {
            functions.insert(
                start,
                FunctionInfo {
                    start,
                    end: (start + 16).min(next_start),
                    from_pdata: pdata_map.contains_key(&start),
                    is_import_thunk: true,
                    direct_calls: Vec::new(),
                    switch_tables: Vec::new(),
                },
            );
            continue;
        }

        let pdata_end = pdata_map
            .get(&start)
            .and_then(PdataEntry::end_address)
            .filter(|&e| e > start && e <= text_end);

        let enclosing_end = enclosing_pdata_range(&pdata_ranges, start)
            .map(|(_, e)| e)
            .filter(|&e| e > start && e <= text_end);

        let hard_limit = match (pdata_end, enclosing_end) {
            (Some(pe), _) => pe,
            (None, Some(ee)) => ee,
            (None, None) => next_start,
        };

        let (end, direct_calls, switch_tables) = scan_function_cfg(
            xex,
            start,
            hard_limit,
            pdata_end.or(enclosing_end),
            text_start,
            text_end,
        );

        functions.insert(
            start,
            FunctionInfo {
                start,
                end,
                from_pdata: pdata_map.contains_key(&start),
                is_import_thunk: false,
                direct_calls,
                switch_tables,
            },
        );
    }

    BinaryAnalysis {
        text_start,
        text_end,
        pdata_entries,
        functions,
        import_thunks,
    }
}

/// Finds the enclosing `.pdata` `[begin, end)` range containing `addr`, if any.
fn enclosing_pdata_range(sorted_ranges: &[(u32, u32)], addr: u32) -> Option<(u32, u32)> {
    let idx = sorted_ranges.partition_point(|&(s, _)| s <= addr);
    if idx == 0 {
        return None;
    }
    let (s, e) = sorted_ranges[idx - 1];
    if addr >= s && addr < e {
        Some((s, e))
    } else {
        None
    }
}

/// Reads a single 32-bit big-endian word at `guest_addr` from `xex`.
pub fn read_guest_u32(xex: &XexImage, guest_addr: u32) -> Option<u32> {
    let s = xex.guest_slice(guest_addr, 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn scan_function_cfg(
    xex: &XexImage,
    start: u32,
    hard_limit: u32,
    pdata_end: Option<u32>,
    text_start: u32,
    text_end: u32,
) -> (u32, Vec<u32>, Vec<SwitchTable>) {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let mut direct_calls = BTreeSet::new();
    let mut switch_tables = Vec::new();
    let mut max_end = pdata_end.unwrap_or(start + 4);

    queue.push_back(start);

    while let Some(mut pc) = queue.pop_front() {
        while pc >= start && pc < hard_limit {
            if !visited.insert(pc) {
                break;
            }
            let Some(raw) = read_guest_u32(xex, pc) else {
                break;
            };
            if raw == 0 {
                break;
            }
            let insn = decode(raw);
            max_end = max_end.max(pc + 4);

            match insn.opcode {
                Opcode::B => {
                    if let Some(target) = insn.branch_target(pc) {
                        if insn.lk() {
                            if target >= text_start && target < text_end {
                                direct_calls.insert(target);
                            }
                        } else {
                            // Internal branch vs tail call
                            if target >= start && target < hard_limit {
                                queue.push_back(target);
                            } else if target >= text_start && target < text_end {
                                direct_calls.insert(target);
                            }
                            break;
                        }
                    }
                }
                Opcode::Bc => {
                    if let Some(target) = insn.branch_target(pc) {
                        if insn.lk() {
                            if target >= text_start && target < text_end {
                                direct_calls.insert(target);
                            }
                        } else if target >= start && target < hard_limit {
                            queue.push_back(target);
                        }
                    }
                    if insn.is_unconditional_terminator() {
                        break;
                    }
                }
                Opcode::Bclr => {
                    if insn.is_unconditional_terminator() {
                        break;
                    }
                }
                Opcode::Bcctr if !insn.lk() && insn.is_unconditional_bo() => {
                    if let Some(sw) = detect_switch_table(xex, pc, start, hard_limit) {
                        for &t in &sw.targets {
                            if t >= start && t < hard_limit {
                                queue.push_back(t);
                            }
                        }
                        switch_tables.push(sw);
                    }
                    break;
                }
                _ => {}
            }

            pc = pc.wrapping_add(4);
        }
    }

    let end = pdata_end.unwrap_or(max_end).min(text_end);
    (end, direct_calls.into_iter().collect(), switch_tables)
}

/// Detects standard Xbox 360 MSVC switch jump tables feeding a `bctr` instruction.
///
/// Looks backward up to 24 instructions for the classic pattern:
///   cmplwi rIdx, max_case
///   bgt    default
///   lis    rBase, hi(table)
///   addi   rBase, rBase, lo(table)   (or ori)
///   ...
///   lbzx / lhzx / lwzx rOff, rBase, rIdx   (or word table of absolute addresses)
///   [slwi  rOff, rOff, 2]
///   [add   rDest, rBase2, rOff]
///   mtctr  rDest
///   bctr
fn detect_switch_table(
    xex: &XexImage,
    bctr_addr: u32,
    func_start: u32,
    func_limit: u32,
) -> Option<SwitchTable> {
    let win_start = bctr_addr.saturating_sub(24 * 4).max(func_start);
    let mut insns = Vec::new();
    let mut pc = win_start;
    while pc < bctr_addr {
        insns.push((pc, decode(read_guest_u32(xex, pc)?)));
        pc += 4;
    }

    // Track `lis` + `addi`/`ori` constant address loads per register, plus `cmpli` bound.
    let mut reg_hi: [Option<u32>; 32] = [None; 32];
    let mut reg_addr: [Option<u32>; 32] = [None; 32];
    let mut case_bound: Option<usize> = None;
    let mut load_kind: Option<(Opcode, u8, u8)> = None; // (op, rt, base_ra)
    let mut shift_left: u32 = 0;
    let mut add_base_reg: Option<u8> = None;
    let mut mtctr_src: Option<u8> = None;

    for &(_, insn) in &insns {
        match insn.opcode {
            Opcode::Cmpli => {
                // `cmplwi rX, N` has N + 1 cases (0..=N) when followed by `bgt`
                let n = usize::from(insn.uimm());
                if (1..=1024).contains(&n) {
                    case_bound = Some(n + 1);
                }
            }
            Opcode::Addis if insn.ra() == 0 => {
                let rt = usize::from(insn.rt());
                let hi = (insn.uimm() as u32) << 16;
                reg_hi[rt] = Some(hi);
                reg_addr[rt] = Some(hi);
            }
            Opcode::Addi if insn.ra() != 0 => {
                let ra = usize::from(insn.ra());
                let rt = usize::from(insn.rt());
                if let Some(hi) = reg_hi[ra] {
                    reg_addr[rt] = Some(hi.wrapping_add(insn.simm() as i32 as u32));
                }
            }
            Opcode::Ori => {
                let rs = usize::from(insn.rt());
                let ra = usize::from(insn.ra());
                if let Some(hi) = reg_hi[rs] {
                    reg_addr[ra] = Some(hi | u32::from(insn.uimm()));
                }
            }
            Opcode::Lbzx | Opcode::Lhzx | Opcode::Lwzx => {
                // Base register is whichever of ra/rb holds a resolved address
                let ra = insn.ra();
                let rb = insn.rb();
                if reg_addr[usize::from(ra)].is_some() {
                    load_kind = Some((insn.opcode, insn.rt(), ra));
                } else if reg_addr[usize::from(rb)].is_some() {
                    load_kind = Some((insn.opcode, insn.rt(), rb));
                }
            }
            Opcode::Rlwinm => {
                // `slwi rD, rS, sh` => ME = 31 - sh, MB = 0
                let sh = u32::from(insn.rb());
                if insn.fc() == 0 && u32::from(insn.me()) == 31u32.saturating_sub(sh) && sh <= 4 {
                    shift_left = sh;
                }
            }
            Opcode::Add => {
                let ra = insn.ra();
                let rb = insn.rb();
                if reg_addr[usize::from(ra)].is_some() {
                    add_base_reg = Some(ra);
                } else if reg_addr[usize::from(rb)].is_some() {
                    add_base_reg = Some(rb);
                }
            }
            Opcode::Mtspr if insn.spr() == 9 => {
                mtctr_src = Some(insn.rt());
            }
            _ => {}
        }
    }

    let _ = mtctr_src?;
    let (load_op, _, table_reg) = load_kind?;
    let table_addr = reg_addr[usize::from(table_reg)]?;
    let count = case_bound?;

    let mut targets = Vec::with_capacity(count);
    match load_op {
        Opcode::Lwzx => {
            let bytes = xex.guest_slice(table_addr, count * 4)?;
            let base = add_base_reg.and_then(|r| reg_addr[usize::from(r)]);
            for chunk in bytes.as_chunks::<4>().0 {
                let val = u32::from_be_bytes(*chunk);
                let target = match base {
                    Some(b) => b.wrapping_add(val << shift_left),
                    None => val,
                };
                if target < func_start || target >= func_limit || (target & 3) != 0 {
                    return None;
                }
                targets.push(target);
            }
        }
        Opcode::Lhzx => {
            let base = add_base_reg.and_then(|r| reg_addr[usize::from(r)])?;
            let bytes = xex.guest_slice(table_addr, count * 2)?;
            for chunk in bytes.as_chunks::<2>().0 {
                let off = u32::from(u16::from_be_bytes(*chunk)) << shift_left;
                let target = base.wrapping_add(off);
                if target < func_start || target >= func_limit || (target & 3) != 0 {
                    return None;
                }
                targets.push(target);
            }
        }
        Opcode::Lbzx => {
            let base = add_base_reg.and_then(|r| reg_addr[usize::from(r)])?;
            let bytes = xex.guest_slice(table_addr, count)?;
            for &b in bytes {
                let off = u32::from(b) << shift_left;
                let target = base.wrapping_add(off);
                if target < func_start || target >= func_limit || (target & 3) != 0 {
                    return None;
                }
                targets.push(target);
            }
        }
        _ => return None,
    }

    if targets.is_empty() {
        return None;
    }

    Some(SwitchTable {
        bctr_addr,
        table_addr,
        targets,
    })
}

/// Finds the guest virtual address of an ASCII string inside `.rdata` (or anywhere in PE image).
pub fn find_ascii_string(xex: &XexImage, needle: &[u8]) -> Option<u32> {
    let sec = xex.pe_info.section(".rdata")?;
    let data = xex.section_bytes(".rdata")?;
    let pos = data.windows(needle.len()).position(|w| w == needle)?;
    Some(sec.virtual_address + pos as u32)
}

/// Scans all discovered functions for `lis` + `addi`/`ori` constant references to any target VA
/// in `targets`, returning `target_va -> Vec<function_start>`.
pub fn find_address_xrefs(
    xex: &XexImage,
    analysis: &BinaryAnalysis,
    targets: &BTreeSet<u32>,
) -> BTreeMap<u32, Vec<u32>> {
    let mut out: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    if targets.is_empty() {
        return BTreeMap::new();
    }

    // Precompute matching upper halves (accounting for signed low-half adjustment in `addi`).
    let mut hi_candidates: BTreeSet<u16> = BTreeSet::new();
    for &addr in targets {
        let hi_or = (addr >> 16) as u16;
        let lo = (addr & 0xFFFF) as u16;
        let hi_add = if lo >= 0x8000 {
            hi_or.wrapping_add(1)
        } else {
            hi_or
        };
        hi_candidates.insert(hi_or);
        hi_candidates.insert(hi_add);
    }

    for (&func_start, func) in &analysis.functions {
        if func.is_import_thunk {
            continue;
        }
        let mut reg_hi: [Option<u32>; 32] = [None; 32];
        let mut pc = func.start;
        while pc < func.end {
            let Some(raw) = read_guest_u32(xex, pc) else {
                break;
            };
            let insn = decode(raw);
            match insn.opcode {
                Opcode::Addis if insn.ra() == 0 => {
                    let hi16 = insn.uimm();
                    if hi_candidates.contains(&hi16) {
                        reg_hi[usize::from(insn.rt())] = Some(u32::from(hi16) << 16);
                    } else {
                        reg_hi[usize::from(insn.rt())] = None;
                    }
                }
                Opcode::Addi if insn.ra() != 0 => {
                    if let Some(hi) = reg_hi[usize::from(insn.ra())] {
                        let addr = hi.wrapping_add(insn.simm() as i32 as u32);
                        if targets.contains(&addr) {
                            out.entry(addr).or_default().insert(func_start);
                        }
                    }
                    if insn.rt() != insn.ra() {
                        reg_hi[usize::from(insn.rt())] = None;
                    }
                }
                Opcode::Ori => {
                    // `ori rA, rS, uimm` (note: in PowerPC D-form logical, rS is bits 6..10 = rt(), rA is bits 11..15 = ra())
                    if let Some(hi) = reg_hi[usize::from(insn.rt())] {
                        let addr = hi | u32::from(insn.uimm());
                        if targets.contains(&addr) {
                            out.entry(addr).or_default().insert(func_start);
                        }
                    }
                    if insn.ra() != insn.rt() {
                        reg_hi[usize::from(insn.ra())] = None;
                    }
                }
                Opcode::B | Opcode::Bc | Opcode::Bclr | Opcode::Bcctr => {
                    // Reset across basic block boundaries when linking/returning.
                    if insn.lk() || insn.is_unconditional_terminator() {
                        reg_hi = [None; 32];
                    }
                }
                _ => {}
            }
            pc += 4;
        }
    }

    out.into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect()
}
