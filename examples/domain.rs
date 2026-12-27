//! Request the fixed child launch supplied by the lab. The module cannot grant itself authority.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// Return an opaque domain ID on success or zero on refusal.
    fn domain_create(launch: u64) -> u64;
}

/// Pass the lab's `$launch` argument to try one creation.
pub fn run(launch: u64) -> u64 {
    // SAFETY: the fixed import accepts any bit pattern and checks the handle at use.
    unsafe { domain_create(launch) }
}
