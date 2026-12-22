//! Time base: the FPGA core's 56.000 MHz system clock. Every clock in the
//! machine divides it exactly.

/// Clock units per second.
pub const HZ: u64 = 56_000_000;
/// Per 80186 clock (8 MHz).
pub const CPU: u64 = 7;
/// Per 2 MHz tick (8253 channels 1 and 2). Channel 0 counts every other one.
pub const PIT: u64 = 28;
pub const US: u64 = HZ / 1_000_000;
pub const MS: u64 = HZ / 1000;
