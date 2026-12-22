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

- `HFORMAT C:/S/B/P` of a 5 MB disk, boot from it, `COPY`, `DIR >PRN`.
- Flight Simulator 2.12 to the runway view, with sound. Lumena to its first
  prompt (it then wants a pen).
- Tandy's `DIAG2000`: floppy interrupt, 8259/8253 ports and 7 passes of the
  memory data test without errors; RS-232 polling finished 300 baud and was
  echoing at 1200 when the run ended.

Not tried: mouse in software, `HDDIAG`, real-speed hard disk use, Windows.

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
- Keys and floppy events take effect between instructions.

## From the machine, not faults

- With 896 KB the ROM prints `Memory Size = KK`: it has no text for that size.
  The core shows the same. As in the core, the ROM's table of display pages is
  extended for 896 KB.
- With one hard disk fitted, DOS waits several seconds for a second one.
