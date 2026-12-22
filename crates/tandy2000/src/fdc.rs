//! Intel 8272A floppy controller with its drives, ported from
//! `rtl/i8272_fdc.sv`. INTRQ goes to PIC0 IR4, DRQ to bus DMA request 0.
//!
//! The RTL counts clocks; here every wait is a point in time, and the disk's
//! rotation is a function of time (300 rpm: 200 ms per turn, 32 us per byte
//! at 250 kbit/s).

use crate::disk::Disk;
use crate::time::{MS, US};

const RESET_DELAY: u64 = 100 * US;
const SEEK_DELAY: u64 = 100 * US;
const ID_DELAY: u64 = 50 * US;
/// Longest wait for the terminal count after the last sector (the time a
/// sector takes: software relies on it).
const TC_WAIT: u64 = 917_504;
const BYTE: u64 = 32 * US;
const TURN: u64 = 200 * MS;
/// One Head Unload Time step with the 4 MHz FDC clock.
const HUT_STEP: u64 = 32 * MS;
/// The motor one-shot, started when the head unloads.
const MOTOR_OFF: u64 = 94 * HUT_STEP;
/// Moving a sector between the image and the controller without drive delays.
const LOAD_TIME: u64 = 10 * US;
/// Index gap, then ID field, gap 2 and data mark.
const FIRST_DATA: u64 = 206;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    Idle,
    Arg,
    /// Wait until this time, then report the result.
    Delay(u64),
    /// Bytes to the host; the sector's data begins at this time.
    Read(u64),
    /// The last sector was read: wait for TC until this time. `true` if the
    /// next sector does not exist, `false` at EOT.
    ReadEnd(u64, bool),
    Write(u64),
    /// The sector is being written until this time.
    Commit(u64),
    /// The last sector was written: wait for TC until this time.
    WriteEnd(u64),
    /// Sector IDs from the host; the sector begins at this time.
    Format(u64),
    Result,
}

#[derive(Clone, Copy, Default)]
struct Seek {
    /// Under way until this time.
    until: Option<u64>,
    pcn: u8,
    end: u8,
}

pub struct Fdc {
    pub disks: [Option<Disk>; 2],
    /// No drive delays.
    pub fast: bool,
    pub log: bool,
    held_in_reset: bool,
    st: St,
    pub int: bool,
    pcn: [u8; 4],
    busy: u8,
    seek_int: u8,
    st0: [u8; 4],
    seeks: [Seek; 4],
    /// Unlike PCN, not cleared by a reset of the controller.
    head_pos: [u8; 2],
    reset_irq: Option<u64>,
    seen_cmd: bool,
    media_changed: [bool; 2],
    // SPECIFY
    non_dma: bool,
    srt: u8,
    hut: u8,
    hlt: u8,
    // Head and motor. MTRON also is the controller's two-sided input.
    active: bool,
    head_ready: u64,
    unload_at: u64,
    motor_off: u64,
    // Command
    op: u8,
    args: [u8; 8],
    n_args: usize,
    arg: usize,
    res: [u8; 7],
    n_res: usize,
    res_i: usize,
    us: u8,
    hd: u8,
    c: u8,
    h: u8,
    r: u8,
    n: u8,
    tc: bool,
    buf: [u8; 1024],
    i: usize,
    last_byte: u8,
    fmt_left: u8,
    fmt_end: bool,
}

impl Default for Fdc {
    fn default() -> Self {
        Fdc {
            disks: [None, None],
            fast: true,
            log: false,
            held_in_reset: false,
            st: St::Idle,
            int: false,
            pcn: [0; 4],
            busy: 0,
            seek_int: 0,
            st0: [0; 4],
            seeks: [Seek::default(); 4],
            head_pos: [0; 2],
            reset_irq: None,
            seen_cmd: false,
            media_changed: [false; 2],
            non_dma: false,
            srt: 0,
            hut: 0,
            hlt: 0,
            active: false,
            head_ready: 0,
            unload_at: 0,
            motor_off: 0,
            op: 0,
            args: [0; 8],
            n_args: 0,
            arg: 0,
            res: [0; 7],
            n_res: 0,
            res_i: 0,
            us: 0,
            hd: 0,
            c: 0,
            h: 0,
            r: 1,
            n: 2,
            tc: false,
            buf: [0; 1024],
            i: 0,
            last_byte: 0,
            fmt_left: 0,
            fmt_end: false,
        }
    }
}

