//! Printer port one-shot and a virtual Centronics printer, ported from
//! `rtl/tandy2k_printer.sv`. The falling edge of the 8255A's PC7 makes a
//! 1.5 us strobe; the printer takes the byte at its end, is busy for 50 us
//! and acknowledges in the last 5 us.

use crate::time::US;

const STROBE: u64 = 3 * US / 2;
const BUSY: u64 = 50 * US;
const ACK: u64 = 5 * US;

#[derive(Clone, Default)]
pub struct Printer {
    pc7_low: bool,
    /// Start of the strobe in progress, until the end of ACK*.
    start: Option<u64>,
    taken: bool,
    acked: bool,
    pub ack_n: bool,
    /// Everything printed and not collected yet.
    pub out: Vec<u8>,
}

impl Printer {
    pub fn reset(&mut self) {
        *self = Printer {
            ack_n: true,
            out: std::mem::take(&mut self.out),
            ..Printer::default()
        };
    }

    pub fn busy(&self) -> bool {
        self.start.is_some()
    }

    pub fn set_pc7(&mut self, level: bool, now: u64) {
        if !level && !self.pc7_low && self.start.is_none() {
            self.start = Some(now);
            self.taken = false;
            self.acked = false;
        }
        self.pc7_low = !level;
    }

    /// `data` is what the data lines carry.
    pub fn run(&mut self, now: u64, data: u8) {
        self.ack_n = true;
        let Some(t) = self.start else { return };
        let t = now - t;
        if t >= STROBE && !self.taken {
            self.taken = true;
            self.out.push(data);
        }
        // One CPU step can be longer than the ACK pulse: always show it.
        if t >= STROBE + BUSY && self.acked {
            self.start = None;
        } else if t >= STROBE + BUSY - ACK {
            self.ack_n = false;
            self.acked = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledge_is_never_skipped() {
        let mut p = Printer::default();
        p.set_pc7(true, 0);
        p.set_pc7(false, 100);
        p.run(200, b'x');
        assert!(p.busy() && p.ack_n && p.out == b"x");
        p.run(100 + 2 * BUSY, 0);
        assert!(!p.ack_n);
        p.run(101 + 2 * BUSY, 0);
        assert!(p.ack_n && !p.busy());
    }
}
