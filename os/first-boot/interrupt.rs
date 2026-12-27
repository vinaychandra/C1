//! Persistent timer handler. The boot configuration has only one source, ID zero.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// Deassert the level interrupt by disarming COMPARE.
    fn device_write64(bank: u64, offset: u64, value: u64) -> u32;
    /// Complete the in-service source on the controller.
    fn device_write32(bank: u64, offset: u64, value: u32) -> u32;
    /// Leave this IRQ episode. Success returns zero when the next episode starts.
    fn irq_schedule() -> u32;
}

/// Clear the source before acknowledging it, then let the scheduler choose a worker.
pub fn run(complete: u64, timer: u64) {
    loop {
        // SAFETY: the device and transfer instructions check the active context.
        unsafe {
            if device_write64(timer, 8, u64::MAX) != 0
                || device_write32(complete, 8, 0) != 0
                || irq_schedule() != 0
            {
                core::arch::wasm32::unreachable();
            }
        }
    }
}
