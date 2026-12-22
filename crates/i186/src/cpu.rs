//! 80186 execution unit.
//!
//! Instruction semantics are 8086 + the 80186 additions (PUSHA/POPA,
//! BOUND, IMUL imm, PUSH imm, INS/OUTS, shift-by-immediate, ENTER/LEAVE,
//! invalid-opcode trap INT 6, ESC trap INT 7, shift counts masked to 5
//! bits, IDIV accepting the most-negative quotient, undocumented SETALC).
//!
//! Clock counts are from the Intel 80186 data sheet "Instruction Set
//! Summary" (zero wait states, full prefetch queue).

use crate::bus::{Bus, HI, LO, WORD};
use crate::pcb::Pcb;

pub const CF: u16 = 1 << 0;
pub const PF: u16 = 1 << 2;
pub const AF: u16 = 1 << 4;
pub const ZF: u16 = 1 << 6;
pub const SF: u16 = 1 << 7;
pub const TF: u16 = 1 << 8;
pub const IF: u16 = 1 << 9;
pub const DF: u16 = 1 << 10;
pub const OF: u16 = 1 << 11;
/// Bits 15..12 and 1 always read as 1 on the 80186.
const FLAGS_FIXED: u16 = 0xF002;
const FLAGS_MASK: u16 = 0x0FD5;

pub const AX: usize = 0;
pub const CX: usize = 1;
pub const DX: usize = 2;
pub const BX: usize = 3;
pub const SP: usize = 4;
pub const BP: usize = 5;
pub const SI: usize = 6;
pub const DI: usize = 7;

pub const ES: usize = 0;
pub const CS: usize = 1;
pub const SS: usize = 2;
pub const DS: usize = 3;

/// Clocks for a hardware interrupt acknowledge + vector sequence.
const IRQ_CLOCKS: u32 = 42;
/// More when an external 8259A supplies the vector.
const INTA_CLOCKS: u32 = 13;

/// Bus context for one step: the external bus plus the on-chip PCB,
/// which intercepts accesses to its relocatable 256-byte window.
struct Sys<'a, B: Bus> {
    bus: &'a mut B,
    pcb: &'a mut Pcb,
    /// Extra clocks (odd-address word penalties, wait states).
    extra: u32,
    /// Execution-unit bus cycles (data memory and I/O, not prefetch).
    cycles: u32,
    /// Instruction bytes taken from the prefetch queue.
    fetched: u32,
}

impl<B: Bus> Sys<'_, B> {
    fn rd8(&mut self, addr: u32) -> u8 {
        self.cycles += 1;
        let addr = addr & 0xFFFFF;
        if let Some(r) = self.pcb.decode_mem(addr) {
            let w = self.pcb.read(r);
            return if addr & 1 != 0 {
                (w >> 8) as u8
            } else {
                w as u8
            };
        }
        self.extra += self.bus.mem_wait(addr) + self.pcb.mem_waits(addr);
        if addr & 1 != 0 {
            (self.bus.mem_read(addr & !1, HI) >> 8) as u8
        } else {
            self.bus.mem_read(addr, LO) as u8
        }
    }

    fn wr8(&mut self, addr: u32, v: u8) {
        self.cycles += 1;
        let addr = addr & 0xFFFFF;
        let d = (v as u16) << 8 | v as u16;
        if let Some(r) = self.pcb.decode_mem(addr) {
            self.pcb.write(r, if addr & 1 != 0 { HI } else { LO }, d);
            return;
        }
        self.extra += self.bus.mem_wait(addr) + self.pcb.mem_waits(addr);
        if addr & 1 != 0 {
            self.bus.mem_write(addr & !1, HI, d)
        } else {
            self.bus.mem_write(addr, LO, d)
        }
    }

    /// Word read at segment:offset (handles odd addresses and the
    /// offset 0xFFFF segment wrap).
    fn rd16(&mut self, seg: u16, off: u16) -> u16 {
        let a = lin(seg, off);
        if off == 0xFFFF || a & 1 != 0 {
            self.extra += 4;
            let lo = self.rd8(a) as u16;
            let hi = self.rd8(lin(seg, off.wrapping_add(1))) as u16;
            return lo | (hi << 8);
        }
        self.cycles += 1;
        if let Some(r) = self.pcb.decode_mem(a) {
            return self.pcb.read(r);
        }
        self.extra += self.bus.mem_wait(a) + self.pcb.mem_waits(a);
        self.bus.mem_read(a, WORD)
    }

    fn wr16(&mut self, seg: u16, off: u16, v: u16) {
        let a = lin(seg, off);
        if off == 0xFFFF || a & 1 != 0 {
            self.extra += 4;
            self.wr8(a, v as u8);
            self.wr8(lin(seg, off.wrapping_add(1)), (v >> 8) as u8);
            return;
        }
        self.cycles += 1;
        if let Some(r) = self.pcb.decode_mem(a) {
            self.pcb.write(r, WORD, v);
            return;
        }
        self.extra += self.bus.mem_wait(a) + self.pcb.mem_waits(a);
        self.bus.mem_write(a, WORD, v)
    }

    fn in8(&mut self, port: u16) -> u8 {
        self.cycles += 1;
        if let Some(r) = self.pcb.decode_io(port) {
            let w = self.pcb.read(r);
            return if port & 1 != 0 {
                (w >> 8) as u8
            } else {
                w as u8
            };
        }
        self.extra += self.pcb.io_waits(port);
        if port & 1 != 0 {
            (self.bus.io_read(port & !1, HI) >> 8) as u8
        } else {
            self.bus.io_read(port, LO) as u8
        }
    }

    fn in16(&mut self, port: u16) -> u16 {
        if port & 1 != 0 {
            self.extra += 4;
            let lo = self.in8(port) as u16;
            let hi = self.in8(port.wrapping_add(1)) as u16;
            return lo | (hi << 8);
        }
        self.cycles += 1;
        if let Some(r) = self.pcb.decode_io(port) {
            return self.pcb.read(r);
        }
        self.extra += self.pcb.io_waits(port);
        self.bus.io_read(port, WORD)
    }

    fn out8(&mut self, port: u16, v: u8) {
        self.cycles += 1;
        let d = (v as u16) << 8 | v as u16;
        let sel = if port & 1 != 0 { HI } else { LO };
        if let Some(r) = self.pcb.decode_io(port) {
            self.pcb.write(r, sel, d);
            return;
        }
        self.extra += self.pcb.io_waits(port);
        self.bus.io_write(port & !1, sel, d)
    }

    fn out16(&mut self, port: u16, v: u16) {
        if port & 1 != 0 {
            self.extra += 4;
            self.out8(port, v as u8);
            self.out8(port.wrapping_add(1), (v >> 8) as u8);
            return;
        }
        self.cycles += 1;
        if let Some(r) = self.pcb.decode_io(port) {
            self.pcb.write(r, WORD, v);
            return;
        }
        self.extra += self.pcb.io_waits(port);
        self.bus.io_write(port, WORD, v)
    }
}

#[inline]
fn lin(seg: u16, off: u16) -> u32 {
    (((seg as u32) << 4) + off as u32) & 0xFFFFF
}

#[inline]
fn parity(v: u8) -> bool {
    v.count_ones().is_multiple_of(2)
}

/// Decoded ModRM operand.
#[derive(Clone, Copy)]
struct ModRm {
    md: u8,
    reg: u8,
    rm: u8,
    seg: u16,
    off: u16,
}

impl ModRm {
    fn is_mem(&self) -> bool {
        self.md != 3
    }
}

/// Exceptions raised mid-instruction.
enum Fault {
    /// Software interrupt / exception of the given type, with the
    /// return IP already decided.
    Int(u8),
}

#[derive(Clone, Debug)]
pub struct Cpu {
    pub regs: [u16; 8],
    pub sregs: [u16; 4],
    pub ip: u16,
    pub flags: u16,
    pub halted: bool,
    /// Interrupts held off for one instruction (after MOV/POP SS, STI).
    inhibit: bool,
    // Per-instruction decode state
    seg_ovr: Option<usize>,
    rep: u8,
    rep_active: bool,
    start_ip: u16,
    /// Count of executed instructions (statistics / tracing).
    pub instructions: u64,
    /// Model the bus interface unit's prefetch queue (see [`Cpu::biu`]);
    /// off = pure data-sheet clocks.
    pub prefetch_model: bool,
    /// Bytes in the 6-byte prefetch queue.
    queue: u32,
    /// Clocks already spent on a prefetch bus cycle in progress.
    partial: u32,
    /// Bus clocks a DMA transfer took at the start of this step, which
    /// the execution unit overlaps with its own work (prefetch model).
    pub(crate) dma_bus: u32,
    /// Wait states in a prefetch bus cycle from the code's current range
    /// (chip select + board READY), set at the start of each step.
    fetch_wait: u32,
    /// The queue was emptied: the first fetch's wait states are still to
    /// come (data-sheet jump times include that fetch without any).
    refill: bool,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

type R<T> = Result<T, Fault>;

impl Cpu {
    pub fn new() -> Self {
        let mut c = Cpu {
            regs: [0; 8],
            sregs: [0; 4],
            ip: 0,
            flags: FLAGS_FIXED,
            halted: false,
            inhibit: false,
            seg_ovr: None,
            rep: 0,
            rep_active: false,
            start_ip: 0,
            instructions: 0,
            prefetch_model: true,
            queue: 0,
            partial: 0,
            dma_bus: 0,
            fetch_wait: 0,
            refill: false,
        };
        c.reset();
        c
    }

