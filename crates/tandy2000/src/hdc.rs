//! Tandy 2000HD hard disk controller (WD1010 / WD1100-11), ported from
//! `rtl/tandy2k_hdc.sv`: 026Ch master reset, 0270h-027Eh task file.
//! INTRQ goes to PIC0 IR6, BDRQ to bus DMA request 3.

use crate::time::US;

const SPT: u32 = 17;
/// Time for the FPGA's SD card interface to move a sector. A real drive is
/// slower (seek and rotation are not modelled, nor are they in the RTL).
const READ_TIME: u64 = 10 * US;
const WRITE_TIME: u64 = 19 * US;

/// A raw hard disk image. Its size selects the geometry.
#[derive(Clone)]
pub struct HardDisk {
    pub data: Vec<u8>,
    pub cyls: u32,
    pub heads: u32,
    pub read_only: bool,
    pub dirty: bool,
}

impl HardDisk {
    pub fn new(data: Vec<u8>) -> Self {
        let (cyls, heads) = match data.len() {
            5_326_848 => (306, 2),
            15_980_544 => (306, 6),
            21_307_392 => (306, 8),
            32_117_760 => (615, 6),
            n if n > 12_000_000 => (615, 4),
            _ => (306, 4),
        };
        HardDisk {
            data,
            cyls,
            heads,
            read_only: false,
            dirty: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Idle,
    /// Reading from or writing to the disk until this time.
    Reading(u64),
    Writing(u64),
    HostRead,
    HostWrite,
    Format,
}

const ERR_ABORT: u8 = 0x04;
const ERR_ID: u8 = 0x10;

pub struct Hdc {
    pub fitted: bool,
    pub disks: [Option<HardDisk>; 2],
    buf: [u8; 512],
    ptr: usize,
    err: u8,
    count: u8,
    sector: u8,
    cyl: u16,
    sdh: u8,
    busy: bool,
    drq: bool,
    error: bool,
    pub int: bool,
    st: St,
    multi: bool,
    /// Read command bit 3: interrupt after the last byte, not at DRQ.
    dma_int: bool,
    last: bool,
    drive: usize,
}

impl Default for Hdc {
    fn default() -> Self {
        Hdc {
            fitted: true,
            disks: [None, None],
            buf: [0; 512],
            ptr: 0,
            err: 0,
            count: 1,
            sector: 1,
            cyl: 0,
            sdh: 0x20,
            busy: false,
            drq: false,
            error: false,
            int: false,
            st: St::Idle,
            multi: false,
            dma_int: false,
            last: false,
            drive: 0,
        }
    }
}

impl Hdc {
    pub fn reset(&mut self) {
        *self = Hdc {
            fitted: self.fitted,
            disks: std::mem::take(&mut self.disks),
            ..Hdc::default()
        };
    }

    /// 026Ch. The task file keeps its address registers.
    pub fn master_reset(&mut self) {
        self.stop();
        self.ptr = 0;
        self.err = 0;
        self.sdh = 0x20;
        self.error = false;
        self.int = false;
        self.multi = false;
    }

    pub fn drq(&self) -> bool {
        self.drq
    }

    /// For the drive lights: the drive in use, and whether it writes.
    pub fn activity(&self) -> Option<(usize, bool)> {
        (self.st != St::Idle).then_some((self.drive, matches!(self.st, St::Writing(_))))
    }

    fn selected(&self) -> Option<&HardDisk> {
        match self.sdh >> 3 & 3 {
            d @ 0..=1 => self.disks[d as usize].as_ref(),
            _ => None,
        }
    }

    fn track_ok(&self) -> bool {
        self.selected()
            .is_some_and(|d| (self.cyl as u32) < d.cyls && ((self.sdh & 7) as u32) < d.heads)
    }

    fn id_ok(&self) -> bool {
        self.track_ok() && (1..=SPT).contains(&(self.sector as u32))
    }

    fn offset(&self) -> usize {
        let heads = self.disks[self.drive].as_ref().map_or(4, |d| d.heads);
        let lba = (self.cyl as u32 * heads + (self.sdh & 7) as u32) * SPT + self.sector as u32 - 1;
        lba as usize * 512
    }

    fn stop(&mut self) {
        self.busy = false;
        self.drq = false;
        self.st = St::Idle;
    }

    /// End the command with an interrupt.
    fn done(&mut self) {
        self.stop();
        self.int = true;
    }

    fn fail(&mut self, e: u8) {
        self.done();
        self.error = true;
        self.err = e;
    }

    /// Multi-sector commands advance only the sector number, never the
    /// head or cylinder. A count of 0 is 256 sectors.
    fn advance(&mut self) -> bool {
        let last = !self.multi || self.count == 1;
        if self.multi {
            self.sector = self.sector.wrapping_add(1);
            self.count = self.count.wrapping_sub(1);
        } else {
            self.count = 0;
        }
        last
    }

    pub fn run(&mut self, now: u64) {
        match self.st {
            St::Reading(t) if now >= t => {
                let o = self.offset();
                self.buf.fill(0);
                if let Some(s) = self.disks[self.drive]
                    .as_ref()
                    .and_then(|d| d.data.get(o..o + 512))
                {
                    self.buf.copy_from_slice(s);
                }
                self.ptr = 0;
                self.busy = false;
                self.drq = true;
                self.int = !self.dma_int;
                self.st = St::HostRead;
                self.last = self.advance();
            }
            St::Writing(t) if now >= t => {
                let o = self.offset();
                if let Some(d) = self.disks[self.drive].as_mut() {
                    if let Some(s) = d.data.get_mut(o..o + 512) {
                        s.copy_from_slice(&self.buf);
                        d.dirty = true;
                    }
                }
                self.ptr = 0;
                if self.advance() {
                    self.done();
                } else {
                    self.drq = true;
                    self.st = St::HostWrite;
                }
            }
            _ => {}
        }
    }

    pub fn read(&mut self, reg: u8, now: u64) -> u8 {
        if !self.fitted {
            return 0xFF;
        }
        match reg & 7 {
            0 => {
                let v = self.buf[self.ptr];
                self.ptr = (self.ptr + 1) & 511;
                if self.ptr == 0 && self.st == St::HostRead {
                    self.drq = false;
                    if self.last {
                        self.int |= self.dma_int;
                        self.st = St::Idle;
                    } else if !self.id_ok() {
                        self.fail(ERR_ID);
                    } else {
                        self.busy = true;
                        self.st = St::Reading(now + READ_TIME);
                    }
                }
                v
            }
            1 => self.err,
            2 => self.count,
            3 => self.sector,
            4 => self.cyl as u8,
            5 => (self.cyl >> 8) as u8,
            6 => self.sdh,
            _ => {
                self.int = false;
                (self.busy as u8) << 7
                    | (self.selected().is_some() as u8) << 6
                    | 0x10 // Seek complete
                    | (self.drq as u8) << 3
                    | self.error as u8
            }
        }
    }

    pub fn write(&mut self, reg: u8, v: u8, now: u64) {
        if !self.fitted {
            return;
        }
        match reg & 7 {
            0 => {
                self.buf[self.ptr] = v;
                self.ptr = (self.ptr + 1) & 511;
                if self.ptr != 0 {
                    return;
                }
                match self.st {
                    // The WD1010 looks for the sector once the buffer is full.
                    St::HostWrite => {
                        self.drq = false;
                        if self.id_ok() {
                            self.st = St::Writing(now + WRITE_TIME);
                        } else {
                            self.fail(ERR_ID);
                        }
                    }
                    // The interleave table; the format itself changes nothing.
                    St::Format => {
                        self.count = 0;
                        self.done();
                    }
                    _ => {}
                }
            }
            1 => {} // Write precompensation
            2 => self.count = v,
            3 => self.sector = v,
            4 => self.cyl = self.cyl & 0xFF00 | v as u16,
            5 => self.cyl = self.cyl & 0xFF | (v as u16) << 8,
            6 => self.sdh = v,
            _ => self.command(v, now),
        }
    }

    fn command(&mut self, v: u8, now: u64) {
        self.stop();
        self.drive = (self.sdh >> 3 & 1) as usize;
        self.ptr = 0;
        self.error = false;
        self.err = 0;
        self.int = false;
        let Some(read_only) = self.selected().map(|d| d.read_only) else {
            return self.fail(ERR_ABORT);
        };
        match v >> 4 {
            1 => {
                self.cyl = 0;
                self.done();
            }
            4 | 7 => self.done(),
            2 if !self.id_ok() => self.fail(ERR_ID),
            2 => {
                self.multi = v & 4 != 0;
                self.dma_int = v & 8 != 0;
                self.busy = true;
                self.st = St::Reading(now + READ_TIME);
            }
            3 | 5 if read_only => self.fail(ERR_ABORT),
            3 => {
                self.multi = v & 4 != 0;
                self.busy = true;
                self.drq = true;
                self.st = St::HostWrite;
            }
            5 if !self.track_ok() => self.fail(ERR_ID),
            5 => {
                self.busy = true;
                self.drq = true;
                self.st = St::Format;
            }
            _ => self.fail(ERR_ABORT),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdc() -> Hdc {
        let mut h = Hdc::default();
        let mut d = vec![0; 306 * 4 * 17 * 512];
        for (i, s) in d.chunks_mut(512).enumerate() {
            s.fill(i as u8);
        }
        h.disks[0] = Some(HardDisk::new(d));
        h
    }

    #[test]
    fn multi_sector_read_stops_at_the_end_of_the_track() {
        let mut h = hdc();
        h.write(2, 3, 0);
        h.write(3, 16, 0);
        h.write(7, 0x24, 0);
        let mut t = 0;
        for want in [15u8, 16] {
            assert_eq!(h.read(7, t), 0xD0);
            t += READ_TIME;
            h.run(t);
            assert!(h.int);
            assert_eq!(h.read(7, t), 0x58);
            for _ in 0..512 {
                assert_eq!(h.read(0, t), want);
            }
        }
        assert_eq!((h.read(7, t), h.read(1, t)), (0x51, ERR_ID));
    }

    #[test]
    fn write_then_read_back() {
        let mut h = hdc();
        h.write(4, 5, 0);
        h.write(6, 0x23, 0);
        h.write(7, 0x30, 0);
        for i in 0..512 {
            h.write(0, i as u8 ^ 0x5A, 0);
        }
        h.run(WRITE_TIME);
        assert_eq!(h.read(7, 0), 0x50);
        let o = (5 * 4 + 3) * 17 * 512;
        assert_eq!(h.disks[0].as_ref().unwrap().data[o + 1], 0x5B);
    }

    #[test]
    fn missing_drive_aborts() {
        let mut h = hdc();
        h.write(6, 0x28, 0);
        h.write(7, 0x10, 0);
        assert_eq!((h.read(7, 0), h.read(1, 0)), (0x11, ERR_ABORT));
    }
}
