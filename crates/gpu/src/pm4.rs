use xenrust_cpu::GuestMemory;

/// Number of 32-bit registers in the Xenos GPU register file.
pub const REGISTER_FILE_SIZE: usize = 0x5000;

/// Key Xenos GPU dword register indices (from Xenia `registers.h` / `register_table.inc`).
pub mod reg {
    pub const CP_RB_BASE: usize = 0x01C0;
    pub const CP_RB_CNTL: usize = 0x01C1;
    pub const CP_RB_RPTR_ADDR: usize = 0x01C3;
    pub const CP_RB_RPTR: usize = 0x01C4;
    pub const CP_RB_WPTR: usize = 0x01C5;
    pub const RB_EDRAM_TIMING: usize = 0x0F00;
    pub const RB_BC_CONTROL: usize = 0x0F01;
    pub const RB_SURFACE_INFO: usize = 0x2000;
    pub const RB_COLOR_INFO: usize = 0x2001;
    pub const RB_DEPTH_INFO: usize = 0x2002;
    pub const RB_COLOR1_INFO: usize = 0x2003;
    pub const RB_COLOR2_INFO: usize = 0x2004;
    pub const RB_COLOR3_INFO: usize = 0x2005;
    pub const SQ_PROGRAM_CNTL: usize = 0x2180;
    pub const RB_MODECONTROL: usize = 0x2208;
    pub const RB_COPY_CONTROL: usize = 0x2318;
    pub const RB_COPY_DEST_BASE: usize = 0x2319;
    pub const RB_COPY_DEST_PITCH: usize = 0x231A;
    pub const RB_COPY_DEST_INFO: usize = 0x231B;
    pub const RB_COPY_SURFACE_SLICE: usize = 0x2323;
    pub const SHADER_CONSTANT_ALU_BASE: usize = 0x4000;
    pub const SHADER_CONSTANT_FETCH_BASE: usize = 0x4800;
    pub const SHADER_CONSTANT_BOOL_BASE: usize = 0x4900;
    pub const SHADER_CONSTANT_LOOP_BASE: usize = 0x4908;
}

/// PM4 Type-3 command opcodes (from Xenia `xenos.h`).
pub mod pm4_op {
    pub const NOP: u8 = 0x10;
    pub const REG_RMW: u8 = 0x21;
    pub const DRAW_INDX: u8 = 0x22;
    pub const VIZ_QUERY: u8 = 0x23;
    pub const WAIT_FOR_IDLE: u8 = 0x26;
    pub const IM_LOAD: u8 = 0x27;
    pub const IM_LOAD_IMMEDIATE: u8 = 0x2B;
    pub const SET_CONSTANT: u8 = 0x2D;
    pub const LOAD_ALU_CONSTANT: u8 = 0x2F;
    pub const DRAW_INDX_2: u8 = 0x36;
    pub const INDIRECT_BUFFER_PFD: u8 = 0x37;
    pub const INVALIDATE_STATE: u8 = 0x3B;
    pub const WAIT_REG_MEM: u8 = 0x3C;
    pub const MEM_WRITE: u8 = 0x3D;
    pub const REG_TO_MEM: u8 = 0x3E;
    pub const INDIRECT_BUFFER: u8 = 0x3F;
    pub const COND_WRITE: u8 = 0x45;
    pub const EVENT_WRITE: u8 = 0x46;
    pub const ME_INIT: u8 = 0x48;
    pub const SET_BIN_MASK: u8 = 0x50;
    pub const SET_BIN_SELECT: u8 = 0x51;
    pub const INTERRUPT: u8 = 0x54;
    pub const SET_CONSTANT2: u8 = 0x55;
    pub const SET_SHADER_CONSTANTS: u8 = 0x56;
    pub const EVENT_WRITE_SHD: u8 = 0x58;
    pub const EVENT_WRITE_EXT: u8 = 0x5A;
    pub const EVENT_WRITE_ZPD: u8 = 0x5B;
    pub const WAIT_IB_PFD_COMPLETE: u8 = 0x5D;
    pub const CONTEXT_UPDATE: u8 = 0x5E;
    pub const XE_SWAP: u8 = 0x64;
}

pub const SWAP_SIGNATURE: u32 = 0x5357_4150; // "SWAP"

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderStage {
    Vertex,
    Pixel,
}

