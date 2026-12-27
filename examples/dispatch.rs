//! Step in C1: creation suspends the child, then the next step starts it.
//! The debugger shows 42 from the child. The parent gets only a domain ID.

#[link(wasm_import_module = "c1")]
unsafe extern "C" {
    /// Request the approved launch. Zero means the request was refused.
    fn domain_create(launch: u64) -> u64;
}

/// The parent resumes here after the child finishes.
pub fn run(launch: u64) -> u64 {
    // SAFETY: the import checks the launch handle before use.
    unsafe { domain_create(launch) }
}

/// Keep a real call so you can step into the child's private frame.
#[inline(never)]
fn multiply(a: i32, b: i32) -> i32 {
    a.wrapping_mul(b)
}

/// Change either input and watch the child result, not the parent result.
pub fn child() -> i32 {
    multiply(6, 7)
}