    pub fn reset(&mut self) {
        self.regs = [0; 8];
        self.sregs = [0, 0xFFFF, 0, 0];
        self.ip = 0;
        self.flags = FLAGS_FIXED;
        self.halted = false;
        self.inhibit = false;
        self.rep_active = false;
        self.queue = 0;
        self.dma_bus = 0;
        self.partial = 0;
    }

    /// Physical address of the next instruction.
    pub fn pc(&self) -> u32 {
        lin(self.sregs[CS], self.ip)
    }

    pub fn state(&self) -> String {
        format!(
            "AX={:04X} BX={:04X} CX={:04X} DX={:04X} SP={:04X} BP={:04X} SI={:04X} DI={:04X} \
             DS={:04X} ES={:04X} SS={:04X} CS:IP={:04X}:{:04X} F={:04X}",
            self.regs[AX],
            self.regs[BX],
            self.regs[CX],
            self.regs[DX],
            self.regs[SP],
            self.regs[BP],
            self.regs[SI],
            self.regs[DI],
            self.sregs[DS],
            self.sregs[ES],
            self.sregs[SS],
            self.sregs[CS],
            self.ip,
            self.flags
        )
    }

    #[inline]
    fn f(&self, m: u16) -> bool {
        self.flags & m != 0
    }

    #[inline]
    fn setf(&mut self, m: u16, v: bool) {
        if v {
            self.flags |= m
        } else {
            self.flags &= !m
        }
    }

    pub fn set_flags(&mut self, v: u16) {
        self.flags = (v & FLAGS_MASK) | FLAGS_FIXED;
    }

    #[inline]
    fn r8(&self, r: u8) -> u8 {
        let r = r as usize;
        if r < 4 {
            self.regs[r] as u8
        } else {
            (self.regs[r - 4] >> 8) as u8
        }
    }

    #[inline]
    fn w8(&mut self, r: u8, v: u8) {
        let r = r as usize;
        if r < 4 {
            self.regs[r] = (self.regs[r] & 0xFF00) | v as u16;
        } else {
            self.regs[r - 4] = (self.regs[r - 4] & 0x00FF) | ((v as u16) << 8);
        }
    }

    // ------------------------------------------------------------------
    // Fetch / stack
    // ------------------------------------------------------------------

    fn fetch8<B: Bus>(&mut self, s: &mut Sys<B>) -> u8 {
        // Code comes from the prefetch queue, not an EU bus cycle: `biu`
        // charges the fetches with their wait states.
        let a = lin(self.sregs[CS], self.ip);
        let w = s.bus.mem_read(a & !1, if a & 1 != 0 { HI } else { LO });
        let v = (w >> ((a & 1) * 8)) as u8;
        s.fetched += 1;
        self.ip = self.ip.wrapping_add(1);
        v
    }

    fn fetch16<B: Bus>(&mut self, s: &mut Sys<B>) -> u16 {
        // Instruction fetch goes through the prefetch queue: no odd penalty.
        let lo = self.fetch8(s) as u16;
        let hi = self.fetch8(s) as u16;
        lo | (hi << 8)
    }

    fn push<B: Bus>(&mut self, s: &mut Sys<B>, v: u16) {
        self.regs[SP] = self.regs[SP].wrapping_sub(2);
        s.wr16(self.sregs[SS], self.regs[SP], v);
    }

    fn pop<B: Bus>(&mut self, s: &mut Sys<B>) -> u16 {
        let v = s.rd16(self.sregs[SS], self.regs[SP]);
        self.regs[SP] = self.regs[SP].wrapping_add(2);
        v
    }

    fn dseg(&self, default: usize) -> u16 {
        self.sregs[self.seg_ovr.unwrap_or(default)]
    }

    // ------------------------------------------------------------------
    // ModRM
    // ------------------------------------------------------------------

    fn modrm<B: Bus>(&mut self, s: &mut Sys<B>) -> ModRm {
        let b = self.fetch8(s);
        let md = b >> 6;
        let reg = (b >> 3) & 7;
        let rm = b & 7;
        if md == 3 {
            return ModRm {
                md,
                reg,
                rm,
                seg: 0,
                off: 0,
            };
        }
        let r = &self.regs;
        let (base, def_seg) = match rm {
            0 => (r[BX].wrapping_add(r[SI]), DS),
            1 => (r[BX].wrapping_add(r[DI]), DS),
            2 => (r[BP].wrapping_add(r[SI]), SS),
            3 => (r[BP].wrapping_add(r[DI]), SS),
            4 => (r[SI], DS),
            5 => (r[DI], DS),
            6 => {
                if md == 0 {
                    (0, DS)
                } else {
                    (r[BP], SS)
                }
            }
            _ => (r[BX], DS),
        };
        let disp = match md {
            0 if rm == 6 => self.fetch16(s),
            0 => 0,
            1 => self.fetch8(s) as i8 as u16,
            _ => self.fetch16(s),
        };
        ModRm {
            md,
            reg,
            rm,
            seg: self.dseg(def_seg),
            off: base.wrapping_add(disp),
        }
    }

    fn get_rm8<B: Bus>(&mut self, s: &mut Sys<B>, m: &ModRm) -> u8 {
        if m.is_mem() {
            s.rd8(lin(m.seg, m.off))
        } else {
            self.r8(m.rm)
        }
    }

    fn set_rm8<B: Bus>(&mut self, s: &mut Sys<B>, m: &ModRm, v: u8) {
        if m.is_mem() {
            s.wr8(lin(m.seg, m.off), v)
        } else {
            self.w8(m.rm, v)
        }
    }

    fn get_rm16<B: Bus>(&mut self, s: &mut Sys<B>, m: &ModRm) -> u16 {
        if m.is_mem() {
            s.rd16(m.seg, m.off)
        } else {
            self.regs[m.rm as usize]
        }
    }

    fn set_rm16<B: Bus>(&mut self, s: &mut Sys<B>, m: &ModRm, v: u16) {
        if m.is_mem() {
            s.wr16(m.seg, m.off, v)
        } else {
            self.regs[m.rm as usize] = v
        }
    }

    // ------------------------------------------------------------------
    // ALU
    // ------------------------------------------------------------------

    fn szp8(&mut self, r: u8) {
        self.setf(ZF, r == 0);
        self.setf(SF, r & 0x80 != 0);
        self.setf(PF, parity(r));
    }

    fn szp16(&mut self, r: u16) {
        self.setf(ZF, r == 0);
        self.setf(SF, r & 0x8000 != 0);
        self.setf(PF, parity(r as u8));
    }

    /// The eight classic ALU ops (ADD OR ADC SBB AND SUB XOR CMP).
    fn alu8(&mut self, op: u8, a: u8, b: u8) -> u8 {
        let c = self.f(CF) as u16;
        let (a16, b16) = (a as u16, b as u16);
        match op {
            0 | 2 => {
                let cin = if op == 2 { c } else { 0 };
                let r = a16 + b16 + cin;
                let res = r as u8;
                self.setf(CF, r > 0xFF);
                self.setf(AF, (a ^ b ^ res) & 0x10 != 0);
                self.setf(OF, (a ^ res) & (b ^ res) & 0x80 != 0);
                self.szp8(res);
                res
            }
            3 | 5 | 7 => {
                let cin = if op == 3 { c } else { 0 };
                let r = a16.wrapping_sub(b16).wrapping_sub(cin);
                let res = r as u8;
                self.setf(CF, b16 + cin > a16);
                self.setf(AF, (a ^ b ^ res) & 0x10 != 0);
                self.setf(OF, (a ^ b) & (a ^ res) & 0x80 != 0);
                self.szp8(res);
                res
            }
            _ => {
                let res = match op {
                    1 => a | b,
                    4 => a & b,
                    _ => a ^ b,
                };
                self.flags &= !(CF | OF | AF);
                self.szp8(res);
                res
            }
        }
    }

    fn alu16(&mut self, op: u8, a: u16, b: u16) -> u16 {
        let c = self.f(CF) as u32;
        let (a32, b32) = (a as u32, b as u32);
        match op {
            0 | 2 => {
                let cin = if op == 2 { c } else { 0 };
                let r = a32 + b32 + cin;
                let res = r as u16;
                self.setf(CF, r > 0xFFFF);
                self.setf(AF, (a ^ b ^ res) & 0x10 != 0);
                self.setf(OF, (a ^ res) & (b ^ res) & 0x8000 != 0);
                self.szp16(res);
                res
            }
            3 | 5 | 7 => {
                let cin = if op == 3 { c } else { 0 };
                let r = a32.wrapping_sub(b32).wrapping_sub(cin);
                let res = r as u16;
                self.setf(CF, b32 + cin > a32);
                self.setf(AF, (a ^ b ^ res) & 0x10 != 0);
                self.setf(OF, (a ^ b) & (a ^ res) & 0x8000 != 0);
                self.szp16(res);
                res
            }
            _ => {
                let res = match op {
                    1 => a | b,
                    4 => a & b,
                    _ => a ^ b,
                };
                self.flags &= !(CF | OF | AF);
                self.szp16(res);
                res
            }
        }
    }

    fn inc8(&mut self, a: u8) -> u8 {
        let cf = self.f(CF);
        let r = self.alu8(0, a, 1);
        self.setf(CF, cf);
        r
    }
    fn dec8(&mut self, a: u8) -> u8 {
        let cf = self.f(CF);
        let r = self.alu8(5, a, 1);
        self.setf(CF, cf);
        r
    }
    fn inc16(&mut self, a: u16) -> u16 {
        let cf = self.f(CF);
        let r = self.alu16(0, a, 1);
        self.setf(CF, cf);
        r
    }
    fn dec16(&mut self, a: u16) -> u16 {
        let cf = self.f(CF);
        let r = self.alu16(5, a, 1);
        self.setf(CF, cf);
        r
    }