/// High-level GPU event emitted by the PM4 command processor for the renderer / swapchain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuCommand {
    LoadShader {
        stage: ShaderStage,
        dwords: Vec<u32>,
    },
    Draw {
        prim_type: u8,
        source_select: u8,
        index_is_u32: bool,
        num_indices: u32,
        index_phys_addr: u32,
        is_resolve_copy: bool,
    },
    Swap {
        frontbuffer_phys: u32,
        width: u32,
        height: u32,
        frame_index: u64,
    },
}

/// Xenos PM4 Command Processor: ring buffer, register file, indirect buffers, and events.
pub struct CommandProcessor {
    pub regs: Vec<u32>,
    pub ring_base_phys: u32,
    pub ring_size_dwords: u32,
    pub read_ptr: u32,
    pub write_ptr: u32,
    pub rptr_writeback_phys: u32,
    pub bin_mask: u64,
    pub bin_select: u64,
    pub frame_counter: u64,
    pub packets_processed: u64,
    pub pending_commands: Vec<GpuCommand>,
}

impl Default for CommandProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandProcessor {
    pub fn new() -> Self {
        let mut regs = vec![0u32; REGISTER_FILE_SIZE];
        regs[reg::RB_EDRAM_TIMING] = 0x0810_0748;
        regs[reg::RB_BC_CONTROL] = 0x0000_200E;
        regs[0x1951] = 1;
        regs[0x1961] = 0x0500_02D0; // 1280x720
        Self {
            regs,
            ring_base_phys: 0,
            ring_size_dwords: 0,
            read_ptr: 0,
            write_ptr: 0,
            rptr_writeback_phys: 0,
            bin_mask: u64::MAX,
            bin_select: u64::MAX,
            frame_counter: 0,
            packets_processed: 0,
            pending_commands: Vec::new(),
        }
    }

    /// Configures the primary PM4 ring buffer (`VdInitializeRingBuffer(ptr, size_log2)`).
    pub fn initialize_ring_buffer(&mut self, ptr_phys: u32, size_log2: u32) {
        self.ring_base_phys = ptr_phys & 0x1FFF_FFFF;
        self.ring_size_dwords = 1u32.checked_shl(size_log2 + 1).unwrap_or(0x4000);
        self.read_ptr = 0;
        self.write_ptr = 0;
        self.regs[reg::CP_RB_BASE] = self.ring_base_phys;
    }

    /// Configures read-pointer writeback (`VdEnableRingBufferRPtrWriteBack(ptr, block_size_log2)`).
    pub fn enable_rptr_writeback(&mut self, ptr_phys: u32, block_size_log2: u32) {
        self.rptr_writeback_phys = ptr_phys & 0x1FFF_FFFF;
        self.regs[reg::CP_RB_RPTR_ADDR] = self.rptr_writeback_phys;
        self.regs[reg::CP_RB_CNTL] = block_size_log2;
    }

    /// Handles a guest MMIO register read inside `0x7FC8_0000..0x7FC9_0000`.
    pub fn mmio_read32(&self, guest_addr: u32) -> u32 {
        let idx = ((guest_addr & 0xFFFF) / 4) as usize;
        if idx == reg::CP_RB_RPTR {
            return self.read_ptr;
        }
        if idx == reg::CP_RB_WPTR {
            return self.write_ptr;
        }
        self.regs.get(idx).copied().unwrap_or(0)
    }

    /// Handles a guest MMIO register write inside `0x7FC8_0000..0x7FC9_0000`.
    /// Writing `CP_RB_WPTR` (`0x01C5`) executes all pending PM4 packets in the ring buffer.
    pub fn mmio_write32(&mut self, guest_addr: u32, val: u32, mem: &GuestMemory) {
        let idx = ((guest_addr & 0xFFFF) / 4) as usize;
        if let Some(slot) = self.regs.get_mut(idx) {
            *slot = val;
        }
        if idx == reg::CP_RB_WPTR {
            self.write_ptr = val;
            self.drain_ring_buffer(mem);
        }
    }

    /// Drains all PM4 packets from `read_ptr` up to `write_ptr` and writes back `read_ptr`.
    pub fn drain_ring_buffer(&mut self, mem: &GuestMemory) {
        if self.ring_size_dwords == 0 {
            return;
        }
        let mask = self.ring_size_dwords - 1;
        let mut guard = 0usize;
        while self.read_ptr != self.write_ptr && guard < 1_000_000 {
            guard += 1;
            let mut stream = RingStream {
                base_va: mem.physical_to_virtual(self.ring_base_phys),
                mask,
                pos: self.read_ptr,
                end: self.write_ptr,
                mem,
            };
            self.execute_one_packet(&mut stream, mem, 0);
            self.read_ptr = stream.pos;
        }
        self.regs[reg::CP_RB_RPTR] = self.read_ptr;
        if self.rptr_writeback_phys != 0 {
            let va = mem.physical_to_virtual(self.rptr_writeback_phys);
            mem.write_be_u32(va, self.read_ptr);
        }
    }