impl Fdc {
    pub fn reset(&mut self) {
        *self = Fdc {
            disks: std::mem::take(&mut self.disks),
            fast: self.fast,
            log: self.log,
            ..Fdc::default()
        };
    }

    /// The controller's RESET pin.
    pub fn set_reset(&mut self, level: bool, now: u64) {
        if level {
            self.st = St::Idle;
            self.int = false;
            self.non_dma = false;
            self.pcn = [0; 4];
            self.st0 = [0; 4];
            self.busy = 0;
            self.seek_int = 0;
            self.seeks = [Seek::default(); 4];
            self.media_changed = [false; 2];
            self.reset_irq = None;
            // HDL drops at once; the motor's one-shot starts.
            if self.head_loaded(now) {
                self.motor_off = now + MOTOR_OFF;
            }
            self.active = false;
            self.unload_at = 0;
        } else if self.held_in_reset {
            self.reset_irq = Some(now + RESET_DELAY);
        }
        self.held_in_reset = level;
    }

    /// Put a disk in, or take it out.
    pub fn mount(&mut self, drive: usize, disk: Option<Disk>) {
        self.disks[drive] = disk;
        self.media_changed[drive] = self.seen_cmd && !self.held_in_reset;
    }

    fn head_loaded(&self, now: u64) -> bool {
        self.active || now < self.unload_at
    }

    pub fn motor_on(&self, now: u64) -> bool {
        self.head_loaded(now) || now < self.motor_off
    }

    /// The drive lights.
    pub fn light(&self, d: usize) -> bool {
        self.active && self.us as usize == d || self.busy >> d & 1 != 0 && self.disks[d].is_some()
    }

    fn disk(&self) -> Option<&Disk> {
        self.disks.get(self.us as usize)?.as_ref()
    }

    fn high_density(&self) -> bool {
        self.disk().is_some_and(|d| d.spt > 10)
    }

    fn byte_time(&self) -> u64 {
        BYTE >> self.high_density() as u32
    }

    /// Bytes from one sector to the next: 1024-byte sectors, 10 per track,
    /// or the usual gap 3 of 80 bytes.
    fn pitch(&self, wide: bool, ten: bool) -> u64 {
        match (wide, ten) {
            (true, _) => 1200,
            (_, true) => 610,
            _ => 654,
        }
    }

    /// When the data of sector `self.r` next comes under the head.
    fn sector_time(&self, now: u64) -> u64 {
        if self.fast {
            return now + LOAD_TIME;
        }
        let (fs2k, spt) = self.disk().map_or((false, 9), |d| (d.fs2k, d.spt));
        let slot = match self.r {
            r @ 101..=105 => r - 101,
            r => (r & 0x7F).wrapping_sub(1) & 0x1F,
        };
        let track0 = self.c == 0 && self.h == 0;
        let pos = FIRST_DATA + slot as u64 * self.pitch(fs2k && !track0, spt == 10) + 1;
        let t = pos * self.byte_time();
        let from = now.max(self.head_ready);
        from + (t + TURN - from % TURN) % TURN
    }

    fn next_index(now: u64) -> u64 {
        (now / TURN + 1) * TURN
    }

    /// Bytes per sector on the bus.
    fn len(&self) -> usize {
        match self.n {
            0 => 128,
            1 => 256,
            3 => 1024,
            _ => 512,
        }
    }

