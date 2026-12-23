//! Intel 8253 timer, ported from `rtl/i8253_pit.sv`.
//!
//! Channel 0 (1 MHz) drives the speaker, channel 1 (2 MHz) is the serial
//! baud clock, channel 2 (2 MHz) the DRAM refresh request.

#[derive(Clone)]
struct Ch {
    cnt: u16,
    reload: u16,
    /// Low byte of a two-byte count whose high byte is still to come.
    lo: u8,
    latch: Option<u16>,
    rw: u8,
    mode: u8,
    bcd: bool,
    rd_hi: bool,
    wr_hi: bool,
    loaded: bool,
    running: bool,
    gate: bool,
    /// The gate rose since the last clock.
    rise: bool,
    /// Mode 3 with an odd count: one more clock in the high half.
    odd: bool,
    out: bool,
}

fn dec(v: u16, bcd: bool) -> u16 {
    if !bcd {
        return v.wrapping_sub(1);
    }
    let mut v = v;
    for d in [0, 4, 8, 12] {
        if v >> d & 0xF != 0 {
            return v - (1 << d);
        }
        v |= 9 << d;
    }
    v
}

impl Ch {
    fn new() -> Self {
        Ch {
            cnt: 0,
            reload: 0,
            lo: 0,
            latch: None,
            rw: 3,
            mode: 0,
            bcd: false,
            rd_hi: false,
            wr_hi: false,
            loaded: false,
            running: false,
            gate: false,
            rise: false,
            odd: false,
            out: true,
        }
    }

    fn set_gate(&mut self, g: bool) {
        if g && !self.gate {
            self.rise = true;
        } else if !g {
            self.rise = false;
            if self.mode & 2 != 0 {
                self.out = true;
            }
        }
        self.gate = g;
    }

    fn clock(&mut self) {
        let rise = std::mem::take(&mut self.rise);
        if !self.loaded {
            return;
        }
        match self.mode & 3 {
            0 => {
                if self.running && self.gate {
                    self.cnt = dec(self.cnt, self.bcd);
                    if self.cnt == 0 {
                        self.out = true;
                    }
                }
            }
            1 => {
                if rise {
                    self.cnt = self.reload;
                    self.out = false;
                    self.running = true;
                } else if self.running {
                    self.cnt = dec(self.cnt, self.bcd);
                    if self.cnt == 0 {
                        self.out = true;
                    }
                }
            }
            2 => {
                if rise {
                    self.cnt = self.reload;
                    self.out = true;
                    self.running = true;
                } else if self.gate && self.running {
                    if self.cnt == 1 {
                        self.cnt = self.reload;
                        self.out = true;
                    } else {
                        self.cnt = dec(self.cnt, self.bcd);
                        if self.cnt == 1 {
                            self.out = false;
                        }
                    }
                }
            }
            _ => {
                if rise {
                    self.cnt = self.reload & !1;
                    self.odd = self.reload & 1 != 0;
                    self.out = true;
                    self.running = true;
                } else if self.gate && self.running {
                    if self.odd {
                        self.odd = false;
                    } else if self.cnt == 1 || self.cnt == 2 {
                        // The extra clock belongs to the high half.
                        self.odd = self.reload & 1 != 0 && !self.out;
                        self.out = !self.out;
                        self.cnt = self.reload & !1;
                    } else {
                        self.cnt = dec(dec(self.cnt, self.bcd), self.bcd);
                    }
                }
            }
        }
    }

    fn load(&mut self, v: u8) {
        let m0 = self.mode & 3 == 0;
        let full = match self.rw {
            1 => v as u16,
            2 => (v as u16) << 8,
            _ if !self.wr_hi => {
                self.lo = v;
                self.wr_hi = true;
                if m0 {
                    self.running = false;
                    self.out = false;
                }
                return;
            }
            _ => {
                self.wr_hi = false;
                self.lo as u16 | (v as u16) << 8
            }
        };
        self.reload = full;
        self.loaded = true;
        // While counting, modes 1 to 3 finish what they are at: the one-shot,
        // the period or the half-cycle. Then they take the new count.
        if m0 || !self.running {
            self.cnt = full;
            self.running = self.mode & 3 != 1;
        }
        if m0 {
            self.out = false;
        }
    }

