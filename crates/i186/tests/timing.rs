//! The CPU speed test of the FPGA core (`sim/tb_cpu.cpp`): each instruction
//! runs many times in a row from RAM without wait states. The time expected
//! is the larger of the data sheet's clocks and what the bus needs (4 clocks
//! per word fetched, read or written).
//!
//! Three expectations differ from the core's, which follows the Tandy
//! Technical Reference: later Intel data sheets give JMP 14 clocks (not 13)
//! and CALL 15 (not 14), and "22-25/29-32" for IMUL by an immediate means a
//! register or memory operand, not a byte or word immediate. PCS wait states
//! also need MPCS written, as on the chip.

use i186::{Bus, ByteSel, I186};

struct Ram {
    mem: Vec<u8>,
    outs: u32,
}

impl Bus for Ram {
    fn mem_read(&mut self, addr: u32, _: ByteSel) -> u16 {
        let a = addr as usize;
        u16::from_le_bytes([self.mem[a], self.mem[a + 1]])
    }
    fn mem_write(&mut self, addr: u32, sel: ByteSel, data: u16) {
        for i in 0..2 {
            if sel & 1 << i != 0 {
                self.mem[addr as usize + i] = data.to_le_bytes()[i];
            }
        }
    }
    fn io_read(&mut self, _: u16, _: ByteSel) -> u16 {
        0xFFFF
    }
    fn io_write(&mut self, port: u16, _: ByteSel, _: u16) {
        self.outs += (port == 0) as u32;
    }
}

/// Name, setup, body, clocks, data bus cycles, starts with a CALL to the
/// RET stub, allowed error.
type Test = (
    &'static str,
    &'static [u8],
    &'static [u8],
    f64,
    u32,
    bool,
    f64,
);