    /// A byte can go over now.
    fn ready(&self, now: u64) -> bool {
        match self.st {
            St::Read(t) | St::Write(t) if self.fast => now >= t,
            St::Read(t) | St::Write(t) => now >= t + (self.i as u64 + 1) * self.byte_time(),
            St::Format(t) => now >= t,
            _ => false,
        }
    }

    pub fn drq(&self, now: u64) -> bool {
        !self.non_dma && self.ready(now)
    }

    pub fn run(&mut self, now: u64) {
        if self.reset_irq.is_some_and(|t| now >= t) && self.st == St::Idle {
            self.reset_irq = None;
            self.st0 = [0xC0, 0xC1, 0xC2, 0xC3];
            self.seek_int = 0xF;
            self.int = true;
        }
        if self.busy != 0 {
            for d in 0..4 {
                if self.seeks[d].until.is_some_and(|t| now >= t) {
                    self.seeks[d].until = None;
                    self.pcn[d] = self.seeks[d].pcn;
                    self.st0[d] = self.seeks[d].end;
                    self.seek_int |= 1 << d;
                    self.int = true;
                    if d < 2 {
                        self.head_pos[d] = self.pcn[d];
                    }
                }
            }
        }
        if self.media_changed != [false; 2]
            && self.st == St::Idle
            && self.reset_irq.is_none()
            && !self.int
            && self.seeks.iter().all(|s| s.until.is_none())
        {
            let d = !self.media_changed[0] as usize;
            self.media_changed[d] = false;
            self.st0[d] = 0xC0 | (self.disks[d].is_none() as u8) << 3 | d as u8;
            self.seek_int |= 1 << d;
            self.int = true;
        }
        match self.st {
            St::Delay(t) if now >= t => self.finish(now),
            St::ReadEnd(t, nd) if now >= t => {
                self.result(0x40, if nd { 0x04 } else { 0x80 }, 0);
                self.finish(now);
            }
            St::Commit(t) if now >= t => self.written(now),
            St::WriteEnd(t) if now >= t => self.next_write(now),
            _ => {}
        }
    }

    fn result(&mut self, st0: u8, st1: u8, st2: u8) {
        self.res = [
            st0 | self.hd << 2 | self.us,
            st1,
            st2,
            self.c,
            self.h,
            self.r,
            self.n,
        ];
        self.n_res = 7;
    }

    /// Go to the result phase with an interrupt.
    fn finish(&mut self, now: u64) {
        if self.log {
            eprintln!("[FDC] {:.4} result {:02X?}", now as f64 / 56e6, self.res);
        }
        if self.active {
            self.active = false;
            let steps = if self.hut == 0 { 16 } else { self.hut };
            self.unload_at = now + steps as u64 * HUT_STEP;
            self.motor_off = self.unload_at + MOTOR_OFF;
        }
        self.int = true;
        self.tc = false;
        self.res_i = 0;
        self.st = St::Result;
    }

    fn ok(&mut self, now: u64) {
        self.result(0, 0, 0);
        self.finish(now);
    }

    /// Report the result after passing `turns` index holes.
    fn delay(&mut self, now: u64, turns: u64, delay: u64) {
        let mut t = now;
        if !self.fast {
            t = t.max(self.head_ready);
            if turns != 0 {
                t = Self::next_index(t) + (turns - 1) * TURN;
            }
        }
        self.st = St::Delay(t + delay);
    }

    fn two_sided(&self) -> bool {
        self.disk().is_some_and(|d| d.heads == 2)
    }

    /// Next C/H/R. Past EOT that takes a terminal count: `false` without.
    fn advance(&mut self, tc: bool) -> bool {
        let mt = self.op & 0x80 != 0;
        if self.r != self.args[5] {
            self.r = self.r.wrapping_add(1);
        } else if mt && self.h == 0 && self.two_sided() {
            self.h = 1;
            self.r = 1;
        } else if tc {
            self.c = self.c.wrapping_add(1);
            self.h = if mt { 0 } else { self.h };
            self.r = 1;
        } else {
            return false;
        }
        true
    }

