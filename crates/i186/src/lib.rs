//! Intel 80186 emulation: the execution unit ([`cpu::Cpu`]) plus the on-chip
//! Peripheral Control Block ([`pcb::Pcb`]: interrupt controller, 3 timers,
//! 2 DMA channels, chip-select registers), packaged as one chip, [`I186`].
//!
//! Timing follows the Intel 80186 data sheet instruction-timing table
//! (which assumes a full prefetch queue and zero wait states), plus a
//! model of the bus interface unit's 6-byte prefetch queue that adds the
//! clocks the execution unit waits for code bytes. Word transfers to odd
//! addresses cost an extra bus cycle (+4 clocks), as on the real chip.

pub mod bus;
pub mod cpu;
pub mod pcb;

pub use bus::{Bus, ByteSel};
pub use cpu::Cpu;
pub use pcb::Pcb;

/// A complete 80186: CPU core + Peripheral Control Block.
pub struct I186 {
    pub cpu: Cpu,
    pub pcb: Pcb,
    /// Total CPU clocks (CLKOUT) executed since reset.
    pub clocks: u64,
}

impl Default for I186 {
    fn default() -> Self {
        Self::new()
    }
}

impl I186 {
    pub fn new() -> Self {
        Self {
            cpu: Cpu::new(),
            pcb: Pcb::new(),
            clocks: 0,
        }
    }

    pub fn reset(&mut self) {
        self.cpu.reset();
        self.pcb.reset();
    }

    /// Another bus master (DRAM refresh) takes the bus for `clocks`. The
    /// CPU runs on from its queue and waits only for what does not fit.
    pub fn steal_bus(&mut self, clocks: u32) {
        self.cpu.dma_bus += clocks;
    }

    /// Execute one bus-level step: a DMA transfer, an interrupt
    /// acknowledge, or one instruction. Returns the CPU clocks consumed;
    /// the PCB timers have already been advanced by that many clocks.
    pub fn step<B: Bus>(&mut self, bus: &mut B) -> u32 {
        // DMA has priority over the execution unit for the bus. With the
        // prefetch model the EU runs on from its queue during an isolated
        // transfer (`biu` overlaps it with the next instruction), such as
        // the DRAM refresh. While a channel keeps requesting (a burst, e.g.
        // a whole floppy sector without drive delays) DMA keeps the bus, so the CPU's next
        // bus cycle, and with it the instruction, waits for the burst to
        // end. Without the prefetch model a transfer stops the CPU.
        let drq = bus.drq();
        self.pcb.set_drq(0, drq[0]);
        self.pcb.set_drq(1, drq[1]);
        let dma = self.pcb.dma_step(bus);
        if dma.is_some() {
            // The device may have dropped its request.
            let drq = bus.drq();
            self.pcb.set_drq(0, drq[0]);
            self.pcb.set_drq(1, drq[1]);
        }
        let cycles = match dma {
            Some(c)
                if self.cpu.prefetch_model && !self.cpu.halted && !self.pcb.dma_requesting() =>
            {
                self.cpu.dma_bus += c;
                self.cpu.step(bus, &mut self.pcb)
            }
            Some(c) => c,
            None => self.cpu.step(bus, &mut self.pcb),
        } + bus.take_stall();
        self.pcb.tick(cycles);
        self.clocks += cycles as u64;
        cycles
    }
}
