//! 80186 Peripheral Control Block (PCB).
//!
//! Register semantics are ported from `T2000_MiSTer/rtl/i80186_pcb.sv`
//! (which in turn follows MAME `i186.cpp` and the Intel 80186 data sheet):
//! master-mode interrupt controller, three 16-bit timers clocked at
//! CLKOUT/4, two DMA channels, chip-select registers and RELREG.

use crate::bus::{Bus, ByteSel, HI, LO, WORD};

const TMR_EN: u16 = 1 << 15;
const TMR_INH: u16 = 1 << 14;
const TMR_INT: u16 = 1 << 13;
const TMR_RIU: u16 = 1 << 12;
const TMR_MC: u16 = 1 << 5;
const TMR_RTG: u16 = 1 << 4;
const TMR_P: u16 = 1 << 3;
const TMR_EXT: u16 = 1 << 2;
const TMR_ALT: u16 = 1 << 1;
const TMR_CONT: u16 = 1 << 0;

const DMA_DST_MEM: u16 = 1 << 15;
const DMA_SRC_MEM: u16 = 1 << 12;
const DMA_TC: u16 = 1 << 9;
const DMA_INT: u16 = 1 << 8;
const DMA_P: u16 = 1 << 5;
const DMA_TDRQ: u16 = 1 << 4;
const DMA_CHG: u16 = 1 << 2;
const DMA_ST: u16 = 1 << 1;
const DMA_WORD: u16 = 1 << 0;

/// Clocks for one DMA transfer (fetch + deposit bus cycles).
const DMA_XFER_CLOCKS: u32 = 8;

/// Chip-select wait states (each register's R1:R0 field), decoded
/// from the chip-select registers whenever one is written.
#[derive(Clone, Debug, Default)]
struct CsMap {
    /// UCS: start of the upper block (it ends at FFFFFh).
    ucs: (u32, u32),
    /// LCS: last address of the lower block (it starts at 0).
    lcs: Option<(u32, u32)>,
    /// MCS0-3: start, end (exclusive).
    mcs: Option<(u32, u32, u32)>,
    /// PCS0-6: base, in memory space, PCS0-3 waits, PCS4-6 waits, PCS
    /// lines decoded (7, or 5 when PCS5/6 are latched A1/A2 instead).
    pcs: Option<(u32, bool, u32, u32, u32)>,
}

#[derive(Clone, Debug)]
pub struct Pcb {
    pub relreg: u16,
    pub umcs: u16,
    pub lmcs: u16,
    pub pacs: u16,
    pub mmcs: u16,
    pub mpcs: u16,

    // Timers
    prescale: u32,
    pub tmr_cnt: [u16; 3],
    pub tmr_maxa: [u16; 3],
    pub tmr_maxb: [u16; 2],
    pub tmr_con: [u16; 3],
    pub tmrout: [bool; 2],

    // Interrupt controller (master mode)
    pub intr_vec: u8,
    pub primsk: u8,
    /// Bit 0: timers, 2: DMA0, 3: DMA1, 4..7: INT0..3.
    pub in_service: u8,
    /// Bits 2..7 (bit 0 is derived from `intr_status[2:0]`).
    pub request: u8,
    /// Bits 2..0: timer 2/1/0 pending, bit 15: DHLT.
    pub intr_status: u16,
    pub tcu_con: u8,
    pub dma_icon: [u8; 2],
    pub ext_con: [u8; 4],
    ext_level: [bool; 4],
    /// TMRIN0/1 pins.
    tmrin: [bool; 2],

    // DMA
    pub dma_src: [u32; 2],
    pub dma_dst: [u32; 2],
    pub dma_tc: [u16; 2],
    pub dma_con: [u16; 2],
    dma_tmr_pend: [bool; 2],
    dma_last_ch: usize,
    /// Chip-select registers written since reset (bit n = 0x50 + n).
    cs_written: u8,
    cs_map: CsMap,
    ext_drq: [bool; 2],
}

impl Default for Pcb {
    fn default() -> Self {
        Self::new()
    }
}