    /// Shift/rotate group. `bits` = 8 or 16. Count already masked.
    fn shift(&mut self, op: u8, v: u16, count: u8, bits: u32) -> u16 {
        if count == 0 {
            return v;
        }
        let msb = 1u32 << (bits - 1);
        let mask = (1u32 << bits) - 1;
        let mut x = v as u32 & mask;
        let mut cf = self.f(CF);
        let orig = x;
        match op & 7 {
            0 => {
                for _ in 0..count {
                    cf = x & msb != 0;
                    x = ((x << 1) | cf as u32) & mask;
                }
                self.setf(OF, (x & msb != 0) ^ cf);
            }
            1 => {
                for _ in 0..count {
                    cf = x & 1 != 0;
                    x = (x >> 1) | if cf { msb } else { 0 };
                }
                self.setf(OF, ((x ^ (x << 1)) & msb) != 0);
            }
            2 => {
                for _ in 0..count {
                    let out = x & msb != 0;
                    x = ((x << 1) | cf as u32) & mask;
                    cf = out;
                }
                self.setf(OF, (x & msb != 0) ^ cf);
            }
            3 => {
                for _ in 0..count {
                    let out = x & 1 != 0;
                    x = (x >> 1) | if cf { msb } else { 0 };
                    cf = out;
                }
                self.setf(OF, ((x ^ (x << 1)) & msb) != 0);
            }
            4 | 6 => {
                for _ in 0..count {
                    cf = x & msb != 0;
                    x = (x << 1) & mask;
                }
                self.setf(OF, (x & msb != 0) ^ cf);
                self.szp_n(x, bits);
            }
            5 => {
                for _ in 0..count {
                    cf = x & 1 != 0;
                    x >>= 1;
                }
                self.setf(OF, orig & msb != 0 && count == 1);
                self.szp_n(x, bits);
            }
            _ => {
                for _ in 0..count {
                    cf = x & 1 != 0;
                    x = (x >> 1) | (x & msb);
                }
                self.setf(OF, false);
                self.szp_n(x, bits);
            }
        }
        self.setf(CF, cf);
        x as u16
    }

    fn szp_n(&mut self, x: u32, bits: u32) {
        if bits == 8 {
            self.szp8(x as u8)
        } else {
            self.szp16(x as u16)
        }
    }

    // ------------------------------------------------------------------
    // Interrupts
    // ------------------------------------------------------------------

    fn interrupt<B: Bus>(&mut self, s: &mut Sys<B>, vec: u8) {
        let f = self.flags;
        self.push(s, f);
        self.flags &= !(IF | TF);
        let cs = self.sregs[CS];
        self.push(s, cs);
        let ip = self.ip;
        self.push(s, ip);
        let v = vec as u16 * 4;
        self.ip = s.rd16(0, v);
        self.sregs[CS] = s.rd16(0, v + 2);
    }

    /// Execute one instruction (or one REP iteration), or take a
    /// pending interrupt. Returns CPU clocks.
    pub fn step<B: Bus>(&mut self, bus: &mut B, pcb: &mut Pcb) -> u32 {
        let mut s = Sys {
            bus,
            pcb,
            extra: 0,
            cycles: 0,
            fetched: 0,
        };
        if !self.inhibit && self.f(IF) {
            if let Some((own, slave)) = s.pcb.acknowledge() {
                let vec = match slave {
                    Some(n) => {
                        s.extra += INTA_CLOCKS;
                        s.bus.inta(n)
                    }
                    None => own,
                };
                self.halted = false;
                self.rep_active = false;
                self.interrupt(&mut s, vec);
                // The acknowledge needs the bus: it follows any DMA.
                let c = IRQ_CLOCKS + s.extra + std::mem::take(&mut self.dma_bus);
                self.flush();
                return c;
            }
        }
        self.inhibit = false;
        if self.prefetch_model {
            let code = lin(self.sregs[CS], self.ip);
            self.fetch_wait = s.pcb.mem_waits(code) + s.bus.fetch_wait(code);
        }
        if self.halted {
            self.biu(0, 4, 0);
            return 4;
        }
        let trap = self.f(TF);
        let cont = self.rep_active;
        let (ip0, cs0) = (self.ip, self.sregs[CS]);
        let mut flushed = false;
        let mut c = match self.exec(&mut s) {
            Ok(c) => c,
            Err(Fault::Int(v)) => {
                self.rep_active = false;
                self.interrupt(&mut s, v);
                flushed = true;
                50
            }
        };
        self.instructions += 1;
        if trap && !self.rep_active {
            self.interrupt(&mut s, 1);
            c += 45;
            flushed = true;
        }
        let mut c = c + s.extra;
        if self.prefetch_model {
            // A repeated string instruction is decoded once.
            let used = if cont { 0 } else { s.fetched };
            let jumped = !self.rep_active
                && (self.sregs[CS] != cs0 || self.ip != ip0.wrapping_add(s.fetched as u16));
            if std::mem::take(&mut self.refill) {
                c += self.fetch_wait;
            }
            c += self.biu(used, c, s.cycles);
            if flushed || jumped {
                self.flush();
            }
        }
        c
    }

    /// Bus interface unit, for one instruction of `clocks` data-sheet
    /// clocks that consumed `used` code bytes and ran `bus` EU bus cycles.
    /// Returns the extra clocks the EU waited for code bytes.
    ///
    /// The 80186 prefetches a word (one 4-clock bus cycle, longer by the
    /// code range's wait states: `fetch_wait`) whenever the
    /// bus is idle and its 6-byte queue has 2 bytes free. Data-sheet
    /// clocks assume the bytes are already queued. Here the EU waits for
    /// the opcode and ModRM byte before it starts; displacement and
    /// immediate bytes may still arrive in bus clocks the instruction
    /// leaves idle, and the EU waits at the end for any that did not.
    /// Leftover idle clocks refill the queue.
    ///
    /// A DMA transfer (`dma_bus` clocks) takes the bus first: the EU runs
    /// on from the queue, the transfer uses the instruction's idle bus
    /// clocks, and the EU waits only for what does not fit (or, with too
    /// few bytes queued to start, for the whole transfer).
    fn biu(&mut self, used: u32, clocks: u32, bus: u32) -> u32 {
        let mut stall = 0;
        // A prefetch bus cycle: 4 clocks plus its wait states.
        let cyc = 4 + self.fetch_wait;
        let mut dma = std::mem::take(&mut self.dma_bus);
        let head = used.min(2);
        if self.queue < head && dma > 0 {
            stall += dma;
            dma = 0;
        }
        while self.queue < head {
            stall += cyc - self.partial;
            self.partial = 0;
            self.queue += 2;
        }
        self.queue -= head;
        let mut idle = clocks.saturating_sub(4 * bus) + self.partial;
        self.partial = 0;
        if dma > idle {
            stall += dma - idle;
            idle = 0;
        } else {
            idle -= dma;
        }
        let mut tail = used - head;
        while tail > 0 {
            if self.queue == 0 {
                if idle >= cyc {
                    idle -= cyc;
                } else {
                    stall += cyc - idle;
                    idle = 0;
                }
                self.queue += 2;
            }
            let n = tail.min(self.queue);
            self.queue -= n;
            tail -= n;
        }
        while idle >= cyc && self.queue <= 4 {
            self.queue += 2;
            idle -= cyc;
        }
        self.partial = if self.queue <= 4 {
            idle.min(cyc - 1)
        } else {
            0
        };
        stall
    }

    /// Queue flush on a jump or interrupt. Data-sheet transfer times
    /// include fetching the first word at the target.
    fn flush(&mut self) {
        self.queue = if self.ip & 1 != 0 { 1 } else { 2 };
        self.refill = true;
        self.partial = 0;
    }

    fn exec<B: Bus>(&mut self, s: &mut Sys<B>) -> R<u32> {
        self.start_ip = self.ip;
        self.seg_ovr = None;
        self.rep = 0;
        let mut pfx_clocks = 0;
        let op = loop {
            let b = self.fetch8(s);
            match b {
                0x26 => self.seg_ovr = Some(ES),
                0x2E => self.seg_ovr = Some(CS),
                0x36 => self.seg_ovr = Some(SS),
                0x3E => self.seg_ovr = Some(DS),
                0xF0 => {}
                0xF2 | 0xF3 => {
                    self.rep = b;
                    continue;
                }
                _ => break b,
            }
            pfx_clocks += 2;
        };
        let c = self.exec_op(s, op)?;
        Ok(c + pfx_clocks)
    }

    fn invalid(&mut self) -> R<u32> {
        // 80186: invalid opcodes trap to INT 6 with CS:IP of the opcode.
        self.ip = self.start_ip;
        Err(Fault::Int(6))
    }

