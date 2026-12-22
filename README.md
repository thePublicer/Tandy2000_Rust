# Tandy 2000 emulator

An accuracy-focused emulator of the Tandy 2000 and 2000HD in Rust, ported from
the [T2000_MiSTer](https://github.com/thePublicer/T2000_MiSTer) FPGA core.

Emulated: 80186 at 8 MHz with instruction, prefetch, wait state, DMA, refresh
and video fetch timing; both 8259As, 8253, 8255, 8251A; 8272 floppy controller
with real drive speed as an option; WD1010 hard disk controller; CRT 9007 text
and the Hi-Res graphics board; keyboard, clock/mouse board, printer, speaker.

## Setup

1. Rust (rustup picks the version in `rust-toolchain.toml`).
2. The boot ROM and your disks in `roms/`; see [roms/README.md](roms/README.md).
   They are copyrighted and not included.

## Run

    cargo run --release -- --fdd0 roms/DOS02112.IMD

`--help` lists all options. DOS asks for the date and time first: press Enter
twice.

- **Flight Simulator** is not a boot disk. Boot DOS, change the disk in drive A,
  then type `fs`. Without a window:
  `--fdd0 roms/DOS02112.IMD --swap-fdd0 950:roms/MSFST2K.IMD --type '700:\n\p30\n' --type '1000:fs\n'`
- **Lumena** and the **diagnostics** run from drive B (`--fdd1`) with DOS in A.
- **Hard disk**: make a blank image (`head -c 5326848 /dev/zero > c.img`), start
  with `--hdd c.img --write`, and run `HFORMAT C:/S/B/P` (2 heads, 306
  cylinders for this size). Without `--write`, changes are thrown away.

Window keys: Ctrl+Alt with S screenshot, M monitor, F floppy speed, R reset,
G mouse, Up/Down volume, Q quit.

## Accuracy

What was checked, and where this differs from the FPGA core:
[docs/ACCURACY.md](docs/ACCURACY.md). What is left to do: [docs/todo.md](docs/todo.md).

## Layout

- `crates/i186`: the 80186 and its on-chip peripherals
- `crates/tandy2000`: the machine; no window, sound or files
- `crates/tandy2000-emu`: the `tandy2000` program

License: GPL-2.0-or-later.