    /// Executes an arbitrary linear PM4 dword buffer (e.g., from `PM4_INDIRECT_BUFFER` or tests).
    pub fn execute_slice(&mut self, words: &[u32], mem: &GuestMemory) {
        let mut stream = SliceStream { words, pos: 0 };
        while stream.remaining() > 0 {
            self.execute_one_packet(&mut stream, mem, 0);
        }
    }

    /// Takes all queued high-level `GpuCommand`s produced since the last drain.
    pub fn take_commands(&mut self) -> Vec<GpuCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    fn write_reg(&mut self, idx: usize, val: u32) {
        if let Some(slot) = self.regs.get_mut(idx) {
            *slot = val;
        }
    }

    fn execute_one_packet(&mut self, stream: &mut dyn DwordStream, mem: &GuestMemory, depth: u32) {
        let Some(pkt) = stream.next_u32() else {
            return;
        };
        if pkt == 0 || pkt == 0x0BAD_F00D {
            return;
        }
        self.packets_processed += 1;
        let pkt_type = pkt >> 30;
        match pkt_type {
            0 => {
                // Type 0: register write
                let base = (pkt & 0x7FFF) as usize;
                let one_reg = ((pkt >> 15) & 1) != 0;
                let count = (((pkt >> 16) & 0x3FFF) + 1) as usize;
                for i in 0..count {
                    let Some(val) = stream.next_u32() else {
                        break;
                    };
                    let dst = if one_reg { base } else { base + i };
                    self.write_reg(dst, val);
                }
            }
            1 => {
                // Type 1: dual register write
                let r1 = (pkt & 0x7FF) as usize;
                let r2 = ((pkt >> 11) & 0x7FF) as usize;
                if let Some(v1) = stream.next_u32() {
                    self.write_reg(r1, v1);
                }
                if let Some(v2) = stream.next_u32() {
                    self.write_reg(r2, v2);
                }
            }
            2 => {
                // Type 2: NOP
            }
            3 => {
                // Type 3: command packet
                let predicate = (pkt & 1) != 0;
                let opcode = ((pkt >> 8) & 0x7F) as u8;
                let count = (((pkt >> 16) & 0x3FFF) + 1) as usize;
                let mut payload = Vec::with_capacity(count.min(65_536));
                for _ in 0..count {
                    let Some(w) = stream.next_u32() else {
                        break;
                    };
                    payload.push(w);
                }
                if predicate && (self.bin_select & self.bin_mask) == 0 && opcode != pm4_op::XE_SWAP
                {
                    return;
                }
                self.execute_type3(opcode, &payload, mem, depth);
            }
            _ => {}
        }
    }