    fn sector_exists(&self) -> bool {
        self.disk().is_some_and(|d| d.has(self.c, self.h, self.r))
    }

    fn load(&mut self, now: u64) {
        let n = self.len().max(512);
        let mut buf = [0; 1024];
        if let Some(d) = self.disk() {
            let o = d.offset(self.c, self.h, self.r);
            let end = (o + n).min(d.data.len());
            if o < end {
                buf[..end - o].copy_from_slice(&d.data[o..end]);
            }
        }
        self.buf = buf;
        self.i = 0;
        self.st = St::Read(self.sector_time(now));
    }

    fn store(&mut self) {
        let n = self.len().max(512);
        let (c, h, r) = (self.c, self.h, self.r);
        let buf = self.buf;
        if let Some(d) = self.disks[self.us as usize].as_mut() {
            let o = d.offset(c, h, r);
            let end = (o + n).min(d.data.len());
            if o < end {
                d.data[o..end].copy_from_slice(&buf[..end - o]);
                d.dirty = true;
            }
        }
    }

    /// FLDTC: the terminal count.
    pub fn terminal_count(&mut self, now: u64) {
        match self.st {
            St::Read(_) => {
                if self.i != 0 {
                    self.advance(true);
                }
                self.ok(now);
            }
            St::ReadEnd(_, nd) => {
                if !nd {
                    self.advance(true);
                }
                self.ok(now);
            }
            St::Write(_) if self.i == 0 => self.ok(now),
            St::Write(_) => {
                self.tc = true;
                self.commit(now);
            }
            St::WriteEnd(_) => {
                self.tc = true;
                self.next_write(now);
            }
            St::Commit(_) | St::Format(_) => self.tc = true,
            _ => {}
        }
    }

    /// The host has sent the sector: pad it and write it.
    fn commit(&mut self, now: u64) {
        self.buf[self.i..].fill(0);
        self.store();
        self.st = St::Commit(now + LOAD_TIME);
    }

    fn written(&mut self, now: u64) {
        if self.op & 0x1F == 0x0D {
            return self.formatted(now);
        }
        let last = if self.r == self.args[5] {
            !(self.op & 0x80 != 0 && self.h == 0 && self.two_sided())
        } else {
            !self
                .disk()
                .is_some_and(|d| d.has(self.c, self.h, self.r.wrapping_add(1)))
        };
        if last && !self.tc {
            self.st = St::WriteEnd(now + TC_WAIT);
        } else {
            self.next_write(now);
        }
    }

    fn next_write(&mut self, now: u64) {
        if !self.advance(self.tc) {
            self.result(0x40, 0x80, 0);
            self.finish(now);
        } else if self.tc {
            self.ok(now);
        } else if !self.sector_exists() {
            self.result(0x40, 0x04, 0);
            self.delay(now, 0, ID_DELAY);
        } else {
            self.i = 0;
            self.st = St::Write(self.sector_time(now));
        }
    }

    /// One sector of FORMAT TRACK is done.
    fn formatted(&mut self, now: u64) {
        if self.fmt_end {
            return self.ok(now);
        }
        self.fmt_left -= 1;
        if self.fmt_left == 0 || self.tc {
            self.fmt_end = true;
            if self.fast {
                self.ok(now);
            } else {
                // A format ends at the index hole.
                self.st = St::Commit(Self::next_index(now));
            }
        } else {
            self.st = St::Format(now);
        }
    }

    /// A byte for the host. DMA does not look at DRQ here, as in the RTL.
    fn send(&mut self, now: u64) -> u8 {
        let St::Read(_) = self.st else {
            return self.last_byte;
        };
        self.last_byte = self.buf[self.i];
        self.i += 1;
        if self.i == self.len() {
            if !self.advance(false) {
                self.st = St::ReadEnd(now + TC_WAIT, false);
            } else if !self.sector_exists() {
                self.st = St::ReadEnd(now + TC_WAIT, true);
            } else {
                self.load(now);
            }
        }
        self.last_byte
    }

