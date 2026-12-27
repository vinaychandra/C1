//! Give up a right before using it. The launch itself is still valid.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// In this lab, power 1 names permission to create from a specific launch.
    fn auth_drop(power: u32, scope: u64) -> u32;
    /// Return a domain ID, or zero if the request was refused.
    fn domain_create(launch: u64) -> u64;
}

/// Expect zero. Change 1 to 2: the drop fails and creation succeeds.
pub fn run(launch: u64) -> u64 {
    // SAFETY: both imports check their scalar operands in the simulated machine.
    unsafe {
        auth_drop(1, launch);
        domain_create(launch)
    }
}