    fn execute_type3(&mut self, opcode: u8, payload: &[u32], mem: &GuestMemory, depth: u32) {
        match opcode {
            pm4_op::NOP
            | pm4_op::ME_INIT
            | pm4_op::VIZ_QUERY
            | pm4_op::INVALIDATE_STATE
            | pm4_op::WAIT_FOR_IDLE
            | pm4_op::WAIT_IB_PFD_COMPLETE
            | pm4_op::CONTEXT_UPDATE
            | pm4_op::INTERRUPT
            | pm4_op::EVENT_WRITE
            | pm4_op::EVENT_WRITE_ZPD
            | pm4_op::WAIT_REG_MEM
            | pm4_op::COND_WRITE => {}
            pm4_op::REG_RMW if payload.len() >= 3 => {
                let info = payload[0];
                let dest = (info & 0x1FFF) as usize;
                let and_val = if (info & 0x8000_0000) != 0 {
                    self.regs.get(payload[1] as usize).copied().unwrap_or(0)
                } else {
                    payload[1]
                };
                let or_val = if (info & 0x4000_0000) != 0 {
                    self.regs.get(payload[2] as usize).copied().unwrap_or(0)
                } else {
                    payload[2]
                };
                let cur = self.regs.get(dest).copied().unwrap_or(0);
                self.write_reg(dest, (cur & and_val) | or_val);
            }
            pm4_op::SET_CONSTANT | pm4_op::SET_CONSTANT2 if !payload.is_empty() => {
                let offset_type = payload[0];
                let index = (offset_type & 0x7FF) as usize;
                let kind = (offset_type >> 16) & 0xFF;
                let base = match kind {
                    0 => reg::SHADER_CONSTANT_ALU_BASE + index,
                    1 => reg::SHADER_CONSTANT_FETCH_BASE + index,
                    2 => reg::SHADER_CONSTANT_BOOL_BASE + index,
                    3 => reg::SHADER_CONSTANT_LOOP_BASE + index,
                    4 => 0x2000 + index,
                    _ => index,
                };
                for (i, &val) in payload[1..].iter().enumerate() {
                    self.write_reg(base + i, val);
                }
            }
            pm4_op::LOAD_ALU_CONSTANT if payload.len() >= 3 => {
                let addr_phys = payload[0] & 0x1FFF_FFFF;
                let offset_type = payload[1];
                let index = (offset_type & 0x7FF) as usize;
                let size_dwords = (payload[2] & 0xFFF) as usize;
                let va = mem.physical_to_virtual(addr_phys);
                for i in 0..size_dwords {
                    let v = mem.read_be_u32(va.wrapping_add((i as u32) * 4));
                    self.write_reg(reg::SHADER_CONSTANT_ALU_BASE + index + i, v);
                }
            }
            pm4_op::IM_LOAD if payload.len() >= 2 => {
                let stage = if (payload[0] & 3) == 0 {
                    ShaderStage::Vertex
                } else {
                    ShaderStage::Pixel
                };
                let phys = payload[0] & 0x1FFF_FFFC;
                let size_dwords = (payload[1] & 0xFFFF) as usize;
                let va = mem.physical_to_virtual(phys);
                let mut dwords = Vec::with_capacity(size_dwords);
                for i in 0..size_dwords {
                    dwords.push(mem.read_be_u32(va.wrapping_add((i as u32) * 4)));
                }
                self.pending_commands
                    .push(GpuCommand::LoadShader { stage, dwords });
            }
            pm4_op::IM_LOAD_IMMEDIATE if payload.len() >= 2 => {
                let stage = if (payload[0] & 3) == 0 {
                    ShaderStage::Vertex
                } else {
                    ShaderStage::Pixel
                };
                let size_dwords = (payload[1] & 0xFFFF) as usize;
                let dwords = payload[2..payload.len().min(2 + size_dwords)].to_vec();
                self.pending_commands
                    .push(GpuCommand::LoadShader { stage, dwords });
            }
            pm4_op::DRAW_INDX if payload.len() >= 2 => {
                let init = payload[1];
                let prim_type = (init & 0x3F) as u8;
                let source_select = ((init >> 6) & 3) as u8;
                let index_is_u32 = ((init >> 11) & 1) != 0;
                let num_indices = init >> 16;
                let index_phys_addr = if source_select == 0 && payload.len() >= 3 {
                    payload[2] & 0x1FFF_FFFF
                } else {
                    0
                };
                let is_resolve_copy = (self.regs[reg::RB_MODECONTROL] & 0x7) == 6;
                self.pending_commands.push(GpuCommand::Draw {
                    prim_type,
                    source_select,
                    index_is_u32,
                    num_indices,
                    index_phys_addr,
                    is_resolve_copy,
                });
            }
            pm4_op::DRAW_INDX_2 if !payload.is_empty() => {
                let init = payload[0];
                let prim_type = (init & 0x3F) as u8;
                let source_select = ((init >> 6) & 3) as u8;
                let index_is_u32 = ((init >> 11) & 1) != 0;
                let num_indices = init >> 16;
                let is_resolve_copy = (self.regs[reg::RB_MODECONTROL] & 0x7) == 6;
                self.pending_commands.push(GpuCommand::Draw {
                    prim_type,
                    source_select,
                    index_is_u32,
                    num_indices,
                    index_phys_addr: 0,
                    is_resolve_copy,
                });
            }
            pm4_op::INDIRECT_BUFFER | pm4_op::INDIRECT_BUFFER_PFD
                if payload.len() >= 2 && depth < 4 =>
            {
                let phys = payload[0] & 0x1FFF_FFFF;
                let len_dwords = (payload[1] & 0xF_FFFF) as usize;
                let va = mem.physical_to_virtual(phys);
                let mut ib = Vec::with_capacity(len_dwords);
                for i in 0..len_dwords {
                    ib.push(mem.read_be_u32(va.wrapping_add((i as u32) * 4)));
                }
                let mut sub = SliceStream { words: &ib, pos: 0 };
                while sub.remaining() > 0 {
                    self.execute_one_packet(&mut sub, mem, depth + 1);
                }
            }
            pm4_op::SET_BIN_MASK if payload.len() >= 2 => {
                self.bin_mask = (u64::from(payload[0]) << 32) | u64::from(payload[1]);
            }
            pm4_op::SET_BIN_SELECT if payload.len() >= 2 => {
                self.bin_select = (u64::from(payload[0]) << 32) | u64::from(payload[1]);
            }
            pm4_op::MEM_WRITE if payload.len() >= 2 => {
                let phys = payload[0] & 0x1FFF_FFFC;
                let va = mem.physical_to_virtual(phys);
                for (i, &w) in payload[1..].iter().enumerate() {
                    mem.write_be_u32(va.wrapping_add((i as u32) * 4), w);
                }
            }
            pm4_op::REG_TO_MEM if payload.len() >= 2 => {
                let reg_idx = (payload[0] & 0xFFFF) as usize;
                let phys = payload[1] & 0x1FFF_FFFC;
                let va = mem.physical_to_virtual(phys);
                let val = self.regs.get(reg_idx).copied().unwrap_or(0);
                mem.write_be_u32(va, val);
            }
            pm4_op::EVENT_WRITE_SHD if payload.len() >= 3 => {
                let use_counter = (payload[0] & 0x8000_0000) != 0;
                let phys = payload[1] & 0x1FFF_FFFC;
                let val = if use_counter {
                    self.frame_counter as u32
                } else {
                    payload[2]
                };
                if phys != 0 {
                    let va = mem.physical_to_virtual(phys);
                    mem.write_be_u32(va, val);
                }
            }
            pm4_op::EVENT_WRITE_EXT if payload.len() >= 2 => {
                let phys = payload[1] & 0x1FFF_FFFC;
                if phys != 0 {
                    let va = mem.physical_to_virtual(phys);
                    // Write default 1280x720 extents (6 BE u16 words)
                    for i in 0..3u32 {
                        mem.write_be_u32(va + i * 4, 0);
                    }
                }
            }
            pm4_op::XE_SWAP if payload.len() >= 4 && payload[0] == SWAP_SIGNATURE => {
                self.frame_counter += 1;
                self.pending_commands.push(GpuCommand::Swap {
                    frontbuffer_phys: payload[1] & 0x1FFF_FFFF,
                    width: payload[2],
                    height: payload[3],
                    frame_index: self.frame_counter,
                });
            }
            _ => {}
        }
    }
}

