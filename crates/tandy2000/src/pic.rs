//! Intel 8259A, ported from `rtl/i8259a.sv`. The Tandy 2000 has two, on
//! the 80186's INT0 and INT1 in cascade mode.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Init {
    Done,
    Icw2,
    Icw3,
    Icw4,
}

#[derive(Clone)]
pub struct Pic {
    init: Init,
    icw4_needed: bool,
    single: bool,
    level: bool,
    auto_eoi: bool,
    sfnm: bool,
    base: u8,
    pub irr: u8,
    pub isr: u8,
    pub imr: u8,
    ir: u8,
    /// IR with the highest priority.
    prio: u8,
    read_isr: bool,
    poll: bool,
}

impl Default for Pic {
    fn default() -> Self {
        Pic {
            init: Init::Done,
            icw4_needed: false,
            single: true,
            level: false,
            auto_eoi: false,
            sfnm: false,
            base: 0,
            irr: 0,
            isr: 0,
            imr: 0xFF,
            ir: 0,
            prio: 0,
            read_isr: false,
            poll: false,
        }
    }
}

impl Pic {
    /// Highest-priority unmasked request above everything in service.
    fn resolve(&self, req: u8) -> Option<u8> {
        for i in 0..8 {
            let n = (self.prio + i) & 7;
            let in_service = self.isr >> n & 1 != 0;
            if in_service && !self.sfnm {
                return None;
            }
            if (req & !self.imr) >> n & 1 != 0 {
                return Some(n);
            }
            if in_service {
                return None;
            }
        }
        None
    }

    /// Drive the IR0-7 pins.
    pub fn set_ir(&mut self, ir: u8) {
        if self.level {
            self.irr = ir;
        } else {
            self.irr |= ir & !self.ir;
        }
        self.ir = ir;
    }

    /// The INT pin.
    pub fn int(&self) -> bool {
        self.init == Init::Done && self.resolve(self.irr).is_some()
    }

    /// Interrupt acknowledge: returns the vector. An input must stay high
    /// until now; if every request has gone, it is a default IR7 with no
    /// in-service bit.
    pub fn inta(&mut self) -> u8 {
        let live = self.resolve(self.irr & self.ir);
        if self.resolve(self.irr).is_some() {
            if !self.level {
                self.irr &= self.ir | self.imr;
                if let Some(n) = live {
                    self.irr &= !(1 << n);
                }
            }
            if let (Some(n), false) = (live, self.auto_eoi) {
                self.isr |= 1 << n;
            }
        }
        self.base | live.unwrap_or(7)
    }

    pub fn read(&mut self, a0: bool) -> u8 {
        if self.poll {
            self.poll = false;
            let hit = self.resolve(self.irr);
            if let Some(n) = hit {
                if !self.level {
                    self.irr &= !(1 << n);
                }
                if !self.auto_eoi {
                    self.isr |= 1 << n;
                }
            }
            hit.map_or(7, |n| 0x80 | n)
        } else if a0 {
            self.imr
        } else if self.read_isr {
            self.isr
        } else {
            self.irr
        }
    }

    fn highest_isr(&self) -> Option<u8> {
        (0..8)
            .map(|i| (self.prio + i) & 7)
            .find(|&n| self.isr >> n & 1 != 0)
    }

    pub fn write(&mut self, a0: bool, v: u8) {
        if a0 {
            let after3 = if self.icw4_needed {
                Init::Icw4
            } else {
                Init::Done
            };
            match self.init {
                Init::Icw2 => {
                    self.base = v & 0xF8;
                    self.init = if self.single { after3 } else { Init::Icw3 };
                }
                Init::Icw3 => self.init = after3,
                Init::Icw4 => {
                    self.auto_eoi = v & 2 != 0;
                    self.sfnm = v & 0x10 != 0;
                    self.init = Init::Done;
                }
                Init::Done => self.imr = v,
            }
        } else if v & 0x10 != 0 {
            *self = Pic {
                init: Init::Icw2,
                icw4_needed: v & 1 != 0,
                single: v & 2 != 0,
                level: v & 8 != 0,
                imr: 0,
                base: self.base,
                ir: self.ir,
                ..Pic::default()
            };
        } else if v & 8 == 0 {
            let n = v & 7;
            let top = self.highest_isr();
            match v >> 5 {
                1 | 5 => {
                    if let Some(t) = top {
                        self.isr &= !(1 << t);
                    }
                    if v >> 5 == 5 {
                        self.prio = (top.unwrap_or(0) + 1) & 7;
                    }
                }
                3 => self.isr &= !(1 << n),
                6 => self.prio = (n + 1) & 7,
                7 => {
                    self.isr &= !(1 << n);
                    self.prio = (n + 1) & 7;
                }
                _ => {}
            }
        } else {
            if v & 2 != 0 {
                self.read_isr = v & 1 != 0;
            }
            self.poll = v & 4 != 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic() -> Pic {
        let mut p = Pic::default();
        p.write(false, 0x13); // edge, single, ICW4
        p.write(true, 0x40);
        p.write(true, 0x01);
        p
    }

    #[test]
    fn priority_and_eoi() {
        let mut p = pic();
        p.set_ir(0b0001_0100);
        assert!(p.int());
        assert_eq!(p.inta(), 0x42);
        assert!(!p.int(), "IR4 waits behind IR2");
        p.write(false, 0x20);
        assert_eq!(p.inta(), 0x44);
    }

    #[test]
    fn short_pulse_is_a_default_ir7() {
        let mut p = pic();
        p.set_ir(2);
        p.set_ir(0);
        assert!(p.int());
        assert_eq!(p.inta(), 0x47);
        assert_eq!(p.isr, 0);
        assert!(!p.int());
    }

    #[test]
    fn reset_masks_everything() {
        let mut p = Pic::default();
        p.set_ir(0xFF);
        assert!(!p.int());
    }
}
