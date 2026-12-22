//! The board: address decoding, wiring and time, ported from
//! `rtl/tandy2k_top.sv`.

use crate::clkmouse::ClkMouse;
use crate::fdc::Fdc;
use crate::hdc::Hdc;
use crate::kbd::{Key, Keyboard};
use crate::pic::Pic;
use crate::pit::Pit;
use crate::ppi::Ppi;
use crate::printer::Printer;
use crate::time::{CPU, HZ, PIT};
use crate::uart::Uart;
use crate::video::{Monitor, Video};
use i186::bus::{HI, LO, WORD};
use i186::{Bus, ByteSel, I186};

/// A bus cycle that nothing answers is ended after 100 us.
const TIMEOUT_CLOCKS: u32 = 800;
/// DRAM refresh: one 3-clock cycle every 15 us.
const REFRESH_PERIOD: u64 = 120 * CPU;
const REFRESH_CLOCKS: u32 = 3;
/// The CRT9007 takes 3 CPU clocks for each word it fetches.
const FETCH_CLOCKS: u32 = 3;
/// Only this much RAM is on the main board, sharing its bus with refresh.
const MAIN_RAM: u32 = 0x40000;

const SPEAKER: i32 = 6144;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    /// 128 to 896, in steps of 128.
    pub ram_kb: usize,
    pub hires: bool,
    pub hdc: bool,
    pub monitor: Monitor,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            ram_kb: 768,
            hires: true,
            hdc: true,
            monitor: Monitor::Color,
        }
    }
}

#[derive(Debug)]
pub struct RomError(pub usize);

impl std::fmt::Display for RomError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the boot ROM must be 8192 bytes, not {}", self.0)
    }
}

pub struct Board {
    /// 56 MHz units since power on.
    pub now: u64,
    pub ram: Vec<u8>,
    rom: Vec<u8>,
    enable: u8,
    dma_mux: u8,
    pub pic: [Pic; 2],
    pub pit: Pit,
    pub ppi: Ppi,
    pub uart: Uart,
    pub fdc: Fdc,
    pub hdc: Hdc,
    pub video: Video,
    pub kbd: Keyboard,
    pub clkmouse: ClkMouse,
    pub printer: Printer,
    /// A plug on the serial port: pins 2-3, 4-5 and 6-8-20-22.
    pub serial_loopback: bool,
    /// Serial port inputs: DCD and RI*.
    dcd: bool,
    ri: bool,
    /// Where to write I/O cycles, if anywhere.
    pub log_io: Option<Box<dyn std::io::Write + Send>>,
    next_tick: u64,
    odd_tick: bool,
    baud: bool,
    next_refresh: u64,
    refresh_due: bool,
    stall: u32,
    /// Clocks the CRT9007 took from the bus.
    stolen: u32,
    // Speaker, AC coupled, averaged down to the output rate.
    dc: i32,
    sum: i64,
    n: i64,
    rate: u32,
    phase: u32,
    pub audio: Vec<i16>,
}

impl Board {
    fn ir0(&self) -> u8 {
        (self.uart.int() as u8) << 2 | (self.fdc.int as u8) << 4 | (self.hdc.int as u8) << 6
    }

    fn update_irqs(&mut self) {
        self.pic[0].set_ir(self.ir0());
        let requests = |ch: u8| {
            let sel = if ch == 0 {
                !self.dma_mux >> 4
            } else {
                self.dma_mux >> 4
            };
            (self.dma_mux & sel & 0xF).count_ones()
        };
        let dme = requests(0) > 2 || requests(1) > 2;
        self.pic[1].set_ir(
            self.kbd.irq as u8
                | (self.video.irq as u8) << 1
                | (self.clkmouse.irq as u8) << 2
                | (self.ppi.pc_out() & 8)
                | (dme as u8) << 6,
        );
    }

