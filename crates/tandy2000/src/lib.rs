//! Tandy 2000 / 2000HD emulator core, ported from the T2000_MiSTer FPGA
//! core. Everything is deterministic and driven by one 56 MHz time base.

pub mod clkmouse;
pub mod disk;
pub mod fdc;
pub mod hdc;
pub mod kbd;
pub mod machine;
pub mod pic;
pub mod pit;
pub mod ppi;
pub mod printer;
pub mod time;
pub mod uart;
pub mod video;

pub use machine::{Config, Machine};