    #[allow(clippy::cognitive_complexity)]
    fn exec_op<B: Bus>(&mut self, s: &mut Sys<B>, op: u8) -> R<u32> {
        let cyc = |m: &ModRm, r: u32, mem: u32| if m.is_mem() { mem } else { r };
        match op {
            // ALU r/m, reg forms
            0x00..=0x3F if op & 7 < 6 => {
                let alu = (op >> 3) & 7;
                match op & 7 {
                    0 => {
                        let m = self.modrm(s);
                        let a = self.get_rm8(s, &m);
                        let r = self.alu8(alu, a, self.r8(m.reg));
                        if alu != 7 {
                            self.set_rm8(s, &m, r);
                        }
                        Ok(cyc(&m, 3, 10))
                    }
                    1 => {
                        let m = self.modrm(s);
                        let a = self.get_rm16(s, &m);
                        let r = self.alu16(alu, a, self.regs[m.reg as usize]);
                        if alu != 7 {
                            self.set_rm16(s, &m, r);
                        }
                        Ok(cyc(&m, 3, 10))
                    }
                    2 => {
                        let m = self.modrm(s);
                        let b = self.get_rm8(s, &m);
                        let r = self.alu8(alu, self.r8(m.reg), b);
                        if alu != 7 {
                            self.w8(m.reg, r);
                        }
                        Ok(cyc(&m, 3, 10))
                    }
                    3 => {
                        let m = self.modrm(s);
                        let b = self.get_rm16(s, &m);
                        let r = self.alu16(alu, self.regs[m.reg as usize], b);
                        if alu != 7 {
                            self.regs[m.reg as usize] = r;
                        }
                        Ok(cyc(&m, 3, 10))
                    }
                    4 => {
                        let b = self.fetch8(s);
                        let r = self.alu8(alu, self.regs[AX] as u8, b);
                        if alu != 7 {
                            self.w8(0, r);
                        }
                        Ok(3)
                    }
                    _ => {
                        let b = self.fetch16(s);
                        let r = self.alu16(alu, self.regs[AX], b);
                        if alu != 7 {
                            self.regs[AX] = r;
                        }
                        Ok(4)
                    }
                }
            }
            0x06 | 0x0E | 0x16 | 0x1E => {
                let v = self.sregs[(op >> 3) as usize];
                self.push(s, v);
                Ok(9)
            }
            0x07 | 0x17 | 0x1F => {
                let v = self.pop(s);
                let sr = (op >> 3) as usize;
                self.sregs[sr] = v;
                if sr == SS {
                    self.inhibit = true;
                }
                Ok(8)
            }
            0x0F => self.invalid(),
            0x27 => {
                // DAA
                let al = self.regs[AX] as u8;
                let old_cf = self.f(CF);
                let mut r = al;
                if al & 0x0F > 9 || self.f(AF) {
                    r = r.wrapping_add(6);
                    self.setf(AF, true);
                } else {
                    self.setf(AF, false);
                }
                if al > 0x99 || old_cf {
                    r = r.wrapping_add(0x60);
                    self.setf(CF, true);
                } else {
                    self.setf(CF, false);
                }
                self.w8(0, r);
                self.szp8(r);
                Ok(4)
            }
            0x2F => {
                // DAS
                let al = self.regs[AX] as u8;
                let old_cf = self.f(CF);
                let mut r = al;
                if al & 0x0F > 9 || self.f(AF) {
                    r = r.wrapping_sub(6);
                    self.setf(AF, true);
                } else {
                    self.setf(AF, false);
                }
                if al > 0x99 || old_cf {
                    r = r.wrapping_sub(0x60);
                    self.setf(CF, true);
                } else {
                    self.setf(CF, false);
                }
                self.w8(0, r);
                self.szp8(r);
                Ok(4)
            }
            0x37 | 0x3F => {
                // AAA / AAS
                let al = self.regs[AX] as u8;
                if al & 0x0F > 9 || self.f(AF) {
                    if op == 0x37 {
                        self.regs[AX] = self.regs[AX].wrapping_add(0x106);
                    } else {
                        self.regs[AX] = self.regs[AX].wrapping_sub(6);
                        let ah = (self.regs[AX] >> 8) as u8;
                        self.w8(4, ah.wrapping_sub(1));
                    }
                    self.flags |= AF | CF;
                } else {
                    self.flags &= !(AF | CF);
                }
                let al = self.regs[AX] as u8 & 0x0F;
                self.w8(0, al);
                Ok(if op == 0x37 { 8 } else { 7 })
            }
            0x40..=0x47 => {
                let r = (op & 7) as usize;
                self.regs[r] = self.inc16(self.regs[r]);
                Ok(3)
            }
            0x48..=0x4F => {
                let r = (op & 7) as usize;
                self.regs[r] = self.dec16(self.regs[r]);
                Ok(3)
            }
            0x50..=0x57 => {
                // 8086/80186: PUSH SP pushes the decremented value.
                let r = (op & 7) as usize;
                self.regs[SP] = self.regs[SP].wrapping_sub(2);
                let v = self.regs[r];
                s.wr16(self.sregs[SS], self.regs[SP], v);
                Ok(10)
            }
            0x58..=0x5F => {
                let v = self.pop(s);
                self.regs[(op & 7) as usize] = v;
                Ok(10)
            }
            0x60 => {
                let sp = self.regs[SP];
                for r in [AX, CX, DX, BX] {
                    let v = self.regs[r];
                    self.push(s, v);
                }
                self.push(s, sp);
                for r in [BP, SI, DI] {
                    let v = self.regs[r];
                    self.push(s, v);
                }
                Ok(36)
            }
            0x61 => {
                for r in [DI, SI, BP] {
                    self.regs[r] = self.pop(s);
                }
                self.regs[SP] = self.regs[SP].wrapping_add(2);
                for r in [BX, DX, CX, AX] {
                    self.regs[r] = self.pop(s);
                }
                Ok(51)
            }
            0x62 => {
                // BOUND
                let m = self.modrm(s);
                if !m.is_mem() {
                    return self.invalid();
                }
                let lo = s.rd16(m.seg, m.off) as i16;
                let hi = s.rd16(m.seg, m.off.wrapping_add(2)) as i16;
                let v = self.regs[m.reg as usize] as i16;
                if v < lo || v > hi {
                    self.ip = self.start_ip;
                    return Err(Fault::Int(5));
                }
                Ok(33)
            }
            0x63..=0x67 => self.invalid(),
            0x68 => {
                let v = self.fetch16(s);
                self.push(s, v);
                Ok(10)
            }
            0x69 | 0x6B => {
                let m = self.modrm(s);
                let a = self.get_rm16(s, &m) as i16 as i32;
                let b = if op == 0x69 {
                    self.fetch16(s) as i16 as i32
                } else {
                    self.fetch8(s) as i8 as i32
                };
                let r = a * b;
                self.regs[m.reg as usize] = r as u16;
                let ovf = r != (r as i16) as i32;
                self.setf(CF, ovf);
                self.setf(OF, ovf);
                Ok(cyc(&m, 23, 30))
            }
            0x6A => {
                let v = self.fetch8(s) as i8 as u16;
                self.push(s, v);
                Ok(10)
            }
            0x6C..=0x6F | 0xA4..=0xA7 | 0xAA..=0xAF => self.string_op(s, op),
            0x70..=0x7F => {
                let d = self.fetch8(s) as i8 as u16;
                if self.cond(op & 0xF) {
                    self.ip = self.ip.wrapping_add(d);
                    Ok(13)
                } else {
                    Ok(4)
                }
            }
            0x80..=0x83 => {
                let m = self.modrm(s);
                let alu = m.reg;
                if op & 1 == 0 {
                    let a = self.get_rm8(s, &m);
                    let b = self.fetch8(s);
                    let r = self.alu8(alu, a, b);
                    if alu != 7 {
                        self.set_rm8(s, &m, r);
                    }
                } else {
                    let a = self.get_rm16(s, &m);
                    let b = if op == 0x81 {
                        self.fetch16(s)
                    } else {
                        self.fetch8(s) as i8 as u16
                    };
                    let r = self.alu16(alu, a, b);
                    if alu != 7 {
                        self.set_rm16(s, &m, r);
                    }
                }
                Ok(cyc(&m, 4, if alu == 7 { 10 } else { 16 }))
            }
            0x84 => {
                let m = self.modrm(s);
                let a = self.get_rm8(s, &m);
                self.alu8(4, a, self.r8(m.reg));
                Ok(cyc(&m, 3, 10))
            }
            0x85 => {
                let m = self.modrm(s);
                let a = self.get_rm16(s, &m);
                self.alu16(4, a, self.regs[m.reg as usize]);
                Ok(cyc(&m, 3, 10))
            }
            0x86 => {
                let m = self.modrm(s);
                let a = self.get_rm8(s, &m);
                let b = self.r8(m.reg);
                self.set_rm8(s, &m, b);
                self.w8(m.reg, a);
                Ok(cyc(&m, 4, 17))
            }
            0x87 => {
                let m = self.modrm(s);
                let a = self.get_rm16(s, &m);
                let b = self.regs[m.reg as usize];
                self.set_rm16(s, &m, b);
                self.regs[m.reg as usize] = a;
                Ok(cyc(&m, 4, 17))
            }
            0x88 => {
                let m = self.modrm(s);
                let v = self.r8(m.reg);
                self.set_rm8(s, &m, v);
                Ok(cyc(&m, 2, 12))
            }
            0x89 => {
                let m = self.modrm(s);
                let v = self.regs[m.reg as usize];
                self.set_rm16(s, &m, v);
                Ok(cyc(&m, 2, 12))
            }
            0x8A => {
                let m = self.modrm(s);
                let v = self.get_rm8(s, &m);
                self.w8(m.reg, v);
                Ok(cyc(&m, 2, 9))
            }
            0x8B => {
                let m = self.modrm(s);
                let v = self.get_rm16(s, &m);
                self.regs[m.reg as usize] = v;
                Ok(cyc(&m, 2, 9))
            }
            0x8C => {
                let m = self.modrm(s);
                let v = self.sregs[(m.reg & 3) as usize];
                self.set_rm16(s, &m, v);
                Ok(cyc(&m, 2, 11))
            }
            0x8D => {
                let m = self.modrm(s);
                if !m.is_mem() {
                    return self.invalid();
                }
                self.regs[m.reg as usize] = m.off;
                Ok(6)
            }
            0x8E => {
                let m = self.modrm(s);
                let v = self.get_rm16(s, &m);
                let sr = (m.reg & 3) as usize;
                self.sregs[sr] = v;
                if sr == SS {
                    self.inhibit = true;
                }
                Ok(cyc(&m, 2, 9))
            }
            0x8F => {
                let m = self.modrm(s);
                let v = self.pop(s);
                self.set_rm16(s, &m, v);
                Ok(cyc(&m, 10, 20))
            }
            0x90 => Ok(3),
            0x91..=0x97 => {
                let r = (op & 7) as usize;
                self.regs.swap(AX, r);
                Ok(3)
            }
            0x98 => {
                self.regs[AX] = self.regs[AX] as u8 as i8 as u16;
                Ok(2)
            }
            0x99 => {
                self.regs[DX] = if self.regs[AX] & 0x8000 != 0 {
                    0xFFFF
                } else {
                    0
                };
                Ok(4)
            }
            0x9A => {
                let ip = self.fetch16(s);
                let cs = self.fetch16(s);
                let ocs = self.sregs[CS];
                self.push(s, ocs);
                let oip = self.ip;
                self.push(s, oip);
                self.sregs[CS] = cs;
                self.ip = ip;
                Ok(23)
            }
            // WAIT: 6 clocks, then hold until TEST is low.
            0x9B => Ok(6 + s.bus.test_wait()),
            0x9C => {
                let f = self.flags;
                self.push(s, f);
                Ok(9)
            }
            0x9D => {
                let v = self.pop(s);
                self.set_flags(v);
                Ok(8)
            }
            0x9E => {
                let ah = self.regs[AX] >> 8;
                self.flags = (self.flags & 0xFF00) | (ah & 0xD5) | 0x02;
                Ok(3)
            }
            0x9F => {
                let f = self.flags as u8;
                self.w8(4, f);
                Ok(2)
            }
            0xA0 => {
                let off = self.fetch16(s);
                let v = s.rd8(lin(self.dseg(DS), off));
                self.w8(0, v);
                Ok(8)
            }
            0xA1 => {
                let off = self.fetch16(s);
                self.regs[AX] = s.rd16(self.dseg(DS), off);
                Ok(8)
            }
            0xA2 => {
                let off = self.fetch16(s);
                s.wr8(lin(self.dseg(DS), off), self.regs[AX] as u8);
                Ok(9)
            }
            0xA3 => {
                let off = self.fetch16(s);
                s.wr16(self.dseg(DS), off, self.regs[AX]);
                Ok(9)
            }
            0xA8 => {
                let b = self.fetch8(s);
                self.alu8(4, self.regs[AX] as u8, b);
                Ok(3)
            }
            0xA9 => {
                let b = self.fetch16(s);
                self.alu16(4, self.regs[AX], b);
                Ok(4)
            }
            0xB0..=0xB7 => {
                let v = self.fetch8(s);
                self.w8(op & 7, v);
                Ok(3)
            }
            0xB8..=0xBF => {
                self.regs[(op & 7) as usize] = self.fetch16(s);
                Ok(4)
            }
            0xC0 | 0xC1 | 0xD0..=0xD3 => {
                let m = self.modrm(s);
                let count = match op {
                    0xC0 | 0xC1 => self.fetch8(s) & 0x1F,
                    0xD0 | 0xD1 => 1,
                    _ => self.regs[CX] as u8 & 0x1F,
                };
                if op & 1 == 0 {
                    let v = self.get_rm8(s, &m) as u16;
                    let r = self.shift(m.reg, v, count, 8);
                    self.set_rm8(s, &m, r as u8);
                } else {
                    let v = self.get_rm16(s, &m);
                    let r = self.shift(m.reg, v, count, 16);
                    self.set_rm16(s, &m, r);
                }
                let n = count as u32;
                Ok(if op == 0xD0 || op == 0xD1 {
                    cyc(&m, 2, 15)
                } else {
                    cyc(&m, 5 + n, 17 + n)
                })
            }
            0xC2 | 0xC3 => {
                let n = if op == 0xC2 { self.fetch16(s) } else { 0 };
                self.ip = self.pop(s);
                self.regs[SP] = self.regs[SP].wrapping_add(n);
                Ok(if op == 0xC2 { 18 } else { 16 })
            }
            0xC4 | 0xC5 => {
                let m = self.modrm(s);
                if !m.is_mem() {
                    return self.invalid();
                }
                let off = s.rd16(m.seg, m.off);
                let seg = s.rd16(m.seg, m.off.wrapping_add(2));
                self.regs[m.reg as usize] = off;
                self.sregs[if op == 0xC4 { ES } else { DS }] = seg;
                Ok(18)
            }
            0xC6 => {
                let m = self.modrm(s);
                let v = self.fetch8(s);
                self.set_rm8(s, &m, v);
                Ok(cyc(&m, 3, 12))
            }
            0xC7 => {
                let m = self.modrm(s);
                let v = self.fetch16(s);
                self.set_rm16(s, &m, v);
                Ok(cyc(&m, 4, 13))
            }
            0xC8 => {
                // ENTER
                let size = self.fetch16(s);
                let level = self.fetch8(s) & 0x1F;
                let bp = self.regs[BP];
                self.push(s, bp);
                let frame = self.regs[SP];
                if level > 0 {
                    for _ in 1..level {
                        self.regs[BP] = self.regs[BP].wrapping_sub(2);
                        let v = s.rd16(self.sregs[SS], self.regs[BP]);
                        self.push(s, v);
                    }
                    self.push(s, frame);
                }
                self.regs[BP] = frame;
                self.regs[SP] = self.regs[SP].wrapping_sub(size);
                Ok(match level {
                    0 => 15,
                    1 => 25,
                    n => 22 + 16 * (n as u32 - 1),
                })
            }
            0xC9 => {
                self.regs[SP] = self.regs[BP];
                self.regs[BP] = self.pop(s);
                Ok(8)
            }
            0xCA | 0xCB => {
                let n = if op == 0xCA { self.fetch16(s) } else { 0 };
                self.ip = self.pop(s);
                self.sregs[CS] = self.pop(s);
                self.regs[SP] = self.regs[SP].wrapping_add(n);
                Ok(if op == 0xCA { 25 } else { 22 })
            }
            0xCC => {
                self.interrupt(s, 3);
                Ok(45)
            }
            0xCD => {
                let v = self.fetch8(s);
                self.interrupt(s, v);
                Ok(47)
            }
            0xCE => {
                if self.f(OF) {
                    self.interrupt(s, 4);
                    Ok(48)
                } else {
                    Ok(4)
                }
            }
            0xCF => {
                self.ip = self.pop(s);
                self.sregs[CS] = self.pop(s);
                let f = self.pop(s);
                self.set_flags(f);
                Ok(28)
            }
            0xD4 => {
                // AAM
                let base = self.fetch8(s);
                if base == 0 {
                    return Err(Fault::Int(0));
                }
                let al = self.regs[AX] as u8;
                self.w8(4, al / base);
                let r = al % base;
                self.w8(0, r);
                self.szp8(r);
                Ok(19)
            }
            0xD5 => {
                // AAD
                let base = self.fetch8(s);
                let al = self.regs[AX] as u8;
                let ah = (self.regs[AX] >> 8) as u8;
                let r = al.wrapping_add(ah.wrapping_mul(base));
                self.regs[AX] = r as u16;
                self.szp8(r);
                Ok(15)
            }
            0xD6 => {
                // SETALC (undocumented)
                let v = if self.f(CF) { 0xFF } else { 0 };
                self.w8(0, v);
                Ok(3)
            }
            0xD7 => {
                let off = self.regs[BX].wrapping_add(self.regs[AX] & 0xFF);
                let v = s.rd8(lin(self.dseg(DS), off));
                self.w8(0, v);
                Ok(11)
            }
            0xD8..=0xDF => {
                // ESC: no coprocessor. Trap if RELREG.ET, else skip operand.
                if s.pcb.esc_trap() {
                    self.ip = self.start_ip;
                    return Err(Fault::Int(7));
                }
                let m = self.modrm(s);
                if m.is_mem() {
                    let _ = s.rd16(m.seg, m.off);
                }
                Ok(6)
            }
            0xE0..=0xE2 => {
                let d = self.fetch8(s) as i8 as u16;
                self.regs[CX] = self.regs[CX].wrapping_sub(1);
                let z = self.f(ZF);
                let take = self.regs[CX] != 0
                    && match op {
                        0xE0 => !z,
                        0xE1 => z,
                        _ => true,
                    };
                if take {
                    self.ip = self.ip.wrapping_add(d);
                    Ok(16)
                } else {
                    Ok(6)
                }
            }
            0xE3 => {
                let d = self.fetch8(s) as i8 as u16;
                if self.regs[CX] == 0 {
                    self.ip = self.ip.wrapping_add(d);
                    Ok(15)
                } else {
                    Ok(5)
                }
            }
            0xE4 => {
                let p = self.fetch8(s) as u16;
                let v = s.in8(p);
                self.w8(0, v);
                Ok(10)
            }
            0xE5 => {
                let p = self.fetch8(s) as u16;
                self.regs[AX] = s.in16(p);
                Ok(10)
            }
            0xE6 => {
                let p = self.fetch8(s) as u16;
                s.out8(p, self.regs[AX] as u8);
                Ok(9)
            }
            0xE7 => {
                let p = self.fetch8(s) as u16;
                s.out16(p, self.regs[AX]);
                Ok(9)
            }
            0xE8 => {
                let d = self.fetch16(s);
                let ip = self.ip;
                self.push(s, ip);
                self.ip = self.ip.wrapping_add(d);
                Ok(15)
            }
            0xE9 => {
                let d = self.fetch16(s);
                self.ip = self.ip.wrapping_add(d);
                Ok(14)
            }
            0xEA => {
                let ip = self.fetch16(s);
                let cs = self.fetch16(s);
                self.ip = ip;
                self.sregs[CS] = cs;
                Ok(14)
            }
            0xEB => {
                let d = self.fetch8(s) as i8 as u16;
                self.ip = self.ip.wrapping_add(d);
                Ok(14)
            }
            0xEC => {
                let v = s.in8(self.regs[DX]);
                self.w8(0, v);
                Ok(8)
            }
            0xED => {
                self.regs[AX] = s.in16(self.regs[DX]);
                Ok(8)
            }
            0xEE => {
                s.out8(self.regs[DX], self.regs[AX] as u8);
                Ok(7)
            }
            0xEF => {
                s.out16(self.regs[DX], self.regs[AX]);
                Ok(7)
            }
            0xF1 => self.invalid(),
            0xF4 => {
                self.halted = true;
                Ok(2)
            }
            0xF5 => {
                self.flags ^= CF;
                Ok(2)
            }
            0xF6 | 0xF7 => self.group3(s, op),
            0xF8 => {
                self.flags &= !CF;
                Ok(2)
            }
            0xF9 => {
                self.flags |= CF;
                Ok(2)
            }
            0xFA => {
                self.flags &= !IF;
                Ok(2)
            }
            0xFB => {
                if !self.f(IF) {
                    self.inhibit = true;
                }
                self.flags |= IF;
                Ok(2)
            }
            0xFC => {
                self.flags &= !DF;
                Ok(2)
            }
            0xFD => {
                self.flags |= DF;
                Ok(2)
            }
            0xFE => {
                let m = self.modrm(s);
                let v = self.get_rm8(s, &m);
                let r = match m.reg {
                    0 => self.inc8(v),
                    1 => self.dec8(v),
                    _ => return self.invalid(),
                };
                self.set_rm8(s, &m, r);
                Ok(cyc(&m, 3, 15))
            }
            0xFF => {
                let m = self.modrm(s);
                match m.reg {
                    0 | 1 => {
                        let v = self.get_rm16(s, &m);
                        let r = if m.reg == 0 {
                            self.inc16(v)
                        } else {
                            self.dec16(v)
                        };
                        self.set_rm16(s, &m, r);
                        Ok(cyc(&m, 3, 15))
                    }
                    2 => {
                        let t = self.get_rm16(s, &m);
                        let ip = self.ip;
                        self.push(s, ip);
                        self.ip = t;
                        Ok(cyc(&m, 13, 19))
                    }
                    3 => {
                        if !m.is_mem() {
                            return self.invalid();
                        }
                        let ip = s.rd16(m.seg, m.off);
                        let cs = s.rd16(m.seg, m.off.wrapping_add(2));
                        let ocs = self.sregs[CS];
                        self.push(s, ocs);
                        let oip = self.ip;
                        self.push(s, oip);
                        self.ip = ip;
                        self.sregs[CS] = cs;
                        Ok(38)
                    }
                    4 => {
                        self.ip = self.get_rm16(s, &m);
                        Ok(cyc(&m, 11, 17))
                    }
                    5 => {
                        if !m.is_mem() {
                            return self.invalid();
                        }
                        self.ip = s.rd16(m.seg, m.off);
                        self.sregs[CS] = s.rd16(m.seg, m.off.wrapping_add(2));
                        Ok(26)
                    }
                    6 => {
                        let v = self.get_rm16(s, &m);
                        self.push(s, v);
                        Ok(cyc(&m, 10, 16))
                    }
                    _ => self.invalid(),
                }
            }
            // 0x26/0x2E/0x36/0x3E/0xF0/0xF2/0xF3 are consumed as prefixes.
            _ => self.invalid(),
        }
    }