impl Pcb {
    pub fn new() -> Self {
        Pcb {
            relreg: 0x20FF,
            umcs: 0xFFFB,
            lmcs: 0,
            pacs: 0,
            mmcs: 0,
            mpcs: 0,
            prescale: 0,
            tmr_cnt: [0; 3],
            tmr_maxa: [0; 3],
            tmr_maxb: [0; 2],
            tmr_con: [0; 3],
            tmrout: [false; 2],
            intr_vec: 0,
            primsk: 7,
            in_service: 0,
            request: 0,
            intr_status: 0,
            tcu_con: 0xF,
            dma_icon: [0xF; 2],
            ext_con: [0x0F; 4],
            ext_level: [false; 4],
            tmrin: [false; 2],
            dma_src: [0; 2],
            dma_dst: [0; 2],
            dma_tc: [0; 2],
            dma_con: [0; 2],
            dma_tmr_pend: [false; 2],
            dma_last_ch: 0,
            cs_written: 0,
            cs_map: CsMap {
                // UMCS resets to FFFBh: FFC00h-FFFFFh, 3 wait states.
                ucs: (0xFFC00, 3),
                ..CsMap::default()
            },
            ext_drq: [false; 2],
        }
    }

    /// Rebuild the chip-select map. As on the 80186, LCS works once LMCS
    /// is written, MCS once MMCS and MPCS are, and PCS once PACS and MPCS
    /// are.
    fn decode_cs(&mut self) {
        let w = self.cs_written;
        let waits = |r: u16| (r & 3) as u32;
        let mut m = CsMap {
            ucs: (((self.umcs & 0xFFC0) as u32) << 4, waits(self.umcs)),
            ..CsMap::default()
        };
        if w & 2 != 0 {
            m.lcs = Some((
                (((self.lmcs & 0x3FC0) as u32) << 4) | 0x3FF,
                waits(self.lmcs),
            ));
        }
        if w & 0x18 == 0x18 {
            let start = ((self.mmcs & 0xFE00) as u32) << 4;
            let size = ((self.mpcs >> 8) & 0x7F) as u32 * 8 * 1024;
            m.mcs = Some((start, start + size, waits(self.mmcs)));
        }
        if w & 0x14 == 0x14 {
            let base = ((self.pacs & 0xFFC0) as u32) << 4;
            let mem = self.mpcs & 0x40 != 0;
            let lines = if self.mpcs & 0x80 != 0 { 7 } else { 5 };
            m.pcs = Some((base, mem, waits(self.pacs), waits(self.mpcs), lines));
        }
        self.cs_map = m;
    }

    fn pcs_waits(&self, addr: u32, mem: bool) -> Option<u32> {
        let (base, pmem, w03, w46, lines) = self.cs_map.pcs?;
        if pmem != mem || addr < base || addr >= base + 128 * lines {
            return None;
        }
        Some(if addr - base < 4 * 128 { w03 } else { w46 })
    }

    /// Wait states the chip-select unit inserts in a memory bus cycle.
    pub fn mem_waits(&self, addr: u32) -> u32 {
        let m = &self.cs_map;
        if addr >= m.ucs.0 {
            return m.ucs.1;
        }
        if let Some((end, w)) = m.lcs {
            if addr <= end {
                return w;
            }
        }
        if let Some((start, end, w)) = m.mcs {
            if (start..end).contains(&addr) {
                return w;
            }
        }
        self.pcs_waits(addr, true).unwrap_or(0)
    }

    /// Wait states the chip-select unit inserts in an I/O bus cycle.
    pub fn io_waits(&self, port: u16) -> u32 {
        self.pcs_waits(port as u32, false).unwrap_or(0)
    }

    /// Reset all registers; the external pin levels are kept.
    pub fn reset(&mut self) {
        let lines = self.ext_level;
        let drq = self.ext_drq;
        *self = Pcb::new();
        self.ext_level = lines;
        self.ext_drq = drq;
    }

    // ------------------------------------------------------------------
    // Relocation / decode
    // ------------------------------------------------------------------

    /// ESC opcodes trap to INT 7 when RELREG.ET is set.
    pub fn esc_trap(&self) -> bool {
        self.relreg & (1 << 14) != 0
    }

    /// Does an I/O access to `port` hit the PCB? Returns the register
    /// word index (0..0x7F).
    pub fn decode_io(&self, port: u16) -> Option<u8> {
        if self.relreg & (1 << 12) == 0 && (port >> 8) as u8 == (self.relreg & 0xFF) as u8 {
            Some(((port & 0xFF) >> 1) as u8)
        } else {
            None
        }
    }

    /// Does a memory access to `addr` hit the PCB?
    pub fn decode_mem(&self, addr: u32) -> Option<u8> {
        if self.relreg & (1 << 12) != 0 && (addr >> 8) & 0xFFF == (self.relreg & 0xFFF) as u32 {
            Some(((addr & 0xFF) >> 1) as u8)
        } else {
            None
        }
    }

