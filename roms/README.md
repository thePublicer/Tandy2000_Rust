# ROMs and disks

Nothing here except this file is part of the project (`.gitignore` blocks it).

- `boot.rom`: the boot ROM, 8192 bytes, both chips interleaved. Version
  02.00.00 was used for testing. Required.
- Floppy images: ImageDisk `.IMD` or raw sectors.

The tests in `crates/tandy2000/tests/boot.rs` use `boot.rom` and
`DOS02112.IMD` (MS-DOS 2.11.02). Without them they pass without testing
anything and print `SKIPPED` (shown with `cargo test -- --nocapture`).