    fn cond(&self, c: u8) -> bool {
        let r = match c >> 1 {
            0 => self.f(OF),
            1 => self.f(CF),
            2 => self.f(ZF),
            3 => self.f(CF) || self.f(ZF),
            4 => self.f(SF),
            5 => self.f(PF),
            6 => self.f(SF) != self.f(OF),
            _ => self.f(ZF) || (self.f(SF) != self.f(OF)),
        };
        r ^ (c & 1 != 0)
    }

    fn group3<B: Bus>(&mut self, s: &mut Sys<B>, op: u8) -> R<u32> {
        let m = self.modrm(s);
        let mem = m.is_mem();
        let cyc = |r: u32, mm: u32| if mem { mm } else { r };
        if op == 0xF6 {
            let v = self.get_rm8(s, &m);
            match m.reg {
                0 | 1 => {
                    let b = self.fetch8(s);
                    self.alu8(4, v, b);
                    Ok(cyc(4, 10))
                }
                2 => {
                    self.set_rm8(s, &m, !v);
                    Ok(cyc(3, 10))
                }
                3 => {
                    let r = self.alu8(5, 0, v);
                    self.set_rm8(s, &m, r);
                    Ok(cyc(3, 10))
                }
                4 => {
                    let r = (self.regs[AX] as u8 as u16) * v as u16;
                    self.regs[AX] = r;
                    let o = r & 0xFF00 != 0;
                    self.setf(CF, o);
                    self.setf(OF, o);
                    Ok(cyc(26, 32))
                }
                5 => {
                    let r = (self.regs[AX] as u8 as i8 as i16) * (v as i8 as i16);
                    self.regs[AX] = r as u16;
                    let o = r != (r as i8) as i16;
                    self.setf(CF, o);
                    self.setf(OF, o);
                    Ok(cyc(25, 32))
                }
                6 => {
                    if v == 0 {
                        return Err(Fault::Int(0));
                    }
                    let n = self.regs[AX];
                    let q = n / v as u16;
                    if q > 0xFF {
                        return Err(Fault::Int(0));
                    }
                    let r = n % v as u16;
                    self.regs[AX] = (r << 8) | q;
                    Ok(cyc(29, 35))
                }
                _ => {
                    if v == 0 {
                        return Err(Fault::Int(0));
                    }
                    let n = self.regs[AX] as i16 as i32;
                    let d = v as i8 as i32;
                    let q = n / d;
                    if !(-128..=127).contains(&q) {
                        return Err(Fault::Int(0));
                    }
                    let r = n % d;
                    self.regs[AX] = ((r as u8 as u16) << 8) | (q as u8 as u16);
                    Ok(cyc(48, 54))
                }
            }
        } else {
            let v = self.get_rm16(s, &m);
            match m.reg {
                0 | 1 => {
                    let b = self.fetch16(s);
                    self.alu16(4, v, b);
                    Ok(cyc(4, 10))
                }
                2 => {
                    self.set_rm16(s, &m, !v);
                    Ok(cyc(3, 10))
                }
                3 => {
                    let r = self.alu16(5, 0, v);
                    self.set_rm16(s, &m, r);
                    Ok(cyc(3, 10))
                }
                4 => {
                    let r = (self.regs[AX] as u32) * v as u32;
                    self.regs[AX] = r as u16;
                    self.regs[DX] = (r >> 16) as u16;
                    let o = r & 0xFFFF_0000 != 0;
                    self.setf(CF, o);
                    self.setf(OF, o);
                    Ok(cyc(35, 41))
                }
                5 => {
                    let r = (self.regs[AX] as i16 as i32) * (v as i16 as i32);
                    self.regs[AX] = r as u16;
                    self.regs[DX] = (r >> 16) as u16;
                    let o = r != (r as i16) as i32;
                    self.setf(CF, o);
                    self.setf(OF, o);
                    Ok(cyc(34, 40))
                }
                6 => {
                    if v == 0 {
                        return Err(Fault::Int(0));
                    }
                    let n = ((self.regs[DX] as u32) << 16) | self.regs[AX] as u32;
                    let q = n / v as u32;
                    if q > 0xFFFF {
                        return Err(Fault::Int(0));
                    }
                    self.regs[AX] = q as u16;
                    self.regs[DX] = (n % v as u32) as u16;
                    Ok(cyc(38, 44))
                }
                _ => {
                    if v == 0 {
                        return Err(Fault::Int(0));
                    }
                    let n = (((self.regs[DX] as u32) << 16) | self.regs[AX] as u32) as i32 as i64;
                    let d = v as i16 as i64;
                    let q = n / d;
                    if !(-32768..=32767).contains(&q) {
                        return Err(Fault::Int(0));
                    }
                    self.regs[AX] = q as u16;
                    self.regs[DX] = (n % d) as u16;
                    Ok(cyc(57, 63))
                }
            }
        }
    }