#[rustfmt::skip]
const TESTS: &[Test] = &[
    ("NOP", &[], &[0x90], 3.0, 0, false, 0.05),
    ("MOV reg,reg", &[], &[0x89, 0xC3], 2.0, 0, false, 0.05),
    ("MOV reg,imm16", &[], &[0xB8, 0x34, 0x12], 4.0, 0, false, 0.05),
    ("MOV reg,[bx]", &[], &[0x8B, 0x07], 9.0, 1, false, 0.05),
    ("MOV [bx],reg", &[], &[0x89, 0x07], 12.0, 1, false, 0.05),
    ("MOV ax,[addr]", &[], &[0xA1, 0x00, 0x54], 9.0, 1, false, 0.05),
    ("MOV [addr],ax", &[], &[0xA3, 0x00, 0x54], 8.0, 1, false, 0.05),
    ("MOV word [bx],imm16", &[], &[0xC7, 0x07, 1, 2], 13.0, 1, false, 0.05),
    ("MOV byte [bx],imm8", &[], &[0xC6, 0x07, 1], 12.0, 1, false, 0.05),
    ("MOV reg,[bx+1] odd", &[], &[0x8B, 0x47, 1], 13.0, 2, false, 0.05),
    ("MOV es,ax", &[], &[0x8E, 0xC0], 2.0, 0, false, 0.05),
    ("PUSH reg", &[], &[0x50], 10.0, 1, false, 0.05),
    ("POP reg", &[], &[0x58], 10.0, 1, false, 0.05),
    ("PUSHA + POPA", &[], &[0x60, 0x61], 36.0 + 51.0, 16, false, 0.05),
    ("PUSHF", &[], &[0x9C], 9.0, 1, false, 0.05),
    ("XCHG reg,reg", &[], &[0x87, 0xD1], 4.0, 0, false, 0.05),
    ("XCHG reg,[bx]", &[], &[0x87, 0x07], 17.0, 2, false, 0.05),
    ("IN al,port", &[], &[0xE4, 0x50], 10.0, 1, false, 0.05),
    ("IN al,dx", &[0xBA, 0x50, 0x00], &[0xEC], 8.0, 1, false, 0.05),
    ("XLAT", &[], &[0xD7], 11.0, 1, false, 0.05),
    ("LEA", &[], &[0x8D, 0x47, 4], 6.0, 0, false, 0.05),
    ("LES di,[bx]", &[], &[0xC4, 0x3F], 18.0, 2, false, 0.05),
    ("LAHF", &[], &[0x9F], 2.0, 0, false, 0.05),
    ("SAHF", &[], &[0x9E], 3.0, 0, false, 0.05),
    ("ADD reg,reg", &[], &[0x01, 0xC8], 3.0, 0, false, 0.05),
    ("ADD reg,[bx]", &[], &[0x03, 0x07], 10.0, 1, false, 0.05),
    ("ADD [bx],reg", &[], &[0x01, 0x07], 10.0, 2, false, 0.05),
    ("ADD reg,imm8", &[], &[0x83, 0xC1, 5], 4.0, 0, false, 0.05),
    ("ADD word [bx],imm8", &[], &[0x83, 0x07, 5], 16.0, 2, false, 0.05),
    ("CMP reg,[bx]", &[], &[0x3B, 0x07], 10.0, 1, false, 0.05),
    ("CMP word [bx],imm8", &[], &[0x83, 0x3F, 5], 10.0, 1, false, 0.05),
    ("INC reg", &[], &[0x40], 3.0, 0, false, 0.05),
    ("INC word [bx]", &[], &[0xFF, 0x07], 15.0, 2, false, 0.05),
    ("NEG reg", &[], &[0xF7, 0xD8], 3.0, 0, false, 0.05),
    ("TEST [bx],imm8", &[], &[0xF6, 0x07, 1], 10.0, 1, false, 0.05),
    ("DAA", &[], &[0x27], 4.0, 0, false, 0.05),
    ("AAA", &[], &[0x37], 8.0, 0, false, 0.05),
    ("AAM", &[], &[0xD4, 0x0A], 19.0, 0, false, 0.05),
    ("AAD", &[], &[0xD5, 0x0A], 15.0, 0, false, 0.05),
    ("CBW", &[], &[0x98], 2.0, 0, false, 0.05),
    ("CWD", &[], &[0x99], 4.0, 0, false, 0.05),
    ("MUL byte reg", &[], &[0xF6, 0xE1], 27.0, 0, false, 0.05),
    ("MUL word reg", &[], &[0xF7, 0xE1], 36.0, 0, false, 0.05),
    ("MUL word [bx]", &[], &[0xF7, 0x27], 42.0, 1, false, 0.05),
    ("IMUL word reg", &[], &[0xF7, 0xE9], 35.5, 0, false, 0.05),
    ("IMUL reg,reg,imm8", &[], &[0x6B, 0xC1, 3], 23.5, 0, false, 0.05),
    ("IMUL reg,reg,imm16", &[], &[0x69, 0xC1, 3, 1], 23.5, 0, false, 0.05),
    ("DIV byte reg", &[0xB8, 0x05, 0x00, 0xB9, 0x01, 0x00], &[0xF6, 0xF1], 29.0, 0, false, 0.05),
    ("DIV word reg", &[0x31, 0xD2, 0xB9, 0x01, 0x00], &[0xF7, 0xF1], 38.0, 0, false, 0.05),
    ("IDIV word reg", &[0x31, 0xD2, 0x31, 0xC0, 0xB9, 0x01, 0x00], &[0xF7, 0xF9], 57.0, 0, false, 0.05),
    ("SHL reg,1", &[], &[0xD1, 0xE0], 2.0, 0, false, 0.05),
    ("SHL word [bx],1", &[], &[0xD1, 0x27], 15.0, 2, false, 0.05),
    ("SHL reg,cl (4)", &[0xB9, 4, 0], &[0xD3, 0xE0], 9.0, 0, false, 0.05),
    ("SHL reg,cl (15)", &[0xB9, 15, 0], &[0xD3, 0xE0], 20.0, 0, false, 0.05),
    ("SHR word [bx],cl (4)", &[0xB9, 4, 0], &[0xD3, 0x2F], 21.0, 2, false, 0.05),
    ("SHL reg,imm (8)", &[], &[0xC1, 0xE0, 8], 13.0, 0, false, 0.05),
    ("NOT reg", &[], &[0xF7, 0xD0], 3.0, 0, false, 0.05),
    ("MOVSW", &[], &[0xA5], 14.0, 2, false, 0.05),
    ("CMPSW", &[], &[0xA7], 22.0, 2, false, 0.05),
    ("SCASW", &[], &[0xAF], 15.0, 1, false, 0.05),
    ("LODSW", &[], &[0xAD], 12.0, 1, false, 0.05),
    ("STOSW", &[], &[0xAB], 10.0, 1, false, 0.05),
    ("MOV cx + REP MOVSW 50", &[], &[0xB9, 50, 0, 0xF3, 0xA5], 4.0 + 8.0 + 8.0 * 50.0, 100, false, 0.05),
    ("MOV cx + REP MOVSB 50", &[], &[0xB9, 50, 0, 0xF3, 0xA4], 4.0 + 8.0 + 8.0 * 50.0, 100, false, 0.05),
    ("MOV cx + REP STOSW 50", &[], &[0xB9, 50, 0, 0xF3, 0xAB], 4.0 + 6.0 + 9.0 * 50.0, 50, false, 0.05),
    ("MOV cx + REPE CMPSW 30", &[0xBF, 0, 0x50], &[0xB9, 30, 0, 0xF3, 0xA7], 4.0 + 5.0 + 22.0 * 30.0, 60, false, 0.05),
    ("MOV cx + REPNE SCASB 50", &[0xB0, 0x77], &[0xB9, 50, 0, 0xF2, 0xAE], 4.0 + 5.0 + 15.0 * 50.0, 50, false, 0.05),
    ("MOV cx + REP LODSW 50", &[], &[0xB9, 50, 0, 0xF3, 0xAD], 4.0 + 6.0 + 11.0 * 50.0, 50, false, 0.05),
    ("JMP short", &[], &[0xEB, 0x00], 14.0, 0, false, 0.05),
    ("JMP near", &[], &[0xE9, 0x00, 0x00], 14.0, 0, false, 0.07),
    ("JZ taken", &[0x31, 0xC0], &[0x74, 0x00], 13.0, 0, false, 0.05),
    ("JZ not taken", &[0x40], &[0x74, 0x00], 4.0, 0, false, 0.05),
    ("JCXZ not taken", &[0xB9, 1, 0], &[0xE3, 0x00], 5.0, 0, false, 0.05),
    ("LOOP taken", &[0xB9, 0, 0x40], &[0xE2, 0x00], 16.0, 0, false, 0.05),
    ("MOV cx,1 + LOOP not taken", &[], &[0xB9, 1, 0, 0xE2, 0x00], 4.0 + 6.0, 0, false, 0.05),
    ("CALL + RET", &[], &[0xE8, 0, 0], 15.0 + 16.0, 2, true, 0.07),
    ("CALL FAR + RETF", &[], &[0x9A, 0x01, 0x0F, 0x00, 0x01], 23.0 + 22.0, 4, false, 0.12),
    ("INT 60h + IRET", &[], &[0xCD, 0x60], 47.0 + 28.0, 8, false, 0.05),
    ("ENTER 4,0 + LEAVE", &[], &[0xC8, 4, 0, 0, 0xC9], 15.0 + 8.0, 2, false, 0.05),
    ("CLC", &[], &[0xF8], 2.0, 0, false, 0.05),
    ("CLI", &[], &[0xFA], 2.0, 0, false, 0.05),
    ("ES: MOV ax,[bx]", &[], &[0x26, 0x8B, 0x07], 9.0 + 2.0, 1, false, 0.05),
    ("IN al,port, 2 waits", &[0xBA, 0xA4, 0xFF, 0xB8, 0x3E, 0x00, 0xEF, 0xBA, 0xA8, 0xFF, 0xB8, 0xBE, 0x80, 0xEF], &[0xE4, 0x50], 12.0, 1, false, 0.05),
    ("ADD reg,[bx] in ROM, 3 waits", &[0xBA, 0xA0, 0xFF, 0xB8, 0x3F, 0xE0, 0xEF, 0xB8, 0x00, 0xFA, 0x8E, 0xD8], &[0x03, 0x07], 13.0, 1, false, 0.05),
    ("Copy loop (LODSB STOSB LOOP)", &[0xB9, 0, 0x40], &[0xAC, 0xAA, 0xE2, 0x00], 12.0 + 10.0 + 16.0, 2, false, 0.05),
    ("Add/shift/compare/branch", &[], &[0x03, 0x07, 0xD1, 0xE0, 0x3D, 0, 0x80, 0x89, 0x47, 2, 0xEB, 0], 10.0 + 2.0 + 4.0 + 12.0 + 13.0, 2, false, 0.05),
];