/// Helper to build a PM4 Type-0 packet header.
#[inline]
pub const fn make_packet_type0(base_reg: u16, count: u16, one_reg: bool) -> u32 {
    (((count - 1) as u32) << 16) | ((one_reg as u32) << 15) | (base_reg as u32)
}

/// Helper to build a PM4 Type-2 NOP packet.
#[inline]
pub const fn make_packet_type2() -> u32 {
    0x8000_0000
}

/// Helper to build a PM4 Type-3 command packet header.
#[inline]
pub const fn make_packet_type3(opcode: u8, count: u16) -> u32 {
    (3u32 << 30) | (((count - 1) as u32) << 16) | ((opcode as u32) << 8)
}

trait DwordStream {
    fn next_u32(&mut self) -> Option<u32>;
}

struct RingStream<'a> {
    base_va: u32,
    mask: u32,
    pos: u32,
    end: u32,
    mem: &'a GuestMemory,
}

impl DwordStream for RingStream<'_> {
    fn next_u32(&mut self) -> Option<u32> {
        if self.pos == self.end {
            return None;
        }
        let va = self.base_va.wrapping_add((self.pos & self.mask) * 4);
        let v = self.mem.read_be_u32(va);
        self.pos = (self.pos + 1) & self.mask;
        Some(v)
    }
}

struct SliceStream<'a> {
    words: &'a [u32],
    pos: usize,
}

impl SliceStream<'_> {
    fn remaining(&self) -> usize {
        self.words.len().saturating_sub(self.pos)
    }
}

impl DwordStream for SliceStream<'_> {
    fn next_u32(&mut self) -> Option<u32> {
        let v = self.words.get(self.pos).copied()?;
        self.pos += 1;
        Some(v)
    }
}