    /// String instructions, one element per call. With a REP prefix the
    /// IP is rewound to the instruction start until the count runs out,
    /// so interrupts are serviced between iterations as on the real chip.
    fn string_op<B: Bus>(&mut self, s: &mut Sys<B>, op: u8) -> R<u32> {
        let word = op & 1 != 0;
        let delta: u16 = if word { 2 } else { 1 };
        let step = |v: u16, df: bool| {
            if df {
                v.wrapping_sub(delta)
            } else {
                v.wrapping_add(delta)
            }
        };
        let df = self.f(DF);
        // (single, rep base, rep per-iteration)
        let (single, base, per) = match op {
            0x6C | 0x6D => (14, 8, 8),
            0x6E | 0x6F => (14, 8, 8),
            0xA4 | 0xA5 => (14, 8, 8),
            0xA6 | 0xA7 => (22, 5, 22),
            0xAA | 0xAB => (10, 6, 9),
            0xAC | 0xAD => (12, 6, 11),
            _ => (15, 5, 15), // SCAS
        };
        let rep = self.rep != 0;
        if rep && self.regs[CX] == 0 {
            self.rep_active = false;
            return Ok(base);
        }
        let src_seg = self.dseg(DS);
        let es = self.sregs[ES];
        match op {
            0x6C | 0x6D => {
                let port = self.regs[DX];
                if word {
                    let v = s.in16(port);
                    s.wr16(es, self.regs[DI], v);
                } else {
                    let v = s.in8(port);
                    s.wr8(lin(es, self.regs[DI]), v);
                }
                self.regs[DI] = step(self.regs[DI], df);
            }
            0x6E | 0x6F => {
                let port = self.regs[DX];
                if word {
                    let v = s.rd16(src_seg, self.regs[SI]);
                    s.out16(port, v);
                } else {
                    let v = s.rd8(lin(src_seg, self.regs[SI]));
                    s.out8(port, v);
                }
                self.regs[SI] = step(self.regs[SI], df);
            }
            0xA4 | 0xA5 => {
                if word {
                    let v = s.rd16(src_seg, self.regs[SI]);
                    s.wr16(es, self.regs[DI], v);
                } else {
                    let v = s.rd8(lin(src_seg, self.regs[SI]));
                    s.wr8(lin(es, self.regs[DI]), v);
                }
                self.regs[SI] = step(self.regs[SI], df);
                self.regs[DI] = step(self.regs[DI], df);
            }
            0xA6 | 0xA7 => {
                if word {
                    let a = s.rd16(src_seg, self.regs[SI]);
                    let b = s.rd16(es, self.regs[DI]);
                    self.alu16(7, a, b);
                } else {
                    let a = s.rd8(lin(src_seg, self.regs[SI]));
                    let b = s.rd8(lin(es, self.regs[DI]));
                    self.alu8(7, a, b);
                }
                self.regs[SI] = step(self.regs[SI], df);
                self.regs[DI] = step(self.regs[DI], df);
            }
            0xAA | 0xAB => {
                if word {
                    s.wr16(es, self.regs[DI], self.regs[AX]);
                } else {
                    s.wr8(lin(es, self.regs[DI]), self.regs[AX] as u8);
                }
                self.regs[DI] = step(self.regs[DI], df);
            }
            0xAC | 0xAD => {
                if word {
                    self.regs[AX] = s.rd16(src_seg, self.regs[SI]);
                } else {
                    let v = s.rd8(lin(src_seg, self.regs[SI]));
                    self.w8(0, v);
                }
                self.regs[SI] = step(self.regs[SI], df);
            }
            _ => {
                if word {
                    let b = s.rd16(es, self.regs[DI]);
                    self.alu16(7, self.regs[AX], b);
                } else {
                    let b = s.rd8(lin(es, self.regs[DI]));
                    self.alu8(7, self.regs[AX] as u8, b);
                }
                self.regs[DI] = step(self.regs[DI], df);
            }
        }
        if !rep {
            return Ok(single);
        }
        let first = !self.rep_active;
        self.regs[CX] = self.regs[CX].wrapping_sub(1);
        let mut done = self.regs[CX] == 0;
        if matches!(op, 0xA6 | 0xA7 | 0xAE | 0xAF) {
            let z = self.f(ZF);
            if (self.rep == 0xF3 && !z) || (self.rep == 0xF2 && z) {
                done = true;
            }
        }
        if done {
            self.rep_active = false;
        } else {
            self.rep_active = true;
            self.ip = self.start_ip;
        }
        Ok(per + if first { base } else { 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::I186;

    struct Ram {
        mem: Vec<u8>,
        io: Vec<(u16, u16)>,
    }

    /// A bus whose TEST pin stays high for `busy` more clocks.
    struct Busy {
        ram: Ram,
        busy: u32,
    }
    impl Bus for Busy {
        fn mem_read(&mut self, a: u32, s: u8) -> u16 {
            self.ram.mem_read(a, s)
        }
        fn mem_write(&mut self, a: u32, s: u8, d: u16) {
            self.ram.mem_write(a, s, d)
        }
        fn io_read(&mut self, p: u16, s: u8) -> u16 {
            self.ram.io_read(p, s)
        }
        fn io_write(&mut self, p: u16, s: u8, d: u16) {
            self.ram.io_write(p, s, d)
        }
        fn test_wait(&mut self) -> u32 {
            std::mem::take(&mut self.busy)
        }
    }

    /// RAM whose code fetches take `fw` wait states.
    struct SlowCode {
        ram: Ram,
        fw: u32,
    }
    impl Bus for SlowCode {
        fn mem_read(&mut self, a: u32, s: u8) -> u16 {
            self.ram.mem_read(a, s)
        }
        fn mem_write(&mut self, a: u32, s: u8, d: u16) {
            self.ram.mem_write(a, s, d)
        }
        fn io_read(&mut self, p: u16, s: u8) -> u16 {
            self.ram.io_read(p, s)
        }
        fn io_write(&mut self, p: u16, s: u8, d: u16) {
            self.ram.io_write(p, s, d)
        }
        fn fetch_wait(&mut self, _a: u32) -> u32 {
            self.fw
        }
    }

    /// RAM where every memory cycle takes `mw` wait states.
    struct SlowMem {
        ram: Ram,
        mw: u32,
    }
    impl Bus for SlowMem {
        fn mem_read(&mut self, a: u32, s: u8) -> u16 {
            self.ram.mem_read(a, s)
        }
        fn mem_write(&mut self, a: u32, s: u8, d: u16) {
            self.ram.mem_write(a, s, d)
        }
        fn io_read(&mut self, p: u16, s: u8) -> u16 {
            self.ram.io_read(p, s)
        }
        fn io_write(&mut self, p: u16, s: u8, d: u16) {
            self.ram.io_write(p, s, d)
        }
        fn mem_wait(&mut self, _a: u32) -> u32 {
            self.mw
        }
    }

    #[test]
    fn interrupt_sequence_takes_memory_wait_states() {
        // Non-cascade master mode (the Mindset BIOS's setting) runs no
        // INTA bus cycles: the only bus cycles are the three pushes and
        // the two vector-table reads, and each takes the board's waits.
        let run = |mw: u32| {
            let mut bus = SlowMem {
                ram: Ram {
                    mem: vec![0; 0x100000],
                    io: vec![],
                },
                mw,
            };
            let mut chip = I186::new();
            chip.cpu.sregs = [0, 0x0100, 0x2000, 0];
            chip.cpu.regs[SP] = 0x100;
            chip.cpu.flags |= IF;
            chip.pcb.write(0x1D, WORD, 0x0002); // INT1 unmasked, edge
            chip.pcb.set_int(1, true);
            chip.step(&mut bus)
        };
        assert_eq!(run(0), IRQ_CLOCKS);
        assert_eq!(run(2), IRQ_CLOCKS + 5 * 2);
    }

    #[test]
    fn prefetch_cycles_take_wait_states() {
        // 32 x mov ax,imm16: the BIU delivers 2 bytes per bus cycle, so
        // each 3-byte instruction takes 1.5 bus cycles: 6 clocks with no
        // wait state, 7.5 with one.
        let run = |fw: u32| {
            let mut bus = SlowCode {
                ram: Ram {
                    mem: vec![0; 0x100000],
                    io: vec![],
                },
                fw,
            };
            let code = [0xB8, 0x34, 0x12].repeat(32);
            bus.ram.mem[0x1000..0x1000 + code.len()].copy_from_slice(&code);
            let mut chip = I186::new();
            chip.cpu.sregs = [0, 0x0100, 0, 0];
            chip.cpu.ip = 0;
            (0..32).map(|_| chip.step(&mut bus)).skip(8).sum::<u32>()
        };
        assert_eq!(run(0), 24 * 6);
        assert_eq!(run(1), 24 * 15 / 2);
    }

    #[test]
    fn wait_holds_until_test_is_low() {
        let mut bus = Busy {
            ram: Ram {
                mem: vec![0; 0x100000],
                io: vec![],
            },
            busy: 100,
        };
        bus.ram.mem[0x1000] = 0x9B; // wait
        bus.ram.mem[0x1001] = 0x9B; // wait
        let mut chip = I186::new();
        chip.cpu.prefetch_model = false;
        chip.cpu.sregs = [0, 0x0100, 0, 0];
        chip.cpu.ip = 0;
        assert_eq!(chip.step(&mut bus), 6 + 100);
        assert_eq!(chip.step(&mut bus), 6, "TEST low: no hold");
    }

    impl Bus for Ram {
        fn mem_read(&mut self, a: u32, _s: u8) -> u16 {
            self.mem[a as usize] as u16 | (self.mem[a as usize + 1] as u16) << 8
        }
        fn mem_write(&mut self, a: u32, s: u8, d: u16) {
            if s & 1 != 0 {
                self.mem[a as usize] = d as u8;
            }
            if s & 2 != 0 {
                self.mem[a as usize + 1] = (d >> 8) as u8;
            }
        }
        fn io_read(&mut self, _p: u16, _s: u8) -> u16 {
            0xFFFF
        }
        fn io_write(&mut self, p: u16, _s: u8, d: u16) {
            self.io.push((p, d));
        }
    }

    fn run(code: &[u8], steps: usize) -> (I186, Ram) {
        let mut ram = Ram {
            mem: vec![0; 0x100000],
            io: vec![],
        };
        ram.mem[0x1000..0x1000 + code.len()].copy_from_slice(code);
        let mut chip = I186::new();
        chip.cpu.sregs = [0, 0x0100, 0x0000, 0];
        chip.cpu.ip = 0;
        chip.cpu.regs[SP] = 0x8000;
        for _ in 0..steps {
            chip.step(&mut ram);
        }
        (chip, ram)
    }

    #[test]
    fn mov_add_flags() {
        // mov ax,0x7FFF ; add ax,1
        let (c, _) = run(&[0xB8, 0xFF, 0x7F, 0x05, 0x01, 0x00], 2);
        assert_eq!(c.cpu.regs[AX], 0x8000);
        assert!(c.cpu.f(OF) && c.cpu.f(SF) && !c.cpu.f(CF) && c.cpu.f(AF));
    }

    #[test]
    fn rep_movsb_and_timing() {
        // mov si,0x2000; mov di,0x3000; mov cx,4; cld; rep movsb
        let code = [
            0xBE, 0x00, 0x20, 0xBF, 0x00, 0x30, 0xB9, 0x04, 0x00, 0xFC, 0xF3, 0xA4,
        ];
        let mut ram = Ram {
            mem: vec![0; 0x100000],
            io: vec![],
        };
        ram.mem[0x1000..0x1000 + code.len()].copy_from_slice(&code);
        ram.mem[0x2000..0x2004].copy_from_slice(b"ABCD");
        let mut chip = I186::new();
        chip.cpu.prefetch_model = false; // data-sheet clocks
        chip.cpu.sregs = [0, 0x0100, 0, 0];
        chip.cpu.ip = 0;
        let mut clocks = 0;
        for i in 0..8 {
            let c = chip.step(&mut ram);
            if i >= 4 {
                clocks += c;
            }
        }
        assert_eq!(&ram.mem[0x3000..0x3004], b"ABCD");
        assert_eq!(chip.cpu.regs[CX], 0);
        assert_eq!(clocks, 8 + 8 * 4, "REP MOVS = 8+8n");
    }

    /// Clocks of each of the first `n` steps of `code`.
    fn step_clocks(code: &[u8], n: usize, prefetch: bool) -> Vec<u32> {
        let mut ram = Ram {
            mem: vec![0; 0x100000],
            io: vec![],
        };
        ram.mem[0x1000..0x1000 + code.len()].copy_from_slice(code);
        let mut chip = I186::new();
        chip.cpu.prefetch_model = prefetch;
        chip.cpu.sregs = [0, 0x0100, 0, 0];
        chip.cpu.ip = 0;
        (0..n).map(|_| chip.step(&mut ram)).collect()
    }

    #[test]
    fn prefetch_bus_limits_long_instructions() {
        // 32 x mov ax,imm16: 3 bytes in 4 data-sheet clocks, but the BIU
        // only delivers 2 bytes per 4-clock bus cycle -> 6 clocks each.
        let code: Vec<u8> = (0..32).flat_map(|_| [0xB8, 0x34, 0x12]).collect();
        let off = step_clocks(&code, 32, false);
        assert!(off.iter().all(|&c| c == 4));
        let on = step_clocks(&code, 32, true);
        let steady: u32 = on[16..].iter().sum();
        assert_eq!(steady, 16 * 6, "{on:?}");
    }

    #[test]
    fn prefetch_hides_behind_slow_instructions() {
        // mul cx (26-28 clocks, no bus cycles) lets the queue fill, so the
        // following mov ax,imm16 runs at its data-sheet time; nops are
        // never starved (1 byte per 3 clocks).
        let mut code = Vec::new();
        for _ in 0..8 {
            code.extend([0xF7, 0xE1, 0xB8, 0x34, 0x12]);
        }
        let on = step_clocks(&code, 16, true);
        assert!(on[4..].chunks(2).all(|p| p[1] == 4), "{on:?}");
        let on = step_clocks(&[0x90; 64], 64, true);
        assert!(on[8..].iter().all(|&c| c == 3), "{on:?}");
    }

    #[test]
    fn dma_overlaps_execution() {
        // mul cx (26 clocks, no bus cycles) after a full queue: an 8-clock
        // DMA transfer fits in its idle bus time; a 40-clock one does not.
        let run = |dma: u32| {
            let mut ram = Ram {
                mem: vec![0; 0x100000],
                io: vec![],
            };
            let code = [0xF7, 0xE1].repeat(16);
            ram.mem[0x1000..0x1000 + code.len()].copy_from_slice(&code);
            let mut chip = I186::new();
            chip.cpu.sregs = [0, 0x0100, 0, 0];
            chip.cpu.ip = 0;
            for _ in 0..8 {
                chip.step(&mut ram);
            }
            chip.cpu.dma_bus = dma;
            chip.step(&mut ram)
        };
        let base = run(0);
        assert_eq!(run(8), base);
        // The queue still had to be refilled: the idle time went to DMA.
        assert!(run(40) > base);
        assert!(run(40) < base + 40);
    }

    #[test]
    fn dma_burst_holds_cpu_until_done() {
        // An unsynchronized word burst copies 1800h-1807h to 2000h-2007h;
        // the CPU's next instruction (mov ax,[2002h]) must see the copy:
        // DMA keeps the bus while the channel is requesting.
        let mut ram = Ram {
            mem: vec![0; 0x100000],
            io: vec![],
        };
        ram.mem[0x1000..0x1003].copy_from_slice(&[0xA1, 0x02, 0x20]);
        ram.mem[0x1802..0x1804].copy_from_slice(&[0x34, 0x12]);
        let mut chip = I186::new();
        chip.cpu.sregs = [0, 0x0100, 0, 0];
        chip.cpu.ip = 0;
        for (r, v) in [
            (0x60, 0x1800),
            (0x61, 0),
            (0x62, 0x2000),
            (0x63, 0),
            (0x64, 4),
        ] {
            chip.pcb.write(r, WORD, v);
        }
        chip.pcb.write(0x65, WORD, 0xB607); // mem->mem, inc, TC, unsync, word, start
        while chip.cpu.ip == 0 {
            chip.step(&mut ram);
        }
        assert_eq!(chip.cpu.regs[AX], 0x1234);
    }

    #[test]
    fn pusha_popa_enter_leave() {
        // mov ax,1; mov bx,2; pusha; xor ax,ax; popa; enter 4,0; leave
        let code = [
            0xB8, 0x01, 0x00, 0xBB, 0x02, 0x00, 0x60, 0x31, 0xC0, 0x61, 0xC8, 0x04, 0x00, 0x00,
            0xC9,
        ];
        let (c, _) = run(&code, 7);
        assert_eq!(c.cpu.regs[AX], 1);
        assert_eq!(c.cpu.regs[BX], 2);
        assert_eq!(c.cpu.regs[SP], 0x8000);
    }

    #[test]
    fn div_by_zero_traps() {
        // vector 0 -> 0x0200:0000 ; xor bl,bl ; div bl
        let mut ram = Ram {
            mem: vec![0; 0x100000],
            io: vec![],
        };
        ram.mem[0] = 0;
        ram.mem[1] = 0;
        ram.mem[2] = 0x00;
        ram.mem[3] = 0x02;
        ram.mem[0x1000..0x1004].copy_from_slice(&[0x30, 0xDB, 0xF6, 0xF3]);
        let mut chip = I186::new();
        chip.cpu.sregs = [0, 0x0100, 0, 0];
        chip.cpu.ip = 0;
        chip.cpu.regs[SP] = 0x8000;
        chip.step(&mut ram);
        chip.step(&mut ram);
        assert_eq!(chip.cpu.sregs[CS], 0x0200);
        assert_eq!(chip.cpu.ip, 0);
    }

    #[test]
    fn shift_count_masked_and_imul_imm() {
        // mov ax,1 ; mov cl,33 ; shl ax,cl (=> count 1) ; imul ax,ax,-3
        let code = [0xB8, 0x01, 0x00, 0xB1, 0x21, 0xD3, 0xE0, 0x6B, 0xC0, 0xFD];
        let (c, _) = run(&code, 4);
        assert_eq!(c.cpu.regs[AX], (-6i16) as u16);
    }

    #[test]
    fn invalid_opcode_int6() {
        let mut ram = Ram {
            mem: vec![0; 0x100000],
            io: vec![],
        };
        ram.mem[0x18..0x1C].copy_from_slice(&[0x34, 0x12, 0x00, 0x03]);
        ram.mem[0x1000] = 0x0F;
        let mut chip = I186::new();
        chip.cpu.sregs = [0, 0x0100, 0, 0];
        chip.cpu.ip = 0;
        chip.cpu.regs[SP] = 0x8000;
        chip.step(&mut ram);
        assert_eq!((chip.cpu.sregs[CS], chip.cpu.ip), (0x0300, 0x1234));
        // pushed IP points at the faulting opcode
        assert_eq!(ram.mem[0x7FFA], 0x00);
    }

    #[test]
    fn pcb_io_window() {
        // mov dx,0xFF28 ; mov ax,0x1234 ; out dx,ax  (Timer 0 count)
        let code = [0xBA, 0x50, 0xFF, 0xB8, 0x34, 0x12, 0xEF];
        let (c, ram) = run(&code, 3);
        assert_eq!(c.pcb.tmr_cnt[0], 0x1234);
        assert!(ram.io.is_empty(), "PCB access must not reach the bus");
    }
}
