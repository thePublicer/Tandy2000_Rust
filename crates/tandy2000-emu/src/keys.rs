//! Key names for `--keys` and `--type`: PS/2 set 2 codes, as the core's
//! simulator names them.

use tandy2000::kbd::{Key, EXT};

const SHIFT: Key = 0x12;

/// Code of a character, and whether it needs SHIFT.
fn character(c: char) -> Option<(Key, bool)> {
    const LETTERS: [u8; 26] = [
        0x1C, 0x32, 0x21, 0x23, 0x24, 0x2B, 0x34, 0x33, 0x43, 0x3B, 0x42, 0x4B, 0x3A, 0x31, 0x44,
        0x4D, 0x15, 0x2D, 0x1B, 0x2C, 0x3C, 0x2A, 0x1D, 0x22, 0x35, 0x1A,
    ];
    if c.is_ascii_alphabetic() {
        let i = c.to_ascii_lowercase() as usize - 'a' as usize;
        return Some((LETTERS[i] as Key, c.is_ascii_uppercase()));
    }
    // Code, plain, shifted.
    const OTHERS: [(u8, char, char); 21] = [
        (0x16, '1', '!'),
        (0x1E, '2', '@'),
        (0x26, '3', '#'),
        (0x25, '4', '$'),
        (0x2E, '5', '%'),
        (0x36, '6', '^'),
        (0x3D, '7', '&'),
        (0x3E, '8', '*'),
        (0x46, '9', '('),
        (0x45, '0', ')'),
        (0x4E, '-', '_'),
        (0x55, '=', '+'),
        (0x54, '[', '{'),
        (0x5B, ']', '}'),
        (0x4C, ';', ':'),
        (0x52, '\'', '"'),
        (0x41, ',', '<'),
        (0x49, '.', '>'),
        (0x4A, '/', '?'),
        (0x5D, '\\', '|'),
        (0x0E, '`', '~'),
    ];
    match c {
        ' ' => return Some((0x29, false)),
        '\n' => return Some((0x5A, false)),
        '\t' => return Some((0x0D, false)),
        _ => {}
    }
    OTHERS
        .iter()
        .find(|o| o.1 == c || o.2 == c)
        .map(|o| (o.0 as Key, o.2 == c))
}

fn token(t: &str) -> Option<(Key, bool)> {
    let mut chars = t.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return character(c.to_ascii_lowercase());
    }
    let k = match t.to_ascii_lowercase().as_str() {
        "space" => 0x29,
        "enter" | "ret" => 0x5A,
        "esc" => 0x76,
        "tab" => 0x0D,
        "bksp" | "bs" => 0x66,
        "comma" => 0x41,
        "period" => 0x49,
        "slash" => 0x4A,
        "semi" => 0x4C,
        "colon" => return Some((0x4C, true)),
        "caps" => 0x58,
        "numlock" => 0x77,
        "ctrl" => 0x14,
        "alt" => 0x11,
        "shift" => SHIFT,
        "rshift" => 0x59,
        "hold" => 0x7E,
        "print" => EXT | 0x7C,
        "kpplus" => 0x79,
        "kpminus" => 0x7B,
        "kpstar" => 0x7C,
        "kpslash" => EXT | 0x4A,
        "kpenter" => EXT | 0x5A,
        "kpdot" => 0x71,
        "kp0" => 0x70,
        "kp1" => 0x69,
        "kp2" => 0x72,
        "kp3" => 0x7A,
        "kp4" => 0x6B,
        "kp5" => 0x73,
        "kp6" => 0x74,
        "kp7" => 0x6C,
        "kp8" => 0x75,
        "kp9" => 0x7D,
        "break" => EXT | 0x77,
        "up" => EXT | 0x75,
        "down" => EXT | 0x72,
        "left" => EXT | 0x6B,
        "right" => EXT | 0x74,
        "home" => EXT | 0x6C,
        "end" => EXT | 0x69,
        "ins" => EXT | 0x70,
        "del" => EXT | 0x71,
        "pgup" => EXT | 0x7D,
        "pgdn" => EXT | 0x7A,
        "f1" => 0x05,
        "f2" => 0x06,
        "f3" => 0x04,
        "f4" => 0x0C,
        "f5" => 0x03,
        "f6" => 0x0B,
        "f7" => 0x83,
        "f8" => 0x0A,
        "f9" => 0x01,
        "f10" => 0x09,
        "f11" => 0x78,
        "f12" => 0x07,
        _ => return None,
    };
    Some((k, false))
}

