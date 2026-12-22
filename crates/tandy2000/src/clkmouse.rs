//! Clock / mouse card (02FCh-02FFh), ported from
//! `rtl/tandy2k_clkmouse.sv`: an SAB3019 clock without year or seconds,
//! and a three-button mouse.

use crate::time::{HZ, MS};

fn bcd_inc(v: u8) -> u8 {
    if v & 0xF >= 9 {
        (v & 0x70).wrapping_add(0x10) & 0x7F
    } else {
        v + 1
    }
}

pub fn to_bcd(v: u8) -> u8 {
    ((v / 10) << 4) | (v % 10)
}

#[derive(Clone)]
pub struct ClkMouse {
    /// Command bytes in, response bytes out (last in, first out).
    buf: [u8; 8],
    n: usize,
    move_irq: bool,
    button_irq: bool,
    polling: bool,
    poll_at: u64,
    pub irq: bool,
    button_pend: bool,
    /// The next response byte is announced 1 ms after the last was read.
    delay_at: Option<u64>,
    buttons: u8,
    dx: i16,
    dy: i16,
    /// Month, date, hours, minutes (BCD).
    rtc: [u8; 4],
    sec: u8,
    sec_at: u64,
}

impl Default for ClkMouse {
    fn default() -> Self {
        ClkMouse {
            buf: [0; 8],
            n: 0,
            move_irq: false,
            button_irq: false,
            polling: false,
            poll_at: 0,
            irq: false,
            button_pend: false,
            delay_at: None,
            buttons: 0,
            dx: 0,
            dy: 0,
            rtc: [1, 1, 0, 0],
            sec: 0,
            sec_at: HZ,
        }
    }
}

impl ClkMouse {
    /// The machine was reset; the clock has a battery.
    pub fn reset(&mut self) {
        *self = ClkMouse {
            rtc: self.rtc,
            sec: self.sec,
            sec_at: self.sec_at,
            ..ClkMouse::default()
        };
    }

    pub fn set_clock(&mut self, month: u8, day: u8, hour: u8, min: u8, sec: u8, now: u64) {
        self.rtc = [to_bcd(month), to_bcd(day), to_bcd(hour), to_bcd(min)];
        self.sec = sec;
        self.sec_at = now + HZ;
    }

    fn second(&mut self) {
        self.sec += 1;
        if self.sec < 60 {
            return;
        }
        self.sec = 0;
        self.rtc[3] = bcd_inc(self.rtc[3]);
        if self.rtc[3] <= 0x59 {
            return;
        }
        self.rtc[3] = 0;
        self.rtc[2] = bcd_inc(self.rtc[2]);
        if self.rtc[2] <= 0x23 {
            return;
        }
        self.rtc[2] = 0;
        let last = match self.rtc[0] {
            0x02 => 0x28,
            0x04 | 0x06 | 0x09 | 0x11 => 0x30,
            _ => 0x31,
        };
        if self.rtc[1] < last {
            self.rtc[1] = bcd_inc(self.rtc[1]);
            return;
        }
        self.rtc[1] = 1;
        self.rtc[0] = if self.rtc[0] >= 0x12 {
            1
        } else {
            bcd_inc(self.rtc[0])
        };
    }

    /// The mouse moved by (`dx`, `dy`), down positive, with `buttons` down
    /// (bit 0 left, 1 right, 2 middle).
    pub fn mouse(&mut self, dx: i16, dy: i16, buttons: u8) {
        self.dx = self.dx.wrapping_add(dx);
        self.dy = self.dy.wrapping_add(dy);
        if buttons != self.buttons && self.button_irq {
            self.button_pend = true;
        }
        self.buttons = buttons;
    }

    fn movement(&mut self, kind: u8) {
        let ([xl, xh], [yl, yh]) = (self.dx.to_le_bytes(), self.dy.to_le_bytes());
        self.buf[..5].copy_from_slice(&[yh, yl, xh, xl, kind]);
        self.n = 5;
        (self.dx, self.dy) = (0, 0);
        self.irq = true;
    }