    /// Nothing answered: the one-shot ends the cycle and pulses IR1. The
    /// pulse is over before INTA, so the 8259A reports it as IR7.
    fn timeout(&mut self) {
        self.stall += TIMEOUT_CLOCKS;
        let ir = self.ir0();
        self.pic[0].set_ir(ir | 2);
        self.pic[0].set_ir(ir);
    }

    fn printer_data(&self) -> u8 {
        if self.ppi.pc_out() & 1 != 0 {
            self.ppi.pa
        } else {
            0xFF
        }
    }

    fn serial_lines(&mut self) {
        if self.serial_loopback {
            self.uart.rxd = self.uart.txd;
            self.uart.cts_n = self.uart.rts_n();
            let dtr = self.uart.dtr_n();
            self.uart.dsr_n = dtr;
            self.dcd = dtr;
            self.ri = dtr;
        }
    }

    fn after_ppi(&mut self) {
        let pc7 = self.ppi.pc_out() & 0x80 != 0;
        self.printer.set_pc7(pc7, self.now);
    }

    fn write_enable(&mut self, v: u8) {
        self.enable = v;
        self.kbd.enable(v & 1 != 0);
        self.pit.set_gate(0, v & 4 != 0);
        self.pit.set_gate(1, v & 0x10 != 0);
        self.pit.set_gate(2, v & 0x10 != 0);
        self.fdc.set_reset(v & 0x20 == 0, self.now);
    }

    fn sync_video(&mut self) {
        self.stolen += FETCH_CLOCKS * self.video.sync(self.now, &self.ram);
    }

    /// 2 MHz: the 8253, and with it the baud clock and the speaker.
    fn tick(&mut self) {
        self.pit.clock(1);
        self.pit.clock(2);
        let baud = self.pit.out(1);
        if baud != self.baud {
            self.baud = baud;
            if self.enable & 2 == 0 {
                self.serial_lines();
                if baud {
                    self.uart.rx_clock();
                } else {
                    self.uart.tx_clock();
                }
            }
        }
        self.odd_tick = !self.odd_tick;
        if self.odd_tick {
            return;
        }
        self.pit.clock(0);
        let level = !(self.enable & 8 != 0 && self.pit.out(0));
        let raw = if level { SPEAKER } else { -SPEAKER };
        let out = raw - (self.dc >> 14);
        self.dc += out;
        self.sum += out as i64;
        self.n += 1;
        self.phase += self.rate;
        if self.phase >= 1_000_000 {
            self.phase -= 1_000_000;
            self.audio.push((self.sum / self.n) as i16);
            (self.sum, self.n) = (0, 0);
        }
    }

    /// Bring everything to `self.now`.
    fn advance(&mut self) {
        let now = self.now;
        while self.next_tick <= now {
            self.next_tick += PIT;
            self.tick();
        }
        self.uart.settle();
        self.serial_lines();
        if self.next_refresh <= now {
            self.next_refresh += REFRESH_PERIOD;
            self.refresh_due = true;
        }
        self.stolen += FETCH_CLOCKS * self.video.run(now, &self.ram);
        self.fdc.run(now);
        self.hdc.run(now);
        self.kbd.run(now);
        self.clkmouse.run(now);
        if self.printer.busy() {
            let d = self.printer_data();
            self.printer.run(now, d);
        }
        self.ppi.set_ack(self.printer.ack_n);
        self.update_irqs();
    }