/// A key going down or up at the start of a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub frame: u64,
    pub key: Key,
    pub press: bool,
}

fn stroke(out: &mut Vec<Event>, frame: u64, hold: u64, key: Key, shift: bool) {
    let mut add = |frame, key, press| out.push(Event { frame, key, press });
    if shift {
        add(frame, SHIFT, true);
    }
    add(frame, key, true);
    add(frame + hold, key, false);
    if shift {
        add(frame + hold, SHIFT, false);
    }
}

/// `<frame>:<key>,...`; `+key` presses only, `-key` releases only.
pub fn script(spec: &str) -> Result<Vec<Event>, String> {
    let mut out = Vec::new();
    for item in spec.split(',').filter(|i| !i.is_empty()) {
        let bad = || format!("bad key '{item}' (expected <frame>:<key>)");
        let (frame, t) = item.split_once(':').ok_or_else(bad)?;
        let frame = frame.parse().map_err(|_| bad())?;
        let only = (t.len() > 1).then(|| t.chars().next()).flatten();
        match only {
            Some(c @ ('+' | '-')) => {
                let (key, _) = token(&t[1..]).ok_or_else(bad)?;
                out.push(Event {
                    frame,
                    key,
                    press: c == '+',
                });
            }
            _ => {
                let (key, shift) = token(t).ok_or_else(bad)?;
                stroke(&mut out, frame, 1, key, shift);
            }
        }
    }
    out.sort_by_key(|e| e.frame);
    Ok(out)
}

/// Type `text` from `frame` on. `\n` is ENTER, `\pN` waits N frames, and
/// `\<name>` presses a named key.
pub fn typed(frame: u64, text: &str) -> Result<Vec<Event>, String> {
    let mut out = Vec::new();
    let mut at = frame;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let (key, shift) = if c != '\\' {
            character(c).ok_or_else(|| format!("cannot type '{c}'"))?
        } else if let Some(r) = rest.strip_prefix('\\') {
            rest = r;
            (0x5D, false)
        } else if let Some(r) = rest.strip_prefix('n') {
            rest = r;
            (0x5A, false)
        } else if let Some(r) = rest.strip_prefix('p') {
            let n = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
            at += r[..n].parse::<u64>().map_err(|_| "bad \\p in --type")?;
            rest = &r[n..];
            continue;
        } else if let Some((name, r)) = rest.strip_prefix('<').and_then(|r| r.split_once('>')) {
            rest = r;
            token(name).ok_or_else(|| format!("unknown key '{name}'"))?
        } else {
            return Err("bad escape in --type".into());
        };
        stroke(&mut out, at, 2, key, shift);
        at += 5;
    }
    Ok(out)
}

/// Type pasted text from `frame` on. Also returns how many characters the
/// keyboard does not have.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub fn paste(frame: u64, text: &str) -> (Vec<Event>, usize) {
    let (mut out, mut at, mut skipped) = (Vec::new(), frame, 0);
    for c in text.replace("\r\n", "\n").chars() {
        let key = match c {
            '\n' | '\r' => Some((0x5A, false)),
            '\t' => Some((0x0D, false)),
            '\\' => Some((0x5D, false)),
            c => character(c),
        };
        match key {
            Some((k, shift)) => {
                stroke(&mut out, at, 2, k, shift);
                at += 5;
            }
            None => skipped += 1,
        }
    }
    (out, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts() {
        let e = script("10:a,5:+ctrl,20:colon").unwrap();
        assert_eq!(e[0].key, 0x14);
        assert_eq!((e[1].key, e[1].press, e[2].frame), (0x1C, true, 11));
        assert_eq!(e.len(), 7);
        assert!(script("x").is_err());
        let t = typed(0, "a\\p100B\\<f1>\\n").unwrap();
        assert_eq!(t[2].frame, 105);
        assert_eq!(t[2].key, SHIFT);
        assert_eq!(t.last().unwrap().key, 0x5A);
    }

    #[test]
    fn pasted_text() {
        let (e, skipped) = paste(10, "a\\\r\nB€");
        let down: Vec<_> = e.iter().filter(|e| e.press).map(|e| e.key).collect();
        assert_eq!(down, [0x1C, 0x5D, 0x5A, SHIFT, 0x32]);
        assert_eq!((e[0].frame, skipped), (10, 1));
    }
}