    pub fn run(&mut self, now: u64) {
        while now >= self.sec_at {
            self.sec_at += HZ;
            self.second();
        }
        if self.delay_at.is_some_and(|t| now >= t) {
            self.delay_at = None;
            self.irq |= self.n != 0;
        }
        if self.polling {
            if now >= self.poll_at {
                self.poll_at += HZ / 40;
                if self.n == 0 {
                    self.delay_at = None;
                    self.movement(b'A');
                }
            }
        } else if self.n == 0 && self.delay_at.is_none() {
            if self.button_irq && self.button_pend {
                self.buf[0] = b'B';
                self.n = 1;
                self.button_pend = false;
                self.irq = true;
            } else if self.move_irq && (self.dx != 0 || self.dy != 0) {
                self.movement(b'M');
            }
        }
    }

    pub fn read(&mut self, a: u8, now: u64) -> u8 {
        match a & 3 {
            0 if self.n != 0 => {
                self.n -= 1;
                self.irq = false;
                self.delay_at = (self.n != 0).then_some(now + MS);
                self.buf[self.n]
            }
            2 => (!self.buttons & 7) << 4 | (self.n != 0) as u8,
            _ => 0,
        }
    }

    pub fn write(&mut self, a: u8, v: u8, now: u64) {
        match a & 3 {
            0 => {
                self.irq = false;
                self.delay_at = None;
                if self.n < 8 {
                    self.buf[self.n] = v;
                    self.n += 1;
                }
            }
            2 => {
                let cmd = if self.n == 0 { v } else { self.buf[0] };
                self.n = 0;
                match cmd {
                    0x01 => {
                        let b = self.buf;
                        self.rtc = [v & 0x1F, b[3] & 0x3F, b[2] & 0x3F, b[1] & 0x7F];
                        self.sec = 0;
                        self.sec_at = now + HZ;
                    }
                    0x02 => {
                        self.buf[..4].copy_from_slice(&self.rtc);
                        self.buf[4] = b'R';
                        self.n = 5;
                        self.delay_at = None;
                        self.irq = true;
                    }
                    0x08 => {
                        self.move_irq = self.buf[1] != 0;
                        self.button_irq = v != 0;
                        self.button_pend = false;
                    }
                    0x20 => {
                        self.polling = v != 0;
                        self.poll_at = now + HZ / 40;
                    }
                    _ => {}
                }
            }
            3 => {
                *self = ClkMouse {
                    buttons: self.buttons,
                    rtc: self.rtc,
                    sec: self.sec,
                    sec_at: self.sec_at,
                    ..ClkMouse::default()
                };
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(c: &mut ClkMouse, mut t: u64) -> Vec<u8> {
        let mut v = Vec::new();
        while c.read(2, t) & 1 != 0 {
            v.push(c.read(0, t));
            t += 2 * MS;
            c.run(t);
        }
        v
    }

    #[test]
    fn clock_rolls_over_new_year() {
        let mut c = ClkMouse::default();
        c.set_clock(12, 31, 23, 59, 59, 0);
        c.run(HZ);
        c.write(2, 2, HZ);
        assert!(c.irq);
        assert_eq!(response(&mut c, HZ), [b'R', 0, 0, 1, 1]);
    }

    #[test]
    fn set_clock_then_read() {
        let mut c = ClkMouse::default();
        for b in [1, 0x30, 0x14, 0x20] {
            c.write(0, b, 0);
        }
        c.write(2, 7, 0);
        c.write(2, 2, 0);
        assert_eq!(response(&mut c, 0), [b'R', 0x30, 0x14, 0x20, 7]);
    }

    #[test]
    fn movement_packet() {
        let mut c = ClkMouse::default();
        c.write(0, 8, 0);
        c.write(0, 1, 0);
        c.write(2, 0, 0);
        c.mouse(5, -3, 0);
        c.run(1);
        assert_eq!(response(&mut c, 1), [b'M', 5, 0, 0xFD, 0xFF]);
        assert_eq!(c.read(2, 0), 0x70);
    }
}
