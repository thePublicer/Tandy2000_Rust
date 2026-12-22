//! Intel 8255A, ported from `rtl/i8255a_ppi.sv`: port A is the printer
//! (mode 0, or the output handshake of modes 1 and 2), port B a muxed
//! input, port C control lines.

#[derive(Clone)]
pub struct Ppi {
    pub pa: u8,
    pb: u8,
    pc: u8,
    ctrl: u8,
    obf_n: bool,
    inte_out: bool,
    inte_in: bool,
    /// ACK* from the printer (PC6).
    ack_n: bool,
}

impl Default for Ppi {
    fn default() -> Self {
        Ppi {
            pa: 0,
            pb: 0,
            pc: 0,
            ctrl: 0x9B,
            obf_n: true,
            inte_out: false,
            inte_in: false,
            ack_n: true,
        }
    }
}

impl Ppi {
    fn mode2(&self) -> bool {
        self.ctrl & 0x40 != 0
    }

    fn mode1(&self) -> bool {
        self.ctrl & 0x60 == 0x20
    }

    /// Output handshake on port A.
    fn hs_out(&self) -> bool {
        self.mode2() || self.mode1() && self.ctrl & 0x10 == 0
    }

    fn hs_in(&self) -> bool {
        self.mode2() || self.mode1() && self.ctrl & 0x10 != 0
    }

    fn intr(&self) -> bool {
        self.hs_out() && self.obf_n && self.ack_n && self.inte_out
    }

    pub fn set_ack(&mut self, ack_n: bool) {
        self.ack_n = ack_n;
        if !ack_n {
            self.obf_n = true;
        }
    }

    /// Port C pins.
    pub fn pc_out(&self) -> u8 {
        let mut v = self.pc;
        if self.ctrl & 8 != 0 {
            v |= 0xF0;
        }
        if self.hs_out() {
            v = v & 0x7F | (self.obf_n as u8) << 7;
        }
        if self.hs_in() {
            v &= !0x20;
        }
        if self.hs_out() || self.hs_in() {
            v = v & !8 | (self.intr() as u8) << 3;
        }
        v
    }

    pub fn read(&self, a: u8, pb_in: u8) -> u8 {
        match a & 3 {
            0 if self.ctrl & 0x10 != 0 || self.mode2() => 0,
            0 => self.pa,
            1 if self.ctrl & 2 != 0 => pb_in,
            1 => self.pb,
            2 => {
                let mut v = self.pc;
                if self.ctrl & 8 != 0 {
                    v = v & 0x0F | (self.ack_n as u8) << 6;
                }
                if self.ctrl & 1 != 0 {
                    v &= 0xF0;
                }
                if self.hs_out() {
                    v = v & 0x3F | (self.obf_n as u8) << 7 | (self.inte_out as u8) << 6;
                }
                if self.hs_in() {
                    v = v & 0xCF | (self.inte_in as u8) << 4;
                }
                if self.hs_out() || self.hs_in() {
                    v = v & !8 | (self.intr() as u8) << 3;
                }
                v
            }
            _ => self.ctrl,
        }
    }

    pub fn write(&mut self, a: u8, v: u8) {
        match a & 3 {
            0 => {
                self.pa = v;
                if self.hs_out() {
                    self.obf_n = false;
                }
            }
            1 => self.pb = v,
            2 => self.pc = v,
            _ if v & 0x80 != 0 => {
                *self = Ppi {
                    ctrl: v,
                    ack_n: self.ack_n,
                    ..Ppi::default()
                }
            }
            _ => {
                let (bit, on) = (v >> 1 & 7, v & 1 != 0);
                if self.hs_out() && bit == 6 {
                    self.inte_out = on;
                } else if self.hs_in() && bit == 4 {
                    self.inte_in = on;
                } else {
                    self.pc = self.pc & !(1 << bit) | (on as u8) << bit;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode1_output_handshake() {
        let mut p = Ppi::default();
        p.write(3, 0xA2); // group A mode 1 output, port B input
        p.write(3, 0x0D); // INTE A
        assert_eq!(p.pc_out() & 0x88, 0x88);
        p.write(0, 0x41);
        assert_eq!(p.pc_out() & 0x88, 0, "OBF* and INTR drop");
        p.set_ack(false);
        assert_eq!(p.pc_out() & 0x88, 0x80);
        p.set_ack(true);
        assert_eq!(p.pc_out() & 0x88, 0x88);
    }

    #[test]
    fn bit_set_reset() {
        let mut p = Ppi::default();
        p.write(3, 0x82);
        p.write(3, 0x03);
        assert_eq!(p.pc_out(), 2);
        assert_eq!(p.read(1, 0x55), 0x55);
    }
}