    fn read_low(&mut self, port: u16) -> u8 {
        let now = self.now;
        let a1 = port & 2 != 0;
        let reg = (port >> 1 & 7) as u8;
        match port {
            0x00 | 0x08 => 0x80 | (self.dcd as u8) << 1 | self.ri as u8,
            0x04 | 0x0C => {
                self.fdc.terminal_count(now);
                0
            }
            0x10..=0x1F => self.uart.read(a1),
            0x30..=0x3F if a1 => self.fdc.read_fifo(now),
            0x30..=0x3F => self.fdc.status(now),
            0x40..=0x4F => self.pit.read(reg & 3),
            0x50..=0x5F => {
                let source = self.ppi.pc_out() >> 1 & 3;
                let pb = match source {
                    // Busy, paper out, select, fault*, ack*.
                    0 => (self.printer.busy() as u8) << 7 | 0x30 | (self.printer.ack_n as u8) << 3,
                    1 => self.kbd.code,
                    2 => 0x03, // Board revision
                    _ => 0,
                };
                let v = self.ppi.read(reg & 3, pb);
                if reg & 3 == 1 && source == 1 {
                    self.kbd.clear_irq();
                }
                self.after_ppi();
                v
            }
            0x60..=0x6F => self.pic[0].read(a1),
            0x70..=0x7F => self.pic[1].read(a1),
            0x80..=0x9F => self.fdc.dma_read(now),
            0x100..=0x17F => {
                self.sync_video();
                self.video.read_reg((port >> 1 & 0x3F) as u8)
            }
            0x180 | 0x190 => self.video.status(),
            0x26C if self.hdc.fitted => {
                self.hdc.master_reset();
                0xFF
            }
            0x270..=0x27F if self.hdc.fitted => self.hdc.read(reg, now),
            _ => 0xFF,
        }
    }

    fn write_low(&mut self, port: u16, v: u8) {
        let now = self.now;
        let a1 = port & 2 != 0;
        let reg = (port >> 1 & 7) as u8;
        match port {
            0x00 | 0x08 => self.write_enable(v),
            0x02 | 0x0A => self.dma_mux = v,
            0x04 | 0x0C => self.fdc.terminal_count(now),
            0x10..=0x1F => {
                self.uart.write(a1, v);
                self.serial_lines();
            }
            0x30..=0x3F if a1 => self.fdc.write_fifo(v, now),
            0x40..=0x4F => self.pit.write(reg & 3, v),
            0x50..=0x5F => {
                self.ppi.write(reg & 3, v);
                self.after_ppi();
            }
            0x60..=0x6F => self.pic[0].write(a1, v),
            0x70..=0x7F => self.pic[1].write(a1, v),
            0x80..=0x9F => self.fdc.dma_write(v, now),
            0x100..=0x17F => {
                self.sync_video();
                self.video.write_reg((port >> 1 & 0x3F) as u8, v);
            }
            0x180..=0x19F => {
                self.sync_video();
                self.video.write_palette(reg, v);
            }
            0x1A0 => {
                self.sync_video();
                self.video.write_plane_select(v);
            }
            0x26C if self.hdc.fitted => self.hdc.master_reset(),
            0x270..=0x27F if self.hdc.fitted => self.hdc.write(reg, v, now),
            _ => {}
        }
    }

    fn log(&mut self, dir: &str, port: u16, sel: ByteSel, v: u16) {
        let (p, v) = match sel {
            HI => (port + 1, v >> 8),
            LO => (port, v & 0xFF),
            _ => (port, v),
        };
        if let Some(w) = &mut self.log_io {
            let _ = writeln!(w, "[{}] IO {dir} 0x{p:04X} = 0x{v:02X}", self.now);
        }
    }
}

impl Bus for Board {
    fn mem_read(&mut self, addr: u32, _sel: ByteSel) -> u16 {
        let a = addr as usize;
        if let Some(b) = self.ram.get(a..a + 2) {
            return u16::from_le_bytes([b[0], b[1]]);
        }
        match addr {
            0xE0000..=0xE7FFF if self.video.board => {
                let a = a & 0x7FFF;
                self.video
                    .window()
                    .map_or(0xFFFF, |w| u16::from_le_bytes([w[a], w[a + 1]]))
            }
            0xF8000..=0xFBFFF => 0xFF00 | self.video.char_ram[a >> 1 & 0xFFF] as u16,
            0xFC000..=0xFFFFF => {
                let a = a & 0x1FFF;
                u16::from_le_bytes([self.rom[a], self.rom[a + 1]])
            }
            _ => {
                self.timeout();
                0xFFFF
            }
        }
    }