    fn receive(&mut self, v: u8, now: u64) {
        match self.st {
            St::Write(_) => {
                self.buf[self.i] = v;
                self.i += 1;
                if self.i == self.len() {
                    self.commit(now);
                }
            }
            St::Format(start) => {
                match self.i {
                    0 => self.c = v,
                    1 => self.h = v,
                    2 => self.r = v,
                    _ => self.n = v,
                }
                self.i += 1;
                if self.i < 4 {
                    return;
                }
                self.i = 0;
                // The ID must exist in the image and belong to this track.
                if self.sector_exists() && self.h == self.hd && self.on_cylinder(self.c) {
                    self.buf.fill(self.args[4]);
                    self.store();
                }
                let next = if self.fast {
                    now + LOAD_TIME
                } else {
                    start + self.pitch(self.n == 3, self.args[2] == 10) * self.byte_time()
                };
                self.st = St::Commit(next.max(now));
            }
            _ => {}
        }
    }

    pub fn dma_read(&mut self, now: u64) -> u8 {
        if self.non_dma {
            self.last_byte
        } else {
            self.send(now)
        }
    }

    pub fn dma_write(&mut self, v: u8, now: u64) {
        if !self.non_dma {
            self.receive(v, now);
        }
    }

    /// Main status register.
    pub fn status(&self, now: u64) -> u8 {
        let hi = match self.st {
            St::Idle => 0x80,
            St::Arg => 0x90,
            St::Result => 0xD0,
            St::Read(_) if self.non_dma => 0x70 | (self.ready(now) as u8) << 7,
            St::Write(_) | St::Format(_) if self.non_dma => 0x30 | (self.ready(now) as u8) << 7,
            _ => 0x10,
        };
        hi | self.busy
    }

    pub fn read_fifo(&mut self, now: u64) -> u8 {
        if self.st != St::Result {
            if self.non_dma && self.ready(now) {
                return self.send(now);
            }
            return self.last_byte;
        }
        let v = self.res[self.res_i];
        if self.op & 0x1F != 8 {
            self.int = false;
        }
        self.res_i += 1;
        if self.res_i >= self.n_res {
            self.st = St::Idle;
        }
        v
    }

    pub fn write_fifo(&mut self, v: u8, now: u64) {
        if self.held_in_reset {
            return;
        }
        match self.st {
            St::Idle => {
                self.seen_cmd = true;
                self.op = v;
                self.arg = 0;
                self.int = false;
                self.n_args = match v & 0x1F {
                    0x03 | 0x0F => 2,
                    0x04 | 0x07 | 0x0A => 1,
                    0x05 | 0x06 | 0x09 | 0x0C => 8,
                    0x0D => 5,
                    _ => 0,
                };
                if self.n_args == 0 {
                    self.dispatch(now);
                } else {
                    self.st = St::Arg;
                }
            }
            St::Arg => {
                self.args[self.arg] = v;
                self.arg += 1;
                if self.arg == self.n_args {
                    self.dispatch(now);
                }
            }
            _ if self.non_dma && self.ready(now) => self.receive(v, now),
            _ => {}
        }
    }

    /// Is the head on cylinder `c`? An 80-track drive steps twice per track
    /// of a 40-track disk.
    fn on_cylinder(&self, c: u8) -> bool {
        let p = self.pcn[self.us as usize];
        c == p || self.disk().is_some_and(|d| d.cyls == 40) && p & 1 == 0 && c == p / 2
    }

    fn short_result(&mut self, r: &[u8]) {
        self.res[..r.len()].copy_from_slice(r);
        self.n_res = r.len();
        self.res_i = 0;
        self.st = St::Result;
    }

