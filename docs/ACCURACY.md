# Accuracy

The reference is the T2000_MiSTer FPGA core. Neither it nor this emulator has
been compared with a real Tandy 2000.

## Checked against the core

Its simulator ran the same ROM and disks, with CPU and floppies at real speed:

- DOS 2.11.02 boot: all 225 floppy commands equal, in the same order.
- Flight Simulator and Lumena disks, cold booted at 256 KB (neither starts that
  way): all 28 and 67 logged commands equal.
- 19 pictures from the DOS boot and the demo disk: 15 equal in every pixel. The
  other four were taken while text was being printed or scrolled, which happens
  at a slightly different time here (see below).
- Instruction times: the core's 86 timing cases (`crates/i186/tests/timing.rs`),
  with the exceptions listed there.

## Checked by running software

Without a window, with MS-DOS 2.11.02:

- Floppies at real speed: `FORMAT B:/S`, then `COPY *.*`. All 34 files equal,
  byte for byte.
- Hard disks: `HFORMAT /S/B/P` of 5, 10 and 20 MB, and of a 5 MB drive D next to
  a 10 MB drive C. Files copied to the 10 and 20 MB disks and to D are equal, and
  the 5 and 20 MB disks boot. `DIR >PRN`.
- `CLOCKSET` and `CLOCKGET` keep the date and time. `MOUSE.SYS` reports movement
  and the left button.
- Flight Simulator 2.12 to the runway view, with sound; with `MOUSE.SYS` loaded
  its pointer follows the mouse.
- BASIC: `LINE`, `CIRCLE`, `PAINT`, `DRAW`, `GET`, `PUT` and `POINT` in `SCREEN`
  1 to 4.
- `MOUSE.EXE`: clock, button and movement, with the same counts as the core.
- `HDDIAG` on a 10 MB disk: task registers, format, and sequential, slew and
  random reads and writes, 0 errors. Only the format covered the whole disk.
- `DIAG2000` at 256 KB:
  - Keyboard (every key), keyboard and floppy interrupts, 8259 and 8253 ports,
    beeper, printer.
  - Floppy: one whole pass of format, write and read, 0 errors.
  - Memory: 7 passes of the data test, and part of a pass of the long and short
    address tests (a whole one takes hours), 0 errors.
  - RS-232 polling: 300 to 9600 baud. Interrupt mode stops with `DSR line is not
    ready`, as on the core: the program turns DTR off, then checks DSR, which the
    plug connects to it.

Not tried: real-speed hard disk use, and Windows, DeskMate and Lotus 1-2-3.

## Known timing difference

Boot reaches the first floppy command at 3.97 s, against 3.42 s in the core.
Nearly all of it comes from jumps to odd addresses. The 80186 fetches words, so
such a jump gets one useful byte and must wait for a second fetch, four clocks
plus the ROM's three wait states. The core hands over a word when its bus cycle
starts, so there it costs nothing. The ROM's delay loops are such jumps. With
the wait removed, this emulator is 43 ms early instead of 541 ms late. With
real-speed floppies the gap later moves in steps of up to a disk turn.

## Other deliberate differences

- DMA takes at least 8 clocks a transfer and overlaps with instructions that do
  not need the bus.
- `JMP`, `CALL` and `IMUL` use the clocks of Intel's later data sheets.
- Chip-select wait states for I/O apply once the program has set up MPCS.
- A screen fetch holds up the CPU only if it needs the bus.
- Writing or formatting 1024-byte sectors stores the whole sector; the core
  stores 512 bytes.
- 8253: a count written while a channel is counting waits for the end of the
  one-shot (mode 1), period (mode 2) or half-cycle (mode 3), and only when both
  bytes are written, as Intel's 8254 data sheet says. The core starts it at once,
  which disturbs a held note when a program writes the same count again.
- Keys and floppy events take effect between instructions.

## From the machine, not faults

- With 896 KB the ROM prints `Memory Size = KK`: it has no text for that size.
  The core shows the same. As in the core, the ROM's table of display pages is
  extended for 896 KB.
- With one hard disk fitted, DOS waits several seconds for a second one.
- The DOS211 disk prints garbage while it starts: its `CONFIG.SYS` wants drivers
  from a drive C. The core shows the same.
- Lumena waits for a drawing tablet on the serial port (`PRESS PEN DEVICE`); the
  mouse does not work there.