    fn mem_write(&mut self, addr: u32, sel: ByteSel, data: u16) {
        let a = addr as usize;
        let [lo, hi] = data.to_le_bytes();
        let put = |b: &mut [u8]| {
            if sel & LO != 0 {
                b[0] = lo;
            }
            if sel & HI != 0 {
                b[1] = hi;
            }
        };
        if let Some(b) = self.ram.get_mut(a..a + 2) {
            return put(b);
        }
        match addr {
            0xE0000..=0xE7FFF if self.video.board => {
                self.sync_video();
                let a = a & 0x7FFF;
                if let Some(w) = self.video.window() {
                    put(&mut w[a..a + 2]);
                }
            }
            0xF8000..=0xFBFFF => {
                if sel & LO != 0 {
                    self.sync_video();
                    self.video.char_ram[a >> 1 & 0xFFF] = lo;
                }
            }
            0xFC000..=0xFFFFF => {}
            _ => self.timeout(),
        }
    }

    fn io_read(&mut self, port: u16, sel: ByteSel) -> u16 {
        let v = match port {
            0x2FC | 0x2FE => {
                let a = port as u8 & 2 | (sel == HI) as u8;
                self.clkmouse.read(a, self.now) as u16 * 0x101
            }
            0x380.. => {
                self.timeout();
                0xFFFF
            }
            _ if sel & LO != 0 => match port {
                0x04 | 0x0C => {
                    self.read_low(port);
                    0
                }
                _ => 0xFF00 | self.read_low(port) as u16,
            },
            _ => 0xFFFF,
        };
        if self.log_io.is_some() {
            self.log("RD", port, sel, v);
        }
        self.update_irqs();
        v
    }

    fn io_write(&mut self, port: u16, sel: ByteSel, data: u16) {
        if self.log_io.is_some() {
            self.log("WR", port, sel, data);
        }
        let [lo, hi] = data.to_le_bytes();
        match port {
            0x2FC | 0x2FE => {
                let a = port as u8 & 2 | (sel == HI) as u8;
                self.clkmouse
                    .write(a, if sel == HI { hi } else { lo }, self.now);
            }
            0x380.. => self.timeout(),
            _ => {
                if sel & LO != 0 {
                    self.write_low(port, lo);
                }
                if sel & HI != 0 && (0x100..0x180).contains(&port) {
                    self.sync_video();
                    self.video.write_addr_ctrl(hi);
                }
            }
        }
        self.update_irqs();
    }

    fn mem_wait(&mut self, addr: u32) -> u32 {
        if self.refresh_due && addr < MAIN_RAM {
            self.refresh_due = false;
            return REFRESH_CLOCKS;
        }
        0
    }

    fn take_stall(&mut self) -> u32 {
        std::mem::take(&mut self.stall)
    }

    fn inta(&mut self, n: usize) -> u8 {
        let v = self.pic[n].inta();
        self.update_irqs();
        v
    }

    fn drq(&self) -> [bool; 2] {
        if self.dma_mux & 0xF == 0 {
            return [false; 2];
        }
        let lines = self.fdc.drq(self.now) as u8 | (self.hdc.drq() as u8) << 3;
        let on = self.dma_mux & lines & 0xF;
        let ch1 = self.dma_mux >> 4;
        [on & !ch1 != 0, on & ch1 != 0]
    }
}

pub struct Machine {
    pub chip: I186,
    pub board: Board,
}

