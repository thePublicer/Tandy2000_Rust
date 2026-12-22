//! Keyboard, ported from `rtl/tandy2k_kbd.sv`: PS/2 set 2 key events in,
//! Tandy 2000 scan codes out (Technical Reference 7.6). The keyboard's own
//! controller ROM is not dumped, so this imitates its behaviour.

use crate::time::{HZ, MS};
use std::collections::VecDeque;

/// Held keys repeat after 1 s, then every 88 ms (specified as 66 to 111).
const REPEAT_DELAY: u64 = HZ;
const REPEAT: u64 = 88 * MS;

/// A PS/2 set 2 code; `EXT` marks the ones with an E0 prefix.
pub type Key = u16;
pub const EXT: Key = 0x100;

const LSHIFT: Key = 0x12;
const RSHIFT: Key = 0x59;
const CAPS: Key = 0x58;
const NUM: Key = 0x77;
const BACKSLASH: Key = 0x5D;
const GRAVE: Key = 0x0E;
const KP_PLUS: Key = 0x79;
const KP_MINUS: Key = 0x7B;
const KP_STAR: Key = 0x7C;
const KP_SLASH: Key = EXT | 0x4A;
const PAUSE: Key = EXT | 0x77;
const BREAK: Key = EXT | 0x7E;

fn translate(k: Key) -> u8 {
    match k {
        0x175 => 0x29, // Cursor Up
        0x16B => 0x2B, // Cursor Left
        0x172 => 0x4A, // Cursor Down
        0x174 => 0x4E, // Cursor Right
        0x16C => 0x58, // Home
        0x170 => 0x55, // Insert
        0x171 => 0x53, // Delete
        0x17D => 0x49, // PgUp
        0x17A => 0x51, // PgDn
        0x169 => 0x4F, // End
        0x15A => 0x57, // Keypad Enter
        0x14A => 0x35, // Keypad / (as main /)
        0x114 => 0x1D, // Right Ctrl
        0x111 => 0x38, // Right Alt
        0x17C => 0x37, // Print Screen
        0x076 => 0x01, // Esc
        0x016 => 0x02, // 1
        0x01E => 0x03, // 2
        0x026 => 0x04, // 3
        0x025 => 0x05, // 4
        0x02E => 0x06, // 5
        0x036 => 0x07, // 6
        0x03D => 0x08, // 7
        0x03E => 0x09, // 8
        0x046 => 0x0A, // 9
        0x045 => 0x0B, // 0
        0x04E => 0x0C, // -
        0x055 => 0x0D, // =
        0x066 => 0x0E, // Backspace
        0x00D => 0x0F, // Tab
        0x015 => 0x10, // Q
        0x01D => 0x11, // W
        0x024 => 0x12, // E
        0x02D => 0x13, // R
        0x02C => 0x14, // T
        0x035 => 0x15, // Y
        0x03C => 0x16, // U
        0x043 => 0x17, // I
        0x044 => 0x18, // O
        0x04D => 0x19, // P
        0x054 => 0x1A, // [
        0x05B => 0x1B, // ]
        0x05A => 0x1C, // Enter
        0x014 => 0x1D, // Left Ctrl
        0x01C => 0x1E, // A
        0x01B => 0x1F, // S
        0x023 => 0x20, // D
        0x02B => 0x21, // F
        0x034 => 0x22, // G
        0x033 => 0x23, // H
        0x03B => 0x24, // J
        0x042 => 0x25, // K
        0x04B => 0x26, // L
        0x04C => 0x27, // ;
        0x052 => 0x28, // '
        0x012 => 0x2A, // Left Shift
        0x01A => 0x2C, // Z
        0x022 => 0x2D, // X
        0x021 => 0x2E, // C
        0x02A => 0x2F, // V
        0x032 => 0x30, // B
        0x031 => 0x31, // N
        0x03A => 0x32, // M
        0x041 => 0x33, // ,
        0x049 => 0x34, // .
        0x04A => 0x35, // /
        0x059 => 0x36, // Right Shift
        0x07C => 0x09, // Keypad * (as Shift+8)
        0x011 => 0x38, // Left Alt
        0x029 => 0x39, // Space
        0x058 => 0x3A, // Caps Lock
        0x005 => 0x3B, // F1
        0x006 => 0x3C, // F2
        0x004 => 0x3D, // F3
        0x00C => 0x3E, // F4
        0x003 => 0x3F, // F5
        0x00B => 0x40, // F6
        0x083 => 0x41, // F7
        0x00A => 0x42, // F8
        0x001 => 0x43, // F9
        0x009 => 0x44, // F10
        0x077 => 0x45, // NumLock
        0x07E => 0x46, // Hold (ScrollLock)
        0x06C => 0x47, // KP 7
        0x075 => 0x48, // KP 8
        0x07D => 0x49, // KP 9
        0x06B => 0x4B, // KP 4
        0x073 => 0x4C, // KP 5
        0x074 => 0x4D, // KP 6
        0x069 => 0x4F, // KP 1
        0x072 => 0x50, // KP 2
        0x07A => 0x51, // KP 3
        0x070 => 0x52, // KP 0
        0x07B => 0x0C, // KP - (as main -)
        0x079 => 0x0D, // KP + (as Shift+=)
        0x071 => 0x56, // KP .
        0x078 => 0x59, // F11
        0x007 => 0x5A, // F12
        _ => 0,
    }
}

