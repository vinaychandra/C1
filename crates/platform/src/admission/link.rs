//! Bounded portable composition, not a general Wasm or cross-instance linker.
//!
//! [`Admission::bind_linked`] authorizes a fixed caller and a single-function
//! provider, then translates their composed portable bytes into a new image.
//! [`Admission::replace_linked`] publishes a new snapshot only after all checks
//! succeed; existing resolutions keep their original native calls and returns.
use super::*;

// Canonical anonymous Wasm: () -> i32; function 0 is an unreachable slot;
// exported function 1 calls that slot then adds one. Exact bytes are the policy.
/// Wasm magic and version shared by both accepted package profiles.
const HEADER: &[u8] = b"\0asm\x01\0\0\0";
/// Canonical type section declaring one `() -> i32` signature.
const TYPE: &[u8] = b"\x01\x05\x01\x60\x00\x01\x7f";
/// Two caller functions, both referencing signature zero.
const CALLER_FUNCTIONS: &[u8] = b"\x03\x03\x02\x00\x00";
/// Caller export section naming function one as `run`.
const CALLER_EXPORT: &[u8] = b"\x07\x07\x01\x03run\x00\x01";
/// Exact caller code section: an unreachable slot followed by the add-one wrapper.
const CALLER_CODE: &[u8] = b"\x0a\x0d\x02\x03\x00\x00\x0b\x07\x00\x10\x00\x41\x01\x6a\x0b";
/// Single provider function referencing signature zero.
const PROVIDER_FUNCTIONS: &[u8] = b"\x03\x02\x01\x00";
/// Provider export section naming function zero as `run`.
const PROVIDER_EXPORT: &[u8] = b"\x07\x07\x01\x03run\x00\x00";
/// Length-prefixed wrapper body that calls function zero and adds one.
const WRAPPER_BODY: &[u8] = b"\x07\x00\x10\x00\x41\x01\x6a\x0b";
/// Host-policy ceiling in bytes for a provider package, not an ISA limit.
const MAX_PACKAGE: usize = 65536;

/// A fixed caller and a versioned callee. Each resolution owns immutable linked
/// code; replacement never edits an active image, call record or private frame.
pub struct LinkedBinding {
    /// Authorized caller template retained unchanged across provider replacements.
    caller: Launch,
    /// Provider contract and publication counter used to approve replacements.
    provider: Binding,
    /// Fully translated composition selected for future resolutions.
    linked: Launch,
}
impl LinkedBinding {
    /// Return the provider publication counter; it does not authenticate the image.
    pub fn version(&self) -> u64 {
        self.provider.version()
    }
    /// Retain the current composed image after checking reset freshness.
    pub fn resolve(&self) -> Result<Launch, String> {
        self.linked.artifact.0.provider.epoch.check()?;
        Ok(self.linked.clone())
    }
}
impl Admission {
    /// Authenticate both packages before composing or executing anything. The
    /// caller must be the exact documented template, not arbitrary imported code.
    pub fn bind_linked(
        &self,
        caller: &Artifact,
        caller_policy: &Requirement,
        provider: &Artifact,
        provider_policy: &Requirement,
    ) -> Result<LinkedBinding, String> {
        let caller = self.authorize(caller, caller_policy, &[])?;
        let provider = self.authorize(provider, provider_policy, &[])?;
        let linked = self.link(&caller, &provider)?;
        Ok(LinkedBinding {
            caller,
            provider: self.bind(provider)?,
            linked,
        })
    }

    /// Transactional owner publication: failed approval, profile validation or
    /// contract matching leaves the previous callee and version unchanged.
    pub fn replace_linked(
        &self,
        binding: &mut LinkedBinding,
        provider: &Artifact,
        policy: &Requirement,
    ) -> Result<(), String> {
        let provider = self.authorize(provider, policy, &[])?;
        let linked = self.link(&binding.caller, &provider)?;
        self.replace(&mut binding.provider, provider)?;
        binding.linked = linked;
        Ok(())
    }

    /// Replace the portable caller slot and retranslate, never patching native words.
    /// Inputs must already be authorized; exact profile checks avoid index relocation.
    fn link(&self, caller: &Launch, provider: &Launch) -> Result<Launch, String> {
        if !self.epoch.same(&caller.artifact.0.provider.epoch)
            || !self.epoch.same(&provider.artifact.0.provider.epoch)
        {
            return Err("foreign or stale linked package".into());
        }
        let prefix = [HEADER, TYPE, CALLER_FUNCTIONS, CALLER_EXPORT].concat();
        let expected = [prefix.as_slice(), CALLER_CODE].concat();
        if caller.artifact.0.package != expected {
            return Err("unsupported caller template".into());
        }
        let body = provider_body(&provider.artifact.0.package)?;
        let mut code = vec![2];
        put_u32(&mut code, body.len());
        code.extend_from_slice(body);
        code.extend_from_slice(WRAPPER_BODY);
        let mut package = prefix;
        package.push(10);
        put_u32(&mut package, code.len());
        package.extend_from_slice(&code);
        // No native rewriting: validation, CALL records, peaks, debug metadata,
        // and all code come from the actual approved standard producer.
        let artifact = self.translate(&package, &caller.artifact.0.provider)?;
        Ok(Launch {
            artifact,
            export: caller.export.clone(),
            args: vec![],
        })
    }
}

/// Borrow the sole body from an already validated provider with the exact fixed prefix.
/// Refuse extra sections and oversized packages so no resource or index relocation is needed.
fn provider_body(package: &[u8]) -> Result<&[u8], String> {
    let prefix = [HEADER, TYPE, PROVIDER_FUNCTIONS, PROVIDER_EXPORT].concat();
    if package.len() > MAX_PACKAGE || !package.starts_with(&prefix) {
        return Err("unsupported provider profile".into());
    }
    let mut rest = &package[prefix.len()..];
    if rest.first() != Some(&10) {
        return Err("provider must contain only one code section".into());
    }
    rest = &rest[1..];
    let length = take_u32(&mut rest)?;
    if length != rest.len() || take_u32(&mut rest)? != 1 {
        return Err("provider must have exactly one function body".into());
    }
    let length = take_u32(&mut rest)?;
    if length != rest.len() {
        return Err("invalid provider body length".into());
    }
    // Already validated independently. Function/type index 0 is unchanged;
    // there are no imports, starts, resources, segments or other indices to move.
    Ok(rest)
}
/// Consume an unsigned 32-bit LEB128 length, rejecting truncation and overflow.
fn take_u32(bytes: &mut &[u8]) -> Result<usize, String> {
    let mut value = 0u32;
    for shift in (0..35).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or("truncated section length")?;
        *bytes = rest;
        if shift == 28 && byte > 15 {
            return Err("section length overflow".into());
        }
        value |= u32::from(byte & 127) << shift;
        if byte & 128 == 0 {
            return Ok(value as usize);
        }
    }
    Err("section length overflow".into())
}
/// Append a minimal unsigned LEB128 length for the bounded composed package.
fn put_u32(bytes: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 127) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 128 });
        if value == 0 {
            break;
        }
    }
}
