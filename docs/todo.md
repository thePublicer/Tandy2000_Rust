# To do

Results so far and deliberate differences from the FPGA core are in
[ACCURACY.md](ACCURACY.md).

## Done

- [x] 80186 with prefetch, wait state, DMA, refresh and video fetch timing
- [x] Interrupt controllers, timer, parallel and serial chips, keyboard,
      clock/mouse board, printer, speaker
- [x] Floppy controller, `.IMD` and raw disks, optional real drive speed
- [x] Hard disk controller: format, boot and copy checked with MS-DOS 2.11.02
- [x] Text and Hi-Res video
- [x] Window and headless programs, with scripted keys, screenshots and WAV
- [x] Window with menus, settings, disk changes and drag and drop, with tests
- [x] Adding the host's files to floppy disks, checked with MS-DOS
- [x] Floppy commands and pictures compared with the core's simulator

## Try in the window

Checked on macOS: the four monitor types, small and full screen sizes, letters,
digits and punctuation, Ctrl+Alt with P, G, M and F, mouse grab and release,
settings and file dialogs, and sound without gaps for 5 minutes and while the
computer was busy.

- [ ] Keys not pressed for real yet: Caps Lock, Num Lock, arrows, the keypad, and
      F keys other than F3; Shift with `- = . /` on the main keys
- [ ] Ctrl+Alt with R, S, Up and Down; pasting; drag and drop
- [ ] Moving a pointer in a program with the grabbed mouse
- [ ] Sound over an hour or more
- [ ] Run it on Windows and Linux (the code
      type-checks for both, on Linux without sound; never built or run there)

## Test with software

Done, with no emulator faults found: mouse, clock, `DIAG2000`, `HDDIAG`, `FORMAT`
and `COPY`, hard disks of 5 to 20 MB, two hard disks, and BASIC graphics. Details
are in [ACCURACY.md](ACCURACY.md).

- [ ] `DIAG2000` RS-232 interrupt mode: needs a loopback plug with pin 22 open
- [ ] Lumena past its "press pen device" prompt: needs a serial drawing tablet
- [ ] Hard disks of 15 and 30 MB
- [ ] Windows 1.01, DeskMate and Lotus 1-2-3 (these disks are not in `roms/`)

## Accuracy

- [ ] Compare the speed with a real Tandy 2000, for example a timed DOS or
      BASIC loop. This would also settle the cost of jumps to odd addresses,
      where this emulator and the core disagree.
- [ ] Find the remaining 43 ms: with those jumps made free, the first floppy
      command comes 43 ms earlier than in the core.
- [ ] Measure what is only estimated in the core: refresh and video fetch cost,
      and interrupt entry time.
- [ ] Serial port: synchronous modes (only asynchronous ones work)

## Features

- [ ] Save changes to `.IMD` disks (only raw images are saved; "Save as..."
      makes a raw copy)
- [ ] Connect the serial port to the host (only a loopback plug now)
- [ ] Copy files from a floppy disk to the host, and add files to hard disks
- [ ] Save states

## Project

- [ ] Run tests, clippy and the format check on GitHub. The boot tests need the
      ROM, so they would be skipped there.
- [ ] A test that boots from a hard disk
- [ ] Ready-made downloads