    // ------------------------------------------------------------------
    // External pins
    // ------------------------------------------------------------------

    /// INT0/INT1 in cascade mode (C = 1): an 8259A supplies the vector.
    fn cascaded(&self, e: usize) -> bool {
        e < 2 && self.ext_con[e] & 0x20 != 0
    }

    /// The request follows the pin: level-triggered, or cascaded.
    fn follows_pin(&self, e: usize) -> bool {
        self.ext_con[e] & 0x10 != 0 || self.cascaded(e)
    }

    /// Drive a TMRIN pin: it gates the timer, or clocks it (EXT = 1).
    pub fn set_tmrin(&mut self, t: usize, level: bool) {
        let rise = level && !self.tmrin[t];
        self.tmrin[t] = level;
        if rise && self.tmr_con[t] & (TMR_EN | TMR_EXT) == TMR_EN | TMR_EXT {
            self.count01(t);
        }
    }

    /// Drive external interrupt pin INTn (n = 0..3).
    pub fn set_int(&mut self, n: usize, level: bool) {
        let prev = self.ext_level[n];
        self.ext_level[n] = level;
        let bit = 1u8 << (4 + n);
        if self.follows_pin(n) {
            // Level-triggered: request follows the pin.
            if level {
                self.request |= bit;
            } else {
                self.request &= !bit;
            }
        } else if level && !prev {
            self.request |= bit;
        }
    }

    /// Level-triggered inputs follow their pins on every clock (RTL:
    /// `intr_request[4+e] <= ext_int[e]` when LTM is set).
    fn sync_levels(&mut self) {
        for e in 0..4 {
            if self.follows_pin(e) {
                let bit = 1u8 << (4 + e);
                if self.ext_level[e] {
                    self.request |= bit;
                } else {
                    self.request &= !bit;
                }
            }
        }
    }

    /// Drive external DMA request pin DRQn (n = 0..1).
    pub fn set_drq(&mut self, n: usize, level: bool) {
        self.ext_drq[n] = level;
    }

    // ------------------------------------------------------------------
    // Interrupt controller
    // ------------------------------------------------------------------

