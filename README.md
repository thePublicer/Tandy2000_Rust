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

    cargo run --release

opens the window. If there is no boot ROM in `roms/`, it asks for one. Insert
disks from the Disks menu or the status bar, or drop image files on the window.
Settings, disks and window choices are remembered.

With options it starts just as they say, and remembers nothing:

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

### As a Mac app

    ./packaging/make_app.sh

makes `dist/Tandy 2000.app`, which can be moved to Applications (it needs Python 3
and Apple's command line tools). It asks for the boot ROM the first time. It is
not notarized, so another Mac will warn before opening it.

### In the window

- Ctrl+Alt with P pause, R reset, F full screen, M monitor, S screenshot (to
  Pictures), G mouse, Up/Down volume. On a Mac, Command+V types the clipboard's
  text and Command+Q quits.
- Keys the host does not have (HOLD, BREAK, PRINT and others) are in the Input
  menu. On a Mac, F13, F14 and F15 are PRINT, HOLD and BREAK.
- To use files of your computer, choose "Add files..." in a floppy drive's menu.
  They go on the disk in the drive, or on a new 720 KB disk if it is empty.
- Changes to disks are kept in memory unless "Save changes to the disk files" is
  on in the Disks menu; the program asks before it throws any away. `.IMD` files
  are never written: use "Save as..." for a raw copy.

## Accuracy

What was checked, and where this differs from the FPGA core:
[docs/ACCURACY.md](docs/ACCURACY.md). What is left to do: [docs/todo.md](docs/todo.md).

## Layout

- `crates/i186`: the 80186 and its on-chip peripherals
- `crates/tandy2000`: the machine; no window, sound or files
- `crates/tandy2000-emu`: the `tandy2000` program
- `packaging`: the Mac app and the drawing of its icon

License: GPL-2.0-or-later.
