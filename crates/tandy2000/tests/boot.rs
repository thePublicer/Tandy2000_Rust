//! Boots the real machine. These tests need files from `roms/`, which are
//! not part of the project; without them they pass without testing.

use tandy2000::disk::Disk;
use tandy2000::{Config, Machine};

fn file(name: &str) -> Option<Vec<u8>> {
    let p = format!("{}/../../roms/{name}", env!("CARGO_MANIFEST_DIR"));
    let d = std::fs::read(&p).ok();
    if d.is_none() {
        eprintln!("SKIPPED: no {p}");
    }
    d
}

fn machine(ram_kb: usize) -> Option<Machine> {
    let cfg = Config {
        ram_kb,
        ..Config::default()
    };
    Some(Machine::new(cfg, &file("boot.rom")?).unwrap())
}

/// Is `text` anywhere in memory as screen characters with attributes?
fn on_screen(m: &Machine, text: &str) -> bool {
    m.board
        .ram
        .windows(text.len() * 2)
        .step_by(2)
        .any(|w| w.iter().step_by(2).eq(text.as_bytes()))
}

fn wait(m: &mut Machine, frames: u32, text: &str) {
    for _ in 0..frames {
        m.run_frame();
        if on_screen(m, text) {
            return;
        }
    }
    panic!("'{text}' never came up: {}", m.chip.cpu.state());
}

fn tap(m: &mut Machine, k: u16) {
    m.key(k, true);
    m.run_frame();
    m.run_frame();
    m.key(k, false);
    m.run_frame();
}

#[test]
fn power_on_test_finds_all_memory() {
    // The ROM uses 896 KB but has no text for it, and prints "KK".
    for (kb, text) in [(128, "128K"), (256, "256K"), (640, "640K"), (896, "KK")] {
        let Some(mut m) = machine(kb) else { return };
        wait(&mut m, 600, &format!("Memory Size = {text}"));
    }
}

#[test]
fn dos_boots_and_lists_the_disk() {
    let (Some(mut m), Some(dos)) = (machine(256), file("DOS02112.IMD")) else {
        return;
    };
    m.board.fdc.mount(0, Some(Disk::from_bytes(dos)));
    wait(&mut m, 900, "Enter new date:");
    tap(&mut m, 0x5A);
    wait(&mut m, 200, "Enter new time:");
    tap(&mut m, 0x5A);
    wait(&mut m, 200, "A>");
    for k in [0x23, 0x43, 0x2D, 0x5A] {
        tap(&mut m, k);
    }
    wait(&mut m, 600, "File(s)");
}

#[test]
fn runs_are_deterministic() {
    let run = || {
        let mut m = machine(128)?;
        (0..200).for_each(|_| m.run_frame());
        Some((m.board.now, m.chip.cpu.state(), m.board.video.fb.clone()))
    };
    assert!(run() == run());
}