impl Machine {
    pub fn new(cfg: Config, rom: &[u8]) -> Result<Machine, RomError> {
        if rom.len() != 0x2000 {
            return Err(RomError(rom.len()));
        }
        let mut rom = rom.to_vec();
        // 896 KB with boot ROM 02.00.00: it uses all of it, but its table of
        // display pages ends at 768 KB. Add the missing entry, and balance
        // the checksums.
        const TABLE: [u8; 20] = [
            0x03, 0x0C, 0x3F, 0xF8, 0xC3, 0x10, 0xC7, 0x10, 0xCB, 0x10, 0xCF, 0x10, 0xD3, 0x10,
            0xD7, 0x10, 0, 0, 0, 0,
        ];
        if cfg.ram_kb >= 896 && rom[0x1F9A..][..20] == TABLE {
            for (a, w) in [(0x1F9A, 0x0E03u16), (0x1FAA, 0x10DB), (0x1FAC, 0xEE25)] {
                rom[a..a + 2].copy_from_slice(&w.to_le_bytes());
            }
        }
        let mut m = Machine {
            chip: I186::new(),
            board: Board {
                now: 0,
                ram: vec![0; cfg.ram_kb.clamp(128, 896) * 1024],
                rom,
                enable: 0,
                dma_mux: 0,
                pic: Default::default(),
                pit: Pit::default(),
                ppi: Ppi::default(),
                uart: Uart::default(),
                fdc: Fdc::default(),
                hdc: Hdc::default(),
                video: Video::new(cfg.hires, cfg.monitor),
                kbd: Keyboard::default(),
                clkmouse: ClkMouse::default(),
                printer: Printer::default(),
                serial_loopback: false,
                dcd: false,
                ri: true,
                log_io: None,
                next_tick: PIT,
                odd_tick: false,
                baud: false,
                next_refresh: REFRESH_PERIOD,
                refresh_due: false,
                stall: 0,
                stolen: 0,
                dc: SPEAKER << 14,
                sum: 0,
                n: 0,
                rate: 48_000,
                phase: 0,
                audio: Vec::new(),
            },
        };
        m.board.hdc.fitted = cfg.hdc;
        m.reset();
        Ok(m)
    }

    /// The reset button. Memory, disks and the battery clock keep their
    /// contents.
    pub fn reset(&mut self) {
        self.chip.reset();
        let b = &mut self.board;
        b.pic = Default::default();
        b.pit = Pit::default();
        b.ppi = Ppi::default();
        b.uart = Uart::default();
        if !b.serial_loopback {
            b.uart.rxd = true;
            b.uart.cts_n = false;
            b.uart.dsr_n = false;
        }
        b.fdc.reset();
        b.hdc.reset();
        b.video.reset(b.now);
        b.kbd = Keyboard::default();
        b.clkmouse.reset();
        b.printer.reset();
        b.dma_mux = 0;
        b.baud = b.pit.out(1);
        b.stall = 0;
        b.stolen = 0;
        b.write_enable(0);
        b.update_irqs();
    }

    pub fn set_audio_rate(&mut self, rate: u32) {
        self.board.rate = rate.clamp(1, 1_000_000);
    }

    /// One CPU step, and everything else up to its end.
    pub fn step(&mut self) {
        let b = &mut self.board;
        if b.stolen != 0 {
            self.chip.steal_bus(std::mem::take(&mut b.stolen));
        }
        // A refresh delays the next RAM cycle: a fetch, or else data.
        if b.refresh_due && self.chip.cpu.pc() < MAIN_RAM {
            b.refresh_due = false;
            self.chip.steal_bus(REFRESH_CLOCKS);
        }
        let clocks = self.chip.step(b);
        b.now += clocks as u64 * CPU;
        b.advance();
        let pcb = &mut self.chip.pcb;
        pcb.set_tmrin(0, b.enable & 0x40 != 0);
        pcb.set_tmrin(1, b.enable & 0x80 != 0);
        pcb.set_int(0, b.pic[0].int());
        pcb.set_int(1, b.pic[1].int());
    }

    /// Run until the next vertical sync, or 1/20 s without one.
    pub fn run_frame(&mut self) {
        let frame = self.board.video.frames;
        let end = self.board.now + HZ / 20;
        while self.board.video.frames == frame && self.board.now < end {
            self.step();
        }
    }

    pub fn key(&mut self, k: Key, press: bool) {
        let now = self.board.now;
        self.board.kbd.key(k, press, now);
    }

    /// For tests and tools: a word as the CPU sees it.
    pub fn peek(&mut self, addr: u32) -> u16 {
        self.board.mem_read(addr & !1, WORD)
    }
}
