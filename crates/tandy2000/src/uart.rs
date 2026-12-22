//! Intel 8251A USART (asynchronous modes), ported from
//! `rtl/i8251a_uart.sv`. Bits are clocked by the 8253's channel 1: the
//! transmitter on falling edges, the receiver on rising ones.

#[derive(Clone)]
pub struct Uart {
    expect_mode: bool,
    /// Sync characters still to come after a synchronous mode word.
    sync_left: u8,
    mode: u8,
    cmd: u8,
    pe: bool,
    oe: bool,
    fe: bool,

    tx_buf: Option<u8>,
    /// The buffered character is sent even if TxEN or CTS now goes off.
    tx_commit: bool,
    tx_shift: u8,
    tx_par: bool,
    tx_active: bool,
    tx_bit: u8,
    tx_div: u8,
    pub txd: bool,

    rx_buf: u8,
    rx_rdy: bool,
    rx_shift: u8,
    rx_par: bool,
    rx_active: bool,
    rx_bit: u8,
    rx_div: u8,
    rx_idle_high: bool,
    rx_seen_high: bool,
    brk: u16,

    // Input pins
    pub rxd: bool,
    pub cts_n: bool,
    pub dsr_n: bool,
}

impl Default for Uart {
    fn default() -> Self {
        Uart {
            expect_mode: true,
            sync_left: 0,
            mode: 0x4E,
            cmd: 0,
            pe: false,
            oe: false,
            fe: false,
            tx_buf: None,
            tx_commit: false,
            tx_shift: 0xFF,
            tx_par: false,
            tx_active: false,
            tx_bit: 0,
            tx_div: 0,
            txd: true,
            rx_buf: 0,
            rx_rdy: false,
            rx_shift: 0,
            rx_par: false,
            rx_active: false,
            rx_bit: 0,
            rx_div: 0,
            rx_idle_high: false,
            rx_seen_high: false,
            brk: 0,
            rxd: true,
            cts_n: false,
            dsr_n: false,
        }
    }
}

impl Uart {
    fn is_async(&self) -> bool {
        self.mode & 3 != 0
    }

    /// Clocks per bit, less one.
    fn div(&self) -> u8 {
        match self.mode & 3 {
            1 => 0,
            3 => 63,
            _ => 15,
        }
    }

    fn data_bits(&self) -> u8 {
        5 + (self.mode >> 2 & 3)
    }

    fn parity(&self) -> bool {
        self.mode & 0x10 != 0
    }

    fn odd(&self) -> bool {
        self.mode & 0x20 == 0
    }

    /// Last bit before the stop bit.
    fn last_bit(&self) -> u8 {
        self.data_bits() + self.parity() as u8
    }

    fn stop_div(&self) -> u8 {
        let d = self.div();
        match self.mode >> 6 {
            2 => d + d / 2 + (d & 1),
            3 => d * 2 + 1,
            _ => d,
        }
    }

    fn brk_len(&self) -> u16 {
        ((self.last_bit() + 2) as u16 * 2) * (self.div() as u16 + 1)
    }

    fn brkdet(&self) -> bool {
        self.is_async() && self.brk == self.brk_len()
    }

    fn tx_go(&self) -> bool {
        self.is_async() && self.tx_buf.is_some() && (self.tx_commit || self.tx_en())
    }

    fn tx_en(&self) -> bool {
        self.cmd & 1 != 0 && !self.cts_n
    }

    pub fn dtr_n(&self) -> bool {
        self.cmd & 2 == 0
    }

    pub fn rts_n(&self) -> bool {
        self.cmd & 0x20 == 0
    }

    /// RxRDY or TxRDY: the board ORs the two pins into one interrupt.
    pub fn int(&self) -> bool {
        self.rx_rdy || self.tx_buf.is_none() && self.tx_en()
    }

    /// The transmitter looks at its enables between accesses.
    pub fn settle(&mut self) {
        self.tx_commit = self.tx_go();
        if !self.tx_active {
            self.txd = self.cmd & 8 == 0;
        }
    }

    /// Falling edge of the baud clock.
    pub fn tx_clock(&mut self) {
        self.settle();
        if self.tx_active && self.tx_div != 0 {
            self.tx_div -= 1;
        } else if self.tx_active && self.tx_bit <= self.last_bit() {
            self.tx_div = self.div();
            if self.tx_bit < self.data_bits() {
                self.txd = self.tx_shift & 1 != 0;
                self.tx_par ^= self.txd;
                self.tx_shift = self.tx_shift >> 1 | 0x80;
            } else if self.tx_bit < self.last_bit() {
                self.txd = self.tx_par;
            } else {
                self.txd = true;
                self.tx_div = self.stop_div();
            }
            self.tx_bit += 1;
        } else {
            // Idle, or the end of the stop bit.
            self.tx_active = self.tx_go();
            if self.tx_active {
                self.tx_shift = self.tx_buf.take().unwrap_or(0xFF);
                self.tx_par = self.odd();
                self.tx_commit = false;
                self.tx_bit = 0;
                self.tx_div = self.div();
                self.txd = false;
            }
        }
    }