    fn read(&mut self) -> u8 {
        let v = self.latch.unwrap_or(self.cnt);
        match self.rw {
            1 => {
                self.latch = None;
                v as u8
            }
            2 => {
                self.latch = None;
                (v >> 8) as u8
            }
            _ => {
                self.rd_hi = !self.rd_hi;
                if self.rd_hi {
                    v as u8
                } else {
                    self.latch = None;
                    (v >> 8) as u8
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct Pit {
    ch: [Ch; 3],
}

impl Default for Pit {
    fn default() -> Self {
        Pit {
            ch: [Ch::new(), Ch::new(), Ch::new()],
        }
    }
}

impl Pit {
    pub fn set_gate(&mut self, c: usize, g: bool) {
        self.ch[c].set_gate(g);
    }

    pub fn clock(&mut self, c: usize) {
        self.ch[c].clock();
    }

    pub fn out(&self, c: usize) -> bool {
        self.ch[c].out
    }

    pub fn read(&mut self, a: u8) -> u8 {
        match a & 3 {
            3 => 0xFF,
            c => self.ch[c as usize].read(),
        }
    }

    pub fn write(&mut self, a: u8, v: u8) {
        if a & 3 != 3 {
            return self.ch[(a & 3) as usize].load(v);
        }
        let Some(c) = self.ch.get_mut((v >> 6) as usize) else {
            return;
        };
        if v & 0x30 == 0 {
            if c.latch.is_none() {
                c.latch = Some(c.cnt);
                c.rd_hi = false;
            }
            return;
        }
        *c = Ch {
            rw: v >> 4 & 3,
            mode: v >> 1 & 7,
            bcd: v & 1 != 0,
            out: v >> 1 & 7 != 0,
            cnt: c.cnt,
            reload: c.reload,
            gate: c.gate,
            rise: c.rise,
            ..Ch::new()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_wave_with_an_odd_count() {
        let mut p = Pit::default();
        p.set_gate(1, true);
        p.clock(1);
        p.write(3, 0x76); // channel 1, LSB+MSB, mode 3
        p.write(1, 13);
        p.write(1, 0);
        let mut s = Vec::new();
        for _ in 0..130 {
            p.clock(1);
            s.push(p.out(1));
        }
        let rises: Vec<_> = (1..s.len()).filter(|&i| s[i] && !s[i - 1]).collect();
        assert!(rises.windows(2).all(|w| w[1] - w[0] == 13), "{rises:?}");
        let high = s[rises[0]..rises[1]].iter().filter(|&&b| b).count();
        assert_eq!(high, 7);
    }

    /// Channel 0 after a control word, with the gate on.
    fn channel(control: u8, count: u16) -> Pit {
        let mut p = Pit::default();
        p.set_gate(0, true);
        p.clock(0);
        p.write(3, control);
        write(&mut p, count);
        p
    }

    fn write(p: &mut Pit, count: u16) {
        let [lo, hi] = count.to_le_bytes();
        p.write(0, lo);
        p.write(0, hi);
    }

    fn run(p: &mut Pit, clocks: usize) -> Vec<bool> {
        let mut v = Vec::new();
        for _ in 0..clocks {
            p.clock(0);
            v.push(p.out(0));
        }
        v
    }

    /// Lengths of the runs of equal levels, without the last one.
    fn runs(s: &[bool]) -> Vec<usize> {
        let mut v: Vec<_> = s.chunk_by(|a, b| a == b).map(|c| c.len()).collect();
        v.pop();
        v
    }

    #[test]
    fn same_count_again_changes_nothing() {
        for control in [0x34, 0x36] {
            for count in [20, 21] {
                let want = run(&mut channel(control, count), 400);
                let mut p = channel(control, count);
                let mut got = Vec::new();
                while got.len() < 400 {
                    got.extend(run(&mut p, 1));
                    if got.len() % 7 == 0 {
                        write(&mut p, count);
                    }
                }
                assert_eq!(got, want, "control {control:#x}, count {count}");
            }
        }
    }

    #[test]
    fn new_count_waits_for_the_end_of_the_half_cycle() {
        let mut p = channel(0x36, 20);
        let mut s = run(&mut p, 23); // 3 clocks into a high half
        write(&mut p, 8);
        s.extend(run(&mut p, 24));
        assert_eq!(runs(&s)[1..], [10, 10, 4, 4, 4, 4]);
    }

    #[test]
    fn new_count_waits_for_the_end_of_the_period() {
        let mut p = channel(0x34, 20);
        let mut s = run(&mut p, 23);
        write(&mut p, 8);
        s.extend(run(&mut p, 32));
        assert_eq!(runs(&s)[1..], [1, 19, 1, 7, 1, 7]);
    }

    #[test]
    fn half_a_count_is_not_used() {
        let mut p = channel(0x36, 0x0114);
        run(&mut p, 5);
        p.write(0, 2);
        let s = run(&mut p, 1000);
        assert!(runs(&s)[1..].iter().all(|&n| n == 0x8A));
    }

    #[test]
    fn gate_and_control_word_load_a_count_at_once() {
        let mut p = channel(0x36, 1000);
        run(&mut p, 10);
        write(&mut p, 8);
        p.set_gate(0, false);
        p.set_gate(0, true);
        assert_eq!(runs(&run(&mut p, 18))[1..], [4, 4, 4]);

        let mut p = channel(0x36, 1000);
        run(&mut p, 10);
        p.write(3, 0x36);
        write(&mut p, 8);
        assert_eq!(runs(&run(&mut p, 18))[1..], [4, 4, 4]);
    }

    #[test]
    fn new_count_does_not_change_a_one_shot() {
        let mut p = channel(0x32, 10);
        p.set_gate(0, false);
        p.set_gate(0, true);
        let mut s = run(&mut p, 4);
        write(&mut p, 5);
        s.extend(run(&mut p, 20));
        assert_eq!(runs(&s), [10]);
        p.set_gate(0, false);
        p.set_gate(0, true);
        assert_eq!(runs(&run(&mut p, 20)), [5]);
    }

    #[test]
    fn bcd_borrows() {
        assert_eq!(dec(0x1000, true), 0x0999);
        assert_eq!(dec(0, true), 0x9999);
    }
}