    fn dispatch(&mut self, now: u64) {
        if self.log {
            eprintln!(
                "[FDC] {:.4} command {:02X} {:02X?}",
                now as f64 / 56e6,
                self.op,
                &self.args[..self.n_args]
            );
        }
        let op = self.op & 0x1F;
        let (us, hd) = (self.args[0] & 3, self.args[0] >> 2 & 1);
        if !matches!(op, 0x03 | 0x08) && self.n_args != 0 {
            (self.us, self.hd) = (us, hd);
        }
        let u = us as usize;
        let pcn = self.pcn[u];
        let drv_ok = self.disk().is_some();
        let not_ready = (!drv_ok as u8) << 3;
        let protected = self.disk().is_some_and(|d| d.write_protect);
        if matches!(op, 0x05 | 0x06 | 0x09 | 0x0A | 0x0C | 0x0D) && drv_ok {
            if !self.head_loaded(now) {
                self.head_ready = now + self.hlt as u64 * 4 * MS;
            }
            self.active = true;
            self.tc = false;
        }
        match op {
            0x03 => {
                self.srt = self.args[0] >> 4;
                self.hut = self.args[0] & 0xF;
                self.hlt = self.args[1] >> 1;
                self.non_dma = self.args[1] & 1 != 0;
                self.st = St::Idle;
            }
            0x04 => {
                let st3 = (protected as u8) << 6
                    | (drv_ok as u8) << 5
                    | ((us < 2 && pcn == 0) as u8) << 4
                    | (self.motor_on(now) as u8) << 3
                    | hd << 2
                    | us;
                self.short_result(&[st3]);
            }
            0x08 => {
                self.int = false;
                if self.seek_int == 0 {
                    return self.short_result(&[0x80]);
                }
                let d = self.seek_int.trailing_zeros() as usize;
                self.seek_int &= !(1 << d);
                self.busy &= !(1 << d);
                self.short_result(&[self.st0[d], self.pcn[d]]);
            }
            0x07 | 0x0F => {
                self.busy |= 1 << us;
                let seek = op == 0x0F;
                let (to, steps) = if seek {
                    (self.args[1], self.args[1].abs_diff(pcn))
                } else {
                    (0, *self.head_pos.get(u).unwrap_or(&0))
                };
                // Not ready: IC = 01, NR = 1. The boot ROM needs this to go
                // on to the hard disk.
                let ic = if drv_ok { 0x20 } else { 0x68 };
                self.seeks[u] = Seek {
                    until: Some(if !self.fast && drv_ok && steps != 0 {
                        now + steps as u64 * (16 - self.srt) as u64 * 2 * MS
                    } else {
                        now + SEEK_DELAY
                    }),
                    pcn: if seek && !drv_ok { pcn } else { to },
                    end: ic | if seek { hd << 2 } else { 0 } | us,
                };
                self.st = St::Idle;
            }
            0x0A => {
                let (cyls, heads, fs2k) = self
                    .disk()
                    .map_or((0, 0, false), |d| (d.cyls, d.heads, d.fs2k));
                // DOS reads the ID at cylinder 2 to tell the disks apart.
                self.c = if cyls == 40 && pcn & 1 == 0 {
                    pcn / 2
                } else {
                    pcn
                };
                self.h = hd;
                (self.r, self.n) = match (fs2k, self.c, hd) {
                    (true, 0, 0) | (false, ..) => (1, 2),
                    _ => (101, 3),
                };
                let found = self.c < cyls && hd < heads;
                if found {
                    self.result(0, 0, 0);
                } else {
                    self.result(0x40 | not_ready, if drv_ok { 0x05 } else { 0 }, 0);
                }
                // Half of the 21 ms from one sector ID to the next.
                let d = if self.fast { ID_DELAY } else { 11 * MS };
                self.delay(now, if drv_ok && !found { 2 } else { 0 }, d);
            }
            0x05 | 0x06 | 0x09 | 0x0C => {
                [self.c, self.h, self.r, self.n] = [1, 2, 3, 4].map(|i| self.args[i]);
                let write = matches!(op, 0x05 | 0x09);
                let on_cyl = self.on_cylinder(self.c);
                if !drv_ok {
                    self.result(0x48, 0, 0);
                    self.delay(now, 0, ID_DELAY);
                } else if write && protected {
                    self.result(0x40, 0x02, 0);
                    self.delay(now, 0, ID_DELAY);
                } else if !on_cyl || !self.sector_exists() {
                    self.result(0x40, 0x04, if on_cyl { 0 } else { 0x10 });
                    self.delay(now, 2, ID_DELAY);
                } else if write {
                    self.i = 0;
                    self.st = St::Write(self.sector_time(now));
                } else {
                    self.load(now);
                }
            }
            0x0D => {
                (self.c, self.h, self.r, self.n) = (pcn, hd, 1, self.args[1]);
                if !drv_ok || protected {
                    self.result(0x40 | not_ready, if drv_ok { 0x02 } else { 0 }, 0);
                    self.delay(now, 0, ID_DELAY);
                } else if self.args[2] == 0 {
                    self.result(0, 0, 0);
                    self.delay(now, 0, ID_DELAY);
                } else {
                    self.fmt_left = self.args[2];
                    self.fmt_end = false;
                    self.i = 0;
                    self.st = St::Format(if self.fast {
                        now
                    } else {
                        Self::next_index(now.max(self.head_ready))
                    });
                }
            }
            _ => self.short_result(&[0x80]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fdc(size: usize, fast: bool) -> Fdc {
        let mut f = Fdc {
            fast,
            ..Fdc::default()
        };
        let mut d = vec![0; size];
        for (i, s) in d.chunks_mut(512).enumerate() {
            s[0] = i as u8;
            s[1] = (i >> 8) as u8;
        }
        f.mount(0, Some(Disk::from_raw(d)));
        f
    }

    fn cmd(f: &mut Fdc, now: u64, bytes: &[u8]) {
        for &b in bytes {
            f.write_fifo(b, now);
        }
    }

    /// Run until the interrupt, moving DMA bytes; TC after `want` bytes.
    fn go(f: &mut Fdc, now: &mut u64, want: usize) -> Vec<u8> {
        let mut v = Vec::new();
        for _ in 0..2_000_000 {
            f.run(*now);
            if f.int {
                return v;
            }
            if f.drq(*now) {
                v.push(f.dma_read(*now));
                if v.len() == want {
                    f.terminal_count(*now);
                }
            }
            *now += 56;
        }
        panic!("no interrupt");
    }

    fn results(f: &mut Fdc, n: usize) -> Vec<u8> {
        (0..n).map(|_| f.read_fifo(0)).collect()
    }

    #[test]
    fn reset_gives_four_ready_interrupts() {
        let mut f = fdc(737_280, true);
        f.set_reset(true, 0);
        f.set_reset(false, 10);
        f.run(10 + RESET_DELAY);
        assert!(f.int);
        for d in 0..4 {
            cmd(&mut f, 0, &[8]);
            assert_eq!(results(&mut f, 2), [0xC0 | d, 0]);
        }
        cmd(&mut f, 0, &[8]);
        assert_eq!(results(&mut f, 1), [0x80]);
        assert_eq!(f.status(0), 0x80);
    }

    #[test]
    fn multi_track_read_with_terminal_count() {
        for fast in [true, false] {
            let mut f = fdc(737_280, fast);
            let mut now = 0;
            cmd(&mut f, now, &[0xE6, 0, 0, 0, 9, 2, 9, 0x2A, 0xFF]);
            let v = go(&mut f, &mut now, 1024);
            assert_eq!((v[0], v[512]), (8, 9));
            assert_eq!(results(&mut f, 7), [0, 0, 0, 0, 1, 2, 2]);
        }
    }

    #[test]
    fn a_track_takes_one_turn() {
        let mut f = fdc(737_280, false);
        let mut now = 0;
        cmd(&mut f, now, &[0x46, 0, 0, 0, 1, 2, 9, 0x2A, 0xFF]);
        go(&mut f, &mut now, 9 * 512);
        let bytes = now / BYTE;
        assert!(
            (206 + 8 * 654 + 512..206 + 8 * 654 + 516).contains(&bytes),
            "{bytes}"
        );
    }

    #[test]
    fn end_of_track_without_terminal_count() {
        let mut f = fdc(737_280, true);
        let mut now = 0;
        cmd(&mut f, now, &[0x46, 0, 0, 0, 9, 2, 9, 0x2A, 0xFF]);
        assert_eq!(go(&mut f, &mut now, 0).len(), 512);
        assert!(now >= TC_WAIT);
        assert_eq!(results(&mut f, 7), [0x40, 0x80, 0, 0, 0, 9, 2]);
    }

    #[test]
    fn forty_track_disks_step_twice() {
        let mut f = fdc(368_640, true);
        let mut now = 0;
        cmd(&mut f, now, &[0x0F, 0, 2]);
        go(&mut f, &mut now, 0);
        cmd(&mut f, now, &[8]);
        assert_eq!(results(&mut f, 2), [0x20, 2]);
        cmd(&mut f, now, &[0x4A, 0]);
        go(&mut f, &mut now, 0);
        assert_eq!(results(&mut f, 7), [0, 0, 0, 1, 0, 1, 2]);
    }

    #[test]
    fn seek_time_follows_the_step_rate() {
        let mut f = fdc(737_280, false);
        cmd(&mut f, 0, &[0x03, 0xDF, 0x02, 0x0F, 0, 10]);
        f.run(60 * MS - 1);
        assert!(!f.int);
        f.run(60 * MS);
        assert!(f.int);
    }

    #[test]
    fn empty_drive_is_not_ready() {
        let mut f = fdc(737_280, true);
        let mut now = 0;
        cmd(&mut f, now, &[0x07, 1]);
        go(&mut f, &mut now, 0);
        cmd(&mut f, now, &[8]);
        assert_eq!(results(&mut f, 2), [0x69, 0]);
    }

    #[test]
    fn write_pads_and_format_fills() {
        for fast in [true, false] {
            let mut f = fdc(737_280, fast);
            let mut now = 0;
            cmd(&mut f, now, &[0x45, 0, 0, 0, 2, 2, 9, 0x2A, 0xFF]);
            let mut n = 0;
            while !f.int {
                f.run(now);
                if f.drq(now) {
                    f.dma_write(0xAA, now);
                    n += 1;
                    if n == 100 {
                        f.terminal_count(now);
                    }
                }
                now += 56;
            }
            assert_eq!(results(&mut f, 7), [0, 0, 0, 0, 0, 3, 2]);
            let d = &f.disks[0].as_ref().unwrap().data;
            assert_eq!((d[512 + 99], d[512 + 100], d[1024]), (0xAA, 0, 2));

            cmd(&mut f, now, &[0x4D, 0, 2, 9, 0x50, 0xE5]);
            let mut ids = (1..=9).flat_map(|r| [0, 0, r, 2]);
            while !f.int {
                f.run(now);
                if f.drq(now) {
                    f.dma_write(ids.next().unwrap(), now);
                }
                now += 56;
            }
            assert_eq!(f.read_fifo(now), 0);
            let d = &f.disks[0].as_ref().unwrap().data;
            assert!(d[..9 * 512].iter().all(|&b| b == 0xE5));
            assert_eq!(d[9 * 512], 9);
        }
    }

    #[test]
    fn media_change_interrupt() {
        let mut f = fdc(737_280, true);
        cmd(&mut f, 0, &[0x03, 0xDF, 0x02]);
        f.mount(0, None);
        f.run(1);
        assert!(f.int);
        cmd(&mut f, 1, &[8]);
        assert_eq!(results(&mut f, 2), [0xC8, 0]);
    }
}