    /// Rising edge of the baud clock.
    pub fn rx_clock(&mut self) {
        let rxd = self.rxd;
        if rxd {
            self.rx_idle_high = true;
            self.rx_seen_high = true;
            self.brk = 0;
        } else if self.rx_seen_high && !self.brkdet() {
            self.brk += 1;
        }
        if self.cmd & 4 == 0 {
            return;
        }
        let div = self.div();
        if !self.rx_active {
            if self.is_async() && self.rx_idle_high && !rxd {
                self.rx_active = true;
                self.rx_par = self.odd();
                self.rx_shift = 0;
                // Look at the start bit again at its centre; at 1x the
                // next clock is already the first data bit.
                self.rx_bit = (div == 0) as u8;
                self.rx_div = div / 2;
            }
        } else if self.rx_div != 0 {
            self.rx_div -= 1;
        } else {
            self.rx_div = div;
            let bit = self.rx_bit;
            self.rx_bit += 1;
            if bit == 0 {
                if rxd {
                    self.rx_active = false; // Noise
                }
            } else if bit <= self.last_bit() {
                self.rx_par ^= rxd;
                if bit <= self.data_bits() {
                    self.rx_shift = self.rx_shift >> 1 | (rxd as u8) << 7;
                }
            } else {
                self.rx_active = false;
                self.rx_idle_high = rxd;
                self.fe |= !rxd;
                self.pe |= self.parity() && self.rx_par;
                self.oe |= self.rx_rdy;
                self.rx_buf = self.rx_shift >> (8 - self.data_bits());
                self.rx_rdy = true;
            }
        }
    }

    pub fn read(&mut self, a0: bool) -> u8 {
        if !a0 {
            self.rx_rdy = false;
            return self.rx_buf;
        }
        let tx_empty =
            !self.tx_active && !(self.tx_buf.is_some() && (self.tx_commit || self.cmd & 1 != 0));
        (!self.dsr_n as u8) << 7
            | (self.brkdet() as u8) << 6
            | (self.fe as u8) << 5
            | (self.oe as u8) << 4
            | (self.pe as u8) << 3
            | (tx_empty as u8) << 2
            | (self.rx_rdy as u8) << 1
            | self.tx_buf.is_none() as u8
    }

    pub fn write(&mut self, a0: bool, v: u8) {
        self.settle();
        if !a0 {
            self.tx_buf = Some(v);
        } else if self.expect_mode {
            self.mode = v;
            self.expect_mode = false;
            self.sync_left = match v {
                _ if v & 3 != 0 => 0,
                _ if v & 0x80 != 0 => 1,
                _ => 2,
            };
        } else if self.sync_left != 0 {
            self.sync_left -= 1;
        } else if v & 0x40 != 0 {
            // Internal reset
            *self = Uart {
                mode: self.mode,
                rxd: self.rxd,
                cts_n: self.cts_n,
                dsr_n: self.dsr_n,
                rx_buf: self.rx_buf,
                ..Uart::default()
            };
        } else {
            self.cmd = v;
            if v & 0x10 != 0 {
                (self.pe, self.oe, self.fe) = (false, false, false);
            }
            if v & 4 == 0 {
                self.rx_active = false;
                self.rx_rdy = false;
            }
        }
        self.settle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Send `bytes` round a loop in every asynchronous format.
    #[test]
    fn loopback_in_every_format() {
        for mode in 0u8..=255 {
            if mode & 3 == 0 || mode >> 6 == 0 {
                continue;
            }
            let mut u = Uart::default();
            u.write(true, mode);
            u.write(true, 0x05);
            let mask = 0xFFu8 >> (3 - (mode >> 2 & 3));
            for _ in 0..200 {
                u.tx_clock();
                u.rxd = u.txd;
                u.rx_clock();
            }
            for b in [0x55u8, 0x00, 0xFF, 0xA3] {
                u.write(false, b);
                let mut n = 0;
                while !u.rx_rdy {
                    u.tx_clock();
                    u.rxd = u.txd;
                    u.rx_clock();
                    n += 1;
                    assert!(n < 2000, "mode {mode:02X}");
                }
                assert_eq!(u.read(true) & 0x38, 0, "errors in mode {mode:02X}");
                assert_eq!(u.read(false), b & mask, "mode {mode:02X}");
            }
        }
    }

    #[test]
    fn character_survives_txen_going_off() {
        let mut u = Uart::default();
        u.write(true, 0x4D); // 1x, 8N1
        u.write(true, 0x05);
        u.write(false, 0x42);
        u.write(true, 0x04); // as IO.SYS does
        u.tx_clock();
        assert!(!u.txd, "start bit");
    }
}
