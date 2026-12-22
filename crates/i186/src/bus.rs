//! The 80186 external 16-bit bus.
//!
//! The bus is word-oriented, like the real chip: every access names an
//! even address plus byte lanes, and odd-addressed word transfers are split
//! by the CPU into two byte cycles. Devices that only decode the low lane
//! (most Tandy 2000 I/O) therefore see exactly what the hardware sees.

/// Byte-lane enables: bit 0 = low byte (D7..D0, even address),
/// bit 1 = high byte (D15..D8, odd address).
pub type ByteSel = u8;
pub const LO: ByteSel = 0b01;
pub const HI: ByteSel = 0b10;
pub const WORD: ByteSel = 0b11;

pub trait Bus {
    /// Memory read. `addr` is a 20-bit even byte address.
    fn mem_read(&mut self, addr: u32, sel: ByteSel) -> u16;
    /// Memory write. Only the lanes in `sel` are valid.
    fn mem_write(&mut self, addr: u32, sel: ByteSel, data: u16);
    /// I/O read. `port` is an even port address.
    fn io_read(&mut self, port: u16, sel: ByteSel) -> u16;
    /// I/O write. Only the lanes in `sel` are valid.
    fn io_write(&mut self, port: u16, sel: ByteSel, data: u16);
    /// Extra wait-state clocks for a CPU data access to `addr`, called just
    /// before it (default: none). May change bus-arbitration state.
    fn mem_wait(&mut self, _addr: u32) -> u32 {
        0
    }
    /// Extra wait-state clocks the board adds to a prefetch (code fetch)
    /// bus cycle at `addr` (default: none). Must not change state.
    fn fetch_wait(&mut self, _addr: u32) -> u32 {
        0
    }
    /// Clocks the CPU was held off the bus during the last step by
    /// another bus master that completes synchronously (e.g. a blitter
    /// that holds the I/O acknowledge). Read-and-clear.
    fn take_stall(&mut self) -> u32 {
        0
    }
    /// Interrupt acknowledge to an external 8259A on INT0 or INT1 (cascade
    /// mode): returns its vector.
    fn inta(&mut self, _n: usize) -> u8 {
        0xFF
    }
    /// The DRQ0/DRQ1 pins right now, sampled around each DMA transfer.
    fn drq(&self) -> [bool; 2] {
        [false; 2]
    }
    /// CPU clocks until the TEST pin goes low, for WAIT (default: low).
    fn test_wait(&mut self) -> u32 {
        0
    }
}