#[derive(Clone, Default)]
pub struct Keyboard {
    enabled: bool,
    fifo: VecDeque<u8>,
    /// Scan code on port B, and the interrupt that announces it.
    pub code: u8,
    pub irq: bool,
    caps_held: bool,
    num_held: bool,
    /// CAPS and NUM LOCK are alternate action keys: one press sends make,
    /// the next break. These are also their lights.
    pub caps: bool,
    pub num: bool,
    lshift: bool,
    rshift: bool,
    /// Codes sent for a held \\ or ` key (0 = not held).
    bsl: u8,
    grv: u8,
    /// The most recent key still down: the one that repeats.
    last: Option<Key>,
    repeat_at: u64,
}

impl Keyboard {
    /// KBEN. Off clears the keyboard's queue.
    pub fn enable(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.fifo.clear();
            self.irq = false;
        }
    }

    /// The CPU read the scan code.
    pub fn clear_irq(&mut self) {
        self.irq = false;
    }

    /// Forget held keys (the window lost focus).
    pub fn stop_repeat(&mut self) {
        self.last = None;
    }

    pub fn run(&mut self, now: u64) {
        if !self.enabled {
            return;
        }
        if let Some(k) = self.last {
            // Only once the CPU has taken the code before, so that repeats
            // never queue up.
            if now >= self.repeat_at
                && self.fifo.is_empty()
                && !self.irq
                && !matches!(
                    k,
                    LSHIFT | RSHIFT | 0x14 | 0x114 | CAPS | NUM | 0x5A | 0x15A
                )
            {
                self.repeat_at = now + REPEAT;
                self.event(k, true);
            }
        }
        if !self.irq {
            if let Some(c) = self.fifo.pop_front() {
                self.code = c;
                self.irq = true;
            }
        }
    }

    /// A key went down or up.
    pub fn key(&mut self, k: Key, press: bool, now: u64) {
        if press && self.last == Some(k) {
            return; // Repeat from the host's keyboard
        }
        if press {
            // PS/2 sends no release for Pause.
            self.last = (k != PAUSE && k != BREAK).then_some(k);
            self.repeat_at = now + REPEAT_DELAY;
        } else if self.last == Some(k) {
            self.last = None;
        }
        self.event(k, press);
    }

    fn event(&mut self, k: Key, press: bool) {
        let shift = self.lshift || self.rshift;
        let accept = self.enabled && self.fifo.len() <= 28;
        let mut code = translate(k);
        let mut brk = !press;
        let (mut symbol, mut calc) = (false, false);
        match k {
            LSHIFT => self.lshift = press,
            RSHIFT => self.rshift = press,
            CAPS | NUM => {
                let (held, on) = if k == CAPS {
                    (&mut self.caps_held, &mut self.caps)
                } else {
                    (&mut self.num_held, &mut self.num)
                };
                if !press || *held {
                    code = 0;
                } else if accept {
                    brk = *on;
                    *on = !*on;
                }
                *held = press;
            }
            BACKSLASH | GRAVE => {
                // These symbols are on the Tandy's keypad: 7 4 2 8.
                symbol = true;
                let (held, plain, shifted) = if k == BACKSLASH {
                    (&mut self.bsl, 0x47, 0x4B)
                } else {
                    (&mut self.grv, 0x50, 0x48)
                };
                code = match *held {
                    0 if shift => shifted,
                    0 => plain,
                    c => c,
                };
                *held = if press { code } else { 0 };
            }
            KP_PLUS | KP_MINUS | KP_STAR | KP_SLASH => calc = true,
            _ => {}
        }
        if !accept {
            return;
        }
        if k == PAUSE || k == BREAK {
            if press {
                self.fifo.extend([0x54, 0xD4]);
            }
        } else if symbol && press && self.num != shift {
            // The keypad would give a digit: flip NUM LOCK around the key.
            let n = (self.num as u8) << 7;
            self.fifo.extend([0x45 | n, code, 0x45 | n ^ 0x80]);
        } else if calc && press && shift != (k == KP_PLUS || k == KP_STAR) {
            // Only + and * need SHIFT on the main keys.
            let (before, after) = match (shift, self.lshift) {
                (false, _) => (0x2A, 0xAA),
                (true, true) => (0xAA, 0x2A),
                (true, false) => (0xB6, 0x36),
            };
            self.fifo.extend([before, code, after]);
        } else if code != 0 {
            self.fifo.push_back(code | (brk as u8) << 7);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(k: &mut Keyboard, now: u64) -> Vec<u8> {
        let mut v = Vec::new();
        loop {
            k.run(now);
            if !k.irq {
                return v;
            }
            v.push(k.code);
            k.clear_irq();
        }
    }

    fn kbd() -> Keyboard {
        let mut k = Keyboard::default();
        k.enable(true);
        k
    }

    #[test]
    fn make_break_and_locks() {
        let mut k = kbd();
        k.key(0x1C, true, 0);
        k.key(0x1C, false, 0);
        assert_eq!(drain(&mut k, 0), [0x1E, 0x9E]);
        for want in [0x3A, 0xBA] {
            k.key(CAPS, true, 0);
            k.key(CAPS, false, 0);
            assert_eq!(drain(&mut k, 0), [want]);
        }
    }

    #[test]
    fn repeats_after_a_second() {
        let mut k = kbd();
        k.key(0x1C, true, 0);
        let mut n = 0;
        for ms in 0..2000 {
            n += drain(&mut k, ms * MS).len();
        }
        assert_eq!(n, 1 + 12);
    }

    #[test]
    fn symbols_flip_num_lock_and_shift() {
        let mut k = kbd();
        k.key(NUM, true, 0);
        k.key(NUM, false, 0);
        drain(&mut k, 0);
        k.key(BACKSLASH, true, 0);
        k.key(BACKSLASH, false, 0);
        assert_eq!(drain(&mut k, 0), [0xC5, 0x47, 0x45, 0xC7]);
        k.key(KP_STAR, true, 0);
        assert_eq!(drain(&mut k, 0), [0x2A, 0x09, 0xAA]);
    }
}