/// RET, RETF and IRET.
const STUB: usize = 0x0F00;
/// The code runs at 0100:0.
const BASE: usize = 0x1000;

/// Clocks for `n` copies of the body, between two OUTs to port 0.
fn run(t: &Test, n: usize) -> f64 {
    let mut code = vec![
        0x31, 0xC0, 0x8E, 0xD8, 0x8E, 0xD0, 0xBC, 0x00, 0x60, // ds = ss = 0, sp = 6000
        0xC7, 0x06, 0x80, 0x01, 0x02, 0x0F, 0xC7, 0x06, 0x82, 0x01, 0x00, 0x01, // INT 60h
        0x8E, 0xC0, 0xBE, 0x00, 0x50, 0xBF, 0x00, 0x58, 0xBB, 0x00, 0x54, 0xBD, 0x00, 0x54, 0xFC,
    ];
    code.extend(t.1);
    if code.len() % 2 != 0 {
        code.push(0x90);
    }
    code.extend([0xE7, 0x00]);
    for _ in 0..n {
        let at = code.len();
        code.extend(t.2);
        if t.5 {
            let rel = (STUB as i32 - (at as i32 + 3)) as u16;
            code[at + 1..at + 3].copy_from_slice(&rel.to_le_bytes());
        }
    }
    code.extend([0xE7, 0x00, 0xEB, 0xFE]);
    assert!(code.len() <= STUB, "{} is too long", t.0);
    let mut bus = Ram {
        mem: vec![0x90; 0x100000],
        outs: 0,
    };
    bus.mem[..BASE].fill(0);
    bus.mem[BASE..][..code.len()].copy_from_slice(&code);
    bus.mem[BASE + STUB..][..3].copy_from_slice(&[0xC3, 0xCB, 0xCF]);
    bus.mem[0xFFFF0..][..5].copy_from_slice(&[0xEA, 0, 0, 0, 1]);
    let mut chip = I186::new();
    chip.reset();
    let mut first = 0;
    for _ in 0..200_000 {
        chip.step(&mut bus);
        match bus.outs {
            1 if first == 0 => first = chip.clocks,
            2 => return (chip.clocks - first) as f64,
            _ => {}
        }
    }
    panic!("{} never ended", t.0);
}

#[test]
fn data_sheet_clocks() {
    let mut failed = 0;
    for t in TESTS {
        let n = if t.2.len() * 48 > 700 || t.3 > 300.0 {
            6
        } else {
            24
        };
        let got = (run(t, 2 * n) - run(t, n)) / n as f64;
        let want = t.3.max(2.0 * t.2.len() as f64 + 4.0 * t.4 as f64);
        let ok = (got - want).abs() <= (want * t.6).max(0.25);
        failed += !ok as u32;
        println!(
            "{:<32} want {want:7.1} got {got:7.1} {:+5.0}% {}",
            t.0,
            (got / want - 1.0) * 100.0,
            if ok { "" } else { "FAIL" }
        );
    }
    assert_eq!(failed, 0, "of {}", TESTS.len());
}