    /// Highest-priority pending interrupt: (vector type, ack mask).
    fn resolve(&self) -> Option<(u8, u8)> {
        for pri in 0..8u8 {
            if pri > self.primsk {
                break;
            }
            if self.tcu_con & 8 == 0 && self.tcu_con & 7 == pri {
                if self.in_service & 1 != 0 {
                    return None;
                } else if self.intr_status & 7 != 0 {
                    let vec = if self.intr_status & 1 != 0 {
                        0x08
                    } else if self.intr_status & 2 != 0 {
                        0x12
                    } else {
                        0x13
                    };
                    return Some((vec, 0x01));
                }
            }
            for d in 0..2 {
                if self.dma_icon[d] & 8 == 0 && self.dma_icon[d] & 7 == pri {
                    if self.in_service & (4 << d) != 0 {
                        return None;
                    } else if self.request & (4 << d) != 0 {
                        return Some((0x0A + d as u8, 4 << d));
                    }
                }
            }
            for e in 0..4 {
                let con = self.ext_con[e];
                if con & 8 == 0 && con & 7 == pri {
                    let isr = self.in_service & (0x10 << e) != 0;
                    let sfnm = con & 0x40 != 0;
                    if isr && !sfnm {
                        return None;
                    } else if self.request & (0x10 << e) != 0 {
                        return Some((0x0C + e as u8, 0x10 << e));
                    } else if isr && sfnm {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// Vector type the CPU would take right now, if any.
    pub fn pending(&self) -> Option<u8> {
        self.resolve().map(|(v, _)| v)
    }

    /// Interrupt acknowledge: returns the vector type and marks it in service.
    pub fn ack(&mut self) -> Option<u8> {
        self.acknowledge().map(|(v, _)| v)
    }

    /// As [`Pcb::ack`]; also names the pin whose 8259A must supply the
    /// vector instead (cascade mode).
    pub fn acknowledge(&mut self) -> Option<(u8, Option<usize>)> {
        let (vec, mask) = self.resolve()?;
        let slave = (0..2).find(|&e| mask == 0x10 << e && self.cascaded(e));
        self.in_service |= mask;
        if mask == 0x01 {
            match vec {
                0x08 => self.intr_status &= !1,
                0x12 => self.intr_status &= !2,
                _ => self.intr_status &= !4,
            }
        } else if mask & 0x0C != 0 {
            self.request &= !mask;
        } else {
            for e in 0..4 {
                if mask & (0x10 << e) != 0 && !self.follows_pin(e) {
                    self.request &= !(0x10 << e);
                }
            }
        }
        self.sync_levels();
        Some((vec, slave))
    }

    fn poll_status(&self) -> u16 {
        match self.resolve() {
            Some((v, _)) => 0x8000 | v as u16,
            None => 0,
        }
    }

    // ------------------------------------------------------------------
    // Register file
    // ------------------------------------------------------------------

    /// Read register word `reg` (byte offset / 2).
    pub fn read(&mut self, reg: u8) -> u16 {
        match reg {
            0x10 => self.intr_vec as u16,
            0x12 => {
                // POLL: also acknowledges.
                let s = self.poll_status();
                if s & 0x8000 != 0 {
                    self.ack();
                }
                s
            }
            0x13 => self.poll_status(),
            0x14 => {
                let b = |c: u8| ((c >> 3) & 1) as u16;
                (b(self.ext_con[3]) << 7)
                    | (b(self.ext_con[2]) << 6)
                    | (b(self.ext_con[1]) << 5)
                    | (b(self.ext_con[0]) << 4)
                    | (b(self.dma_icon[1]) << 3)
                    | (b(self.dma_icon[0]) << 2)
                    | b(self.tcu_con)
            }
            0x15 => self.primsk as u16,
            0x16 => self.in_service as u16,
            0x17 => (self.request & 0xFE) as u16 | (self.intr_status & 7 != 0) as u16,
            0x18 => self.intr_status,
            0x19 => self.tcu_con as u16,
            0x1A => self.dma_icon[0] as u16,
            0x1B => self.dma_icon[1] as u16,
            0x1C => self.ext_con[0] as u16,
            0x1D => self.ext_con[1] as u16,
            0x1E => (self.ext_con[2] & 0x1F) as u16,
            0x1F => (self.ext_con[3] & 0x1F) as u16,
            0x28 => self.tmr_cnt[0],
            0x29 => self.tmr_maxa[0],
            0x2A => self.tmr_maxb[0],
            0x2B => self.tmr_con[0],
            0x2C => self.tmr_cnt[1],
            0x2D => self.tmr_maxa[1],
            0x2E => self.tmr_maxb[1],
            0x2F => self.tmr_con[1],
            0x30 => self.tmr_cnt[2],
            0x31 => self.tmr_maxa[2],
            0x33 => self.tmr_con[2],
            0x50 => self.umcs,
            0x51 => self.lmcs,
            0x52 => self.pacs,
            0x53 => self.mmcs,
            0x54 => self.mpcs,
            0x60 => self.dma_src[0] as u16,
            0x61 => (self.dma_src[0] >> 16) as u16,
            0x62 => self.dma_dst[0] as u16,
            0x63 => (self.dma_dst[0] >> 16) as u16,
            0x64 => self.dma_tc[0],
            0x65 => self.dma_con[0],
            0x68 => self.dma_src[1] as u16,
            0x69 => (self.dma_src[1] >> 16) as u16,
            0x6A => self.dma_dst[1] as u16,
            0x6B => (self.dma_dst[1] >> 16) as u16,
            0x6C => self.dma_tc[1],
            0x6D => self.dma_con[1],
            0x7F => self.relreg,
            _ => 0,
        }
    }

    /// Write register word `reg`. Byte writes are zero-extended into the
    /// written lane, matching the RTL (`wr_val`).
    pub fn write(&mut self, reg: u8, sel: ByteSel, data: u16) {
        let v = match sel {
            WORD => data,
            LO => data & 0x00FF,
            _ => data & 0xFF00,
        };
        let _ = HI;
        match reg {
            0x10 => self.intr_vec = (v as u8) & 0xF8,
            0x11 => self.eoi(v),
            0x14 => {
                let set = |c: &mut u8, b: u16| *c = (*c & !8) | (((v >> b) & 1) as u8) << 3;
                set(&mut self.tcu_con, 0);
                set(&mut self.dma_icon[0], 2);
                set(&mut self.dma_icon[1], 3);
                set(&mut self.ext_con[0], 4);
                set(&mut self.ext_con[1], 5);
                set(&mut self.ext_con[2], 6);
                set(&mut self.ext_con[3], 7);
            }
            0x15 => self.primsk = (v & 7) as u8,
            0x16 => self.in_service = v as u8,
            0x17 => self.request = (self.request & !0x0C) | (v as u8 & 0x0C),
            0x18 => self.intr_status = (self.intr_status & !0x8007) | (v & 0x8007),
            0x19 => self.tcu_con = (v & 0xF) as u8,
            0x1A => self.dma_icon[0] = (v & 0xF) as u8,
            0x1B => self.dma_icon[1] = (v & 0xF) as u8,
            0x1C => self.ext_con[0] = (v & 0x7F) as u8,
            0x1D => self.ext_con[1] = (v & 0x7F) as u8,
            0x1E => self.ext_con[2] = (v & 0x1F) as u8,
            0x1F => self.ext_con[3] = (v & 0x1F) as u8,
            0x28 => self.tmr_cnt[0] = v,
            0x29 => self.tmr_maxa[0] = v,
            0x2A => self.tmr_maxb[0] = v,
            0x2B => self.tmr_con[0] = Self::tmr_con_write(self.tmr_con[0], v, 0x1FC0, false),
            0x2C => self.tmr_cnt[1] = v,
            0x2D => self.tmr_maxa[1] = v,
            0x2E => self.tmr_maxb[1] = v,
            0x2F => self.tmr_con[1] = Self::tmr_con_write(self.tmr_con[1], v, 0x1FC0, false),
            0x30 => self.tmr_cnt[2] = v,
            0x31 => self.tmr_maxa[2] = v,
            0x33 => self.tmr_con[2] = Self::tmr_con_write(self.tmr_con[2], v, 0x1FDE, true),
            0x50..=0x54 => {
                match reg {
                    0x50 => self.umcs = v | 0xC038,
                    0x51 => self.lmcs = (v & 0x3FFF) | 0x0038,
                    0x52 => self.pacs = v | 0x0038,
                    0x53 => self.mmcs = v | 0x01F8,
                    _ => self.mpcs = v | 0x8038,
                }
                self.cs_written |= 1 << (reg - 0x50);
                self.decode_cs();
            }
            0x60 | 0x68 => {
                let c = ((reg >> 3) & 1) as usize;
                self.dma_src[c] = (self.dma_src[c] & 0xF0000) | v as u32;
            }
            0x61 | 0x69 => {
                let c = ((reg >> 3) & 1) as usize;
                self.dma_src[c] = (self.dma_src[c] & 0xFFFF) | (((v & 0xF) as u32) << 16);
            }
            0x62 | 0x6A => {
                let c = ((reg >> 3) & 1) as usize;
                self.dma_dst[c] = (self.dma_dst[c] & 0xF0000) | v as u32;
            }
            0x63 | 0x6B => {
                let c = ((reg >> 3) & 1) as usize;
                self.dma_dst[c] = (self.dma_dst[c] & 0xFFFF) | (((v & 0xF) as u32) << 16);
            }
            0x64 | 0x6C => self.dma_tc[((reg >> 3) & 1) as usize] = v,
            0x65 | 0x6D => {
                let c = ((reg >> 3) & 1) as usize;
                let mut dc = v;
                if v & DMA_CHG == 0 {
                    dc = (dc & !DMA_ST) | (self.dma_con[c] & DMA_ST);
                }
                dc &= !DMA_CHG;
                self.dma_con[c] = dc;
            }
            0x7F => self.relreg = v,
            _ => {}
        }
        self.sync_levels();
    }

    fn tmr_con_write(old: u16, v: u16, keep: u16, is_t2: bool) -> u16 {
        let mut nc = (v & !keep) | (old & keep);
        if v & TMR_INH == 0 {
            nc = (nc & !TMR_EN) | (old & TMR_EN);
        }
        nc &= !TMR_INH;
        if is_t2 || nc & TMR_ALT == 0 {
            nc &= !TMR_RIU;
        }
        nc
    }

    fn eoi(&mut self, v: u16) {
        if v & 0x8000 == 0 {
            // Specific EOI
            match v & 0x1F {
                0x08 | 0x12 | 0x13 => self.in_service &= !0x01,
                0x0A => self.in_service &= !0x04,
                0x0B => self.in_service &= !0x08,
                0x0C => self.in_service &= !0x10,
                0x0D => self.in_service &= !0x20,
                0x0E => self.in_service &= !0x40,
                0x0F => self.in_service &= !0x80,
                _ => {}
            }
        } else {
            // Non-specific EOI: clear highest-priority in-service source.
            for pri in 0..8u8 {
                if self.tcu_con & 7 == pri && self.in_service & 1 != 0 {
                    self.in_service &= !1;
                    return;
                }
                for d in 0..2 {
                    if self.dma_icon[d] & 7 == pri && self.in_service & (4 << d) != 0 {
                        self.in_service &= !(4 << d);
                        return;
                    }
                }
                for e in 0..4 {
                    if self.ext_con[e] & 7 == pri && self.in_service & (0x10 << e) != 0 {
                        self.in_service &= !(0x10 << e);
                        return;
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Timers (CLKOUT / 4)
    // ------------------------------------------------------------------

    /// Advance the timers by `clocks` CPU clocks.
    pub fn tick(&mut self, clocks: u32) {
        self.prescale += clocks;
        while self.prescale >= 4 {
            self.prescale -= 4;
            self.timer_tick();
        }
    }

    fn timer_tick(&mut self) {
        // Timer 2 (internal clock only)
        let mut t2_ovf = false;
        if self.tmr_con[2] & TMR_EN != 0 {
            let next = self.tmr_cnt[2].wrapping_add(1);
            if next == self.tmr_maxa[2] {
                t2_ovf = true;
                self.tmr_cnt[2] = 0;
                self.tmr_con[2] |= TMR_MC;
                if self.tmr_con[2] & TMR_CONT == 0 {
                    self.tmr_con[2] &= !TMR_EN;
                }
                for c in 0..2 {
                    if self.dma_con[c] & DMA_TDRQ != 0 && self.dma_con[c] & DMA_ST != 0 {
                        self.dma_tmr_pend[c] = true;
                    }
                }
                if self.tmr_con[2] & TMR_INT != 0 {
                    self.intr_status |= 4;
                }
            } else {
                self.tmr_cnt[2] = next;
            }
        }
        for t in 0..2 {
            let con = self.tmr_con[t];
            // TMRIN high = count, low = hold, unless it is a retrigger input.
            let gate = con & TMR_RTG != 0 || self.tmrin[t];
            if con & TMR_EN != 0 && con & TMR_EXT == 0 && gate && (con & TMR_P == 0 || t2_ovf) {
                self.count01(t);
            }
        }
    }

    /// One count of timer 0 or 1.
    fn count01(&mut self, t: usize) {
        let con = self.tmr_con[t];
        let alt = con & TMR_ALT != 0;
        let on_b = con & TMR_RIU != 0;
        let target = if alt && on_b {
            self.tmr_maxb[t]
        } else {
            self.tmr_maxa[t]
        };
        let next = self.tmr_cnt[t].wrapping_add(1);
        if next != target {
            self.tmr_cnt[t] = next;
            return;
        }
        self.tmr_cnt[t] = 0;
        let mut c = con | TMR_MC;
        self.tmrout[t] = !alt || on_b;
        if alt && !on_b {
            c |= TMR_RIU;
        } else {
            c &= !TMR_RIU;
            if con & TMR_CONT == 0 {
                c &= !TMR_EN;
            }
        }
        self.tmr_con[t] = c;
        if con & TMR_INT != 0 {
            self.intr_status |= 1 << t;
        }
    }

    // ------------------------------------------------------------------
    // DMA
    // ------------------------------------------------------------------

    fn dma_ready(&self, c: usize) -> bool {
        let con = self.dma_con[c];
        if con & DMA_ST == 0 || self.intr_status & 0x8000 != 0 {
            return false;
        }
        let syn = (con >> 6) & 3;
        let unsync = syn == 0 && con & DMA_TDRQ == 0;
        let ext = syn != 0 && self.ext_drq[c];
        unsync || ext || self.dma_tmr_pend[c]
    }

    /// A DMA channel is requesting the bus (as of the last DRQ update).
    pub fn dma_requesting(&self) -> bool {
        self.dma_ready(0) || self.dma_ready(1)
    }

    /// Perform one DMA transfer if a channel is requesting the bus.
    /// Returns the clocks the transfer occupied the bus.
    pub fn dma_step<B: Bus>(&mut self, bus: &mut B) -> Option<u32> {
        let r0 = self.dma_ready(0);
        let r1 = self.dma_ready(1);
        if !r0 && !r1 {
            return None;
        }
        let ch = if !r1 {
            0
        } else if !r0 {
            1
        } else {
            let p0 = self.dma_con[0] & DMA_P != 0;
            let p1 = self.dma_con[1] & DMA_P != 0;
            if p0 && !p1 {
                0
            } else if p1 && !p0 {
                1
            } else {
                1 - self.dma_last_ch
            }
        };
        self.dma_last_ch = ch;
        self.dma_tmr_pend[ch] = false;

        let con = self.dma_con[ch];
        let word = con & DMA_WORD != 0;
        let src = self.dma_src[ch];
        let dst = self.dma_dst[ch];
        let src_io = con & DMA_SRC_MEM == 0;
        let dst_io = con & DMA_DST_MEM == 0;
        let mut clocks = DMA_XFER_CLOCKS;
        // Chip-select wait states, per bus cycle (two for an odd word).
        let cycles = |a: u32| if word && a & 1 != 0 { 2 } else { 1 };
        let waits = |io: bool, a: u32| {
            if io {
                self.io_waits(a as u16)
            } else {
                self.mem_waits(a)
            }
        };
        clocks += cycles(src) * waits(src_io, src) + cycles(dst) * waits(dst_io, dst);
        // Board wait states (READY) on memory cycles.
        if !src_io {
            clocks += cycles(src) * bus.mem_wait(src & 0xFFFFE);
        }
        if !dst_io {
            clocks += cycles(dst) * bus.mem_wait(dst & 0xFFFFE);
        }

        let data = if word {
            if src & 1 == 0 {
                rd(bus, src_io, src, WORD)
            } else {
                clocks += 4;
                let lo = rd(bus, src_io, src & !1, HI) >> 8;
                let hi = rd(bus, src_io, (src + 1) & 0xFFFFF, LO) & 0xFF;
                lo | (hi << 8)
            }
        } else if src & 1 == 0 {
            rd(bus, src_io, src, LO) & 0xFF
        } else {
            rd(bus, src_io, src & !1, HI) >> 8
        };
        if word {
            if dst & 1 == 0 {
                wr(bus, dst_io, dst, WORD, data);
            } else {
                clocks += 4;
                wr(
                    bus,
                    dst_io,
                    dst & !1,
                    HI,
                    (data & 0xFF) << 8 | (data & 0xFF),
                );
                let h = data >> 8;
                wr(bus, dst_io, (dst + 1) & 0xFFFFF, LO, (h << 8) | h);
            }
        } else {
            let b = data & 0xFF;
            wr(
                bus,
                dst_io,
                dst & !1,
                if dst & 1 != 0 { HI } else { LO },
                (b << 8) | b,
            );
        }

        let step = if word { 2u32 } else { 1 };
        match (con >> 13) & 3 {
            1 => self.dma_dst[ch] = (dst + step) & 0xFFFFF,
            2 => self.dma_dst[ch] = dst.wrapping_sub(step) & 0xFFFFF,
            _ => {}
        }
        match (con >> 10) & 3 {
            1 => self.dma_src[ch] = (src + step) & 0xFFFFF,
            2 => self.dma_src[ch] = src.wrapping_sub(step) & 0xFFFFF,
            _ => {}
        }
        let tc = self.dma_tc[ch].wrapping_sub(1);
        self.dma_tc[ch] = tc;
        if tc == 0 {
            if con & DMA_TC != 0 || (con >> 6) & 3 == 0 {
                self.dma_con[ch] &= !DMA_ST;
            }
            if con & DMA_INT != 0 {
                self.request |= 4 << ch;
            }
        }
        Some(clocks)
    }
}

fn rd<B: Bus>(bus: &mut B, io: bool, addr: u32, sel: ByteSel) -> u16 {
    if io {
        bus.io_read((addr & 0xFFFE) as u16, sel)
    } else {
        bus.mem_read(addr & 0xFFFFE, sel)
    }
}

fn wr<B: Bus>(bus: &mut B, io: bool, addr: u32, sel: ByteSel, data: u16) {
    if io {
        bus.io_write((addr & 0xFFFE) as u16, sel, data)
    } else {
        bus.mem_write(addr & 0xFFFFE, sel, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_select_wait_states() {
        let mut p = Pcb::new();
        // At reset only UCS works: FFC00h-FFFFFh with 3 wait states.
        assert_eq!(p.mem_waits(0xFFFF0), 3);
        assert_eq!(p.mem_waits(0xFF000), 0);
        assert_eq!(p.io_waits(0x8000), 0);
        // The Mindset BIOS's values.
        for (r, v) in [
            (0x50, 0xE03C),
            (0x51, 0x3FFC),
            (0x52, 0x083B),
            (0x53, 0xA1F8),
        ] {
            p.write(r, WORD, v);
        }
        assert_eq!(p.mem_waits(0xE0000), 0);
        assert_eq!(p.mem_waits(0x3FFFE), 0);
        // PCS needs MPCS as well.
        assert_eq!(p.io_waits(0x8000), 0);
        p.write(0x54, WORD, 0x90B9);
        // PCS0-3 (8000h-81FFh): 3 wait states; PCS4-6 (8200h-837Fh): 1.
        assert_eq!(p.io_waits(0x8000), 3);
        assert_eq!(p.io_waits(0x81FE), 3);
        assert_eq!(p.io_waits(0x8200), 1);
        assert_eq!(p.io_waits(0x8300), 1);
        assert_eq!(p.io_waits(0x837E), 1);
        assert_eq!(p.io_waits(0x8380), 0);
        assert_eq!(p.io_waits(0x7FFE), 0);
        // MCS0-3: A0000h-BFFFFh, 0 wait states; carts have no chip select.
        assert_eq!(p.mem_waits(0xB8000), 0);
        assert_eq!(p.mem_waits(0x80000), 0);
        // R1:R0 = 2 on MMCS gives frame-buffer accesses 2 wait states.
        p.write(0x53, WORD, 0xA1FA);
        assert_eq!(p.mem_waits(0xB8000), 2);
        assert_eq!(p.mem_waits(0xC0000), 0);
        // With EX = 0, PCS5/6 become address outputs.
        p.write(0x54, WORD, 0x9039);
        assert_eq!(p.io_waits(0x8200), 1);
        assert_eq!(p.io_waits(0x8280), 0);
    }

    #[test]
    fn reset_state() {
        let p = Pcb::new();
        assert_eq!(p.relreg, 0x20FF);
        assert_eq!(p.decode_io(0xFF22), Some(0x11));
        assert_eq!(p.decode_io(0x8320), None);
    }

    #[test]
    fn timer0_continuous_interrupt() {
        let mut p = Pcb::new();
        p.write(0x29, WORD, 10);
        p.write(0x2B, WORD, TMR_EN | TMR_INH | TMR_INT | TMR_CONT);
        p.tick(400);
        assert_eq!(p.tmr_cnt[0], 0, "TMRIN low holds the count");
        p.set_tmrin(0, true);
        p.write(0x29, WORD, 10); // max count A
        p.write(0x2B, WORD, TMR_EN | TMR_INH | TMR_INT | TMR_CONT);
        p.write(0x19, WORD, 0); // unmask timers, priority 0
        p.tick(4 * 9);
        assert_eq!(p.pending(), None);
        p.tick(4);
        assert_eq!(p.pending(), Some(0x08));
        assert_eq!(p.ack(), Some(0x08));
        assert_eq!(p.pending(), None, "in-service blocks");
        p.write(0x11, WORD, 0x0008); // specific EOI
        assert_eq!(p.in_service, 0);
    }

    #[test]
    fn level_mode_resamples_pin_on_config_change() {
        let mut p = Pcb::new();
        p.set_int(0, true); // edge latched while still in edge mode
        p.set_int(0, false);
        p.write(0x1C, WORD, 0x0013); // switch INT0 to level mode
        assert_eq!(p.pending(), None, "level request follows the low pin");
        p.set_int(0, true);
        assert_eq!(p.pending(), Some(0x0C));
    }

    #[test]
    fn cascade_mode_asks_the_slave() {
        let mut p = Pcb::new();
        p.write(0x1C, WORD, 0x0020); // INT0: cascade, unmasked, edge bit clear
        p.set_int(0, true);
        assert_eq!(p.acknowledge(), Some((0x0C, Some(0))));
        p.set_int(0, false);
        p.write(0x11, WORD, 0x000C);
        assert_eq!(p.pending(), None, "the request follows the 8259A");
    }

    #[test]
    fn edge_triggered_int() {
        let mut p = Pcb::new();
        p.write(0x1D, WORD, 0x0002); // INT1 unmasked, edge, pri 2
        p.set_int(1, true);
        assert_eq!(p.pending(), Some(0x0D));
        p.ack();
        p.write(0x11, WORD, 0x000D);
        assert_eq!(p.pending(), None, "edge request consumed");
    }
}
