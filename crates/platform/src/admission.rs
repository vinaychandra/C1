//! Decide which Wasm program may run and which version a caller will get.
//!
//! A valid module can still be the wrong program. [`Admission::translate`]
//! validates the bytes and keeps the resulting image private. The host then
//! calls [`Admission::authorize`] with a [`Requirement`] naming the exact
//! package, producer, provider, export and signature it expects. Only then can
//! [`Launch::start`] create a fresh machine.
//!
//! A [`Binding`] selects a whole launch. A [`LinkedBinding`] pairs a fixed caller
//! with a single-function provider before translation. Replacing either binding
//! changes future resolutions. An outstanding return still points into the old
//! image. After reset, [`Execution::step`] rejects both versions.
//!
//! The host supplies identity and policy. Reference counting keeps code alive;
//! it does not authenticate a publisher. Unsigned code receives no implicit
//! privileges. This model does not implement package signatures, hardware write
//! protection, general imports or translation on the simulated CPU.

mod boot;
mod link;
pub mod owner;
pub use link::LinkedBinding;
#[cfg(test)]
mod tests;
use crate::{
    contexts::*,
    devices::Devices,
    machine::{Machine, Step},
};
pub use boot::{BootInputs, BootLaunch};
use c1_cpu::Config;
use c1_isa::{Image, Signature};
use std::{cell::Cell, rc::Rc};

/// Shared revocation flag whose allocation identifies one admission reset epoch.
#[derive(Clone)]
struct Epoch(
    /// Shared liveness cell; pointer identity distinguishes separate epochs.
    Rc<Cell<bool>>,
);
impl Epoch {
    /// Allocate a live epoch independent of every earlier admission lifetime.
    fn new() -> Self {
        Self(Rc::new(Cell::new(true)))
    }
    /// Refuse further use after the host has retired this epoch.
    fn check(&self) -> Result<(), String> {
        if self.0.get() {
            Ok(())
        } else {
            Err("stale reset epoch".into())
        }
    }
    /// Require allocation identity and liveness, not merely equal flag values.
    fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) && self.0.get()
    }
}
/// Opaque identity of one admission root's built-in translator; not a signature.
#[derive(Clone)]
pub struct Producer(
    /// Retained allocation used only for identity comparisons.
    Rc<()>,
);
/// Host-issued provider identity tied to a reset epoch, with no implied powers.
#[derive(Clone)]
pub struct Provider {
    /// Revokes the provider and all of its published artifacts together.
    epoch: Epoch,
    /// Distinguishes providers even when they share a translator and epoch.
    identity: Rc<()>,
}
/// Privately retained translation and provenance, never exposed for mutation.
struct Published {
    /// Native code and metadata emitted by the approved translator.
    image: Image,
    /// Owned source snapshot used for exact-byte policy comparisons.
    package: Vec<u8>,
    /// Translator lifetime that produced this image.
    producer: Producer,
    /// Provider lifetime under which the package was admitted.
    provider: Provider,
}
/// Immutable approved output and its exact owned portable package.
#[derive(Clone)]
pub struct Artifact(
    /// Retains code and provenance together without offering mutable access.
    Rc<Published>,
);
/// Trusted owner policy; strings and structurally compatible signatures alone
/// cannot authorize a different package, producer, or provider lifetime.
#[derive(Clone)]
pub struct Requirement {
    /// Exact portable bytes approved by the host, not a package name or digest.
    pub package: Vec<u8>,
    /// Required translator identity, compared by retained object identity.
    pub producer: Producer,
    /// Required live provider identity; a matching signature cannot substitute it.
    pub provider: Provider,
    /// Export to invoke after normal Wasm initialization.
    pub export: String,
    /// Parameter and result types required of the selected export.
    pub signature: Signature,
}
/// Host reset labels; both revoke the same admission lifetimes in this model.
#[derive(Clone, Copy, Debug)]
pub enum Reset {
    /// Retire the current epoch for a cold restart.
    Cold,
    /// Retire the current epoch for a warm restart, without preserving launches.
    Warm,
}
/// Trusted hosted policy root for translation, authorization and publication.
/// Guest code receives neither this root nor mutable access to published images.
pub struct Admission {
    /// Current freshness boundary shared by provider-issued objects.
    epoch: Epoch,
    /// Stable translator identity retained across this root's resets.
    producer: Producer,
}
impl Default for Admission {
    /// Create an independent policy root with a fresh live epoch.
    fn default() -> Self {
        Self::new()
    }
}
impl Admission {
    /// Create a host policy root without granting any guest management powers.
    pub fn new() -> Self {
        Self {
            epoch: Epoch::new(),
            producer: Producer(Rc::new(())),
        }
    }
    /// Retire provider and execution lifetimes while retaining this root's producer identity.
    /// Both reset forms share this behavior; hardware DMA drain is not modeled.
    pub fn reset(&mut self, _kind: Reset) {
        self.epoch.0.set(false);
        self.epoch = Epoch::new();
    }
    /// Publish a live local launch at version one for future resolutions.
    pub fn bind(&self, launch: Launch) -> Result<Binding, String> {
        if !self.epoch.same(&launch.artifact.0.provider.epoch) {
            return Err("foreign or stale launch".into());
        }
        Ok(Binding { launch, version: 1 })
    }
    /// Publish a separately authorized launch with the same producer, provider, export and signature.
    /// Failure leaves the binding intact; existing resolutions retain their code and return records.
    pub fn replace(&self, binding: &mut Binding, launch: Launch) -> Result<(), String> {
        if !self.epoch.same(&binding.launch.artifact.0.provider.epoch)
            || !self.epoch.same(&launch.artifact.0.provider.epoch)
        {
            return Err("foreign or stale binding".into());
        }
        let old = &binding.launch;
        /// Read the already-authorized export contract for replacement checks.
        fn signature(l: &Launch) -> &Signature {
            let image = &l.artifact.0.image;
            &image.functions[image.exports[&l.export]].sig
        }
        if signature(old) != signature(&launch)
            || !Rc::ptr_eq(
                &old.artifact.0.provider.identity,
                &launch.artifact.0.provider.identity,
            )
            || !Rc::ptr_eq(&old.artifact.0.producer.0, &launch.artifact.0.producer.0)
            || old.export != launch.export
        {
            return Err("replacement contract mismatch".into());
        }
        let version = binding.version.checked_add(1).ok_or("version exhausted")?;
        binding.launch = launch;
        binding.version = version;
        Ok(())
    }
    /// Retain this root's translator identity for an exact admission requirement.
    pub fn producer(&self) -> Producer {
        self.producer.clone()
    }
    /// Trusted provisioning of a distinct provider lifetime; no authority implied.
    pub fn provider(&self) -> Provider {
        Provider {
            epoch: self.epoch.clone(),
            identity: Rc::new(()),
        }
    }
    /// Snapshot and translate portable bytes for a live local provider.
    /// Validation failure publishes nothing; success alone does not authorize a launch.
    pub fn translate(&self, bytes: &[u8], provider: &Provider) -> Result<Artifact, String> {
        if !self.epoch.same(&provider.epoch) {
            return Err("foreign or stale provider".into());
        }
        // The source snapshot, validation, translation and immutable publication
        // are serialized; there is no mutable image or pretranslated bypass.
        let package = bytes.to_vec();
        let image = c1_translate::translate(&package).map_err(|e| e.to_string())?;
        Ok(Artifact(Rc::new(Published {
            image,
            package,
            producer: self.producer(),
            provider: provider.clone(),
        })))
    }
    /// Check the exact package and provider before any initializer runs. A matching signature
    /// alone is insufficient.
    pub fn authorize(
        &self,
        artifact: &Artifact,
        required: &Requirement,
        args: &[u64],
    ) -> Result<Launch, String> {
        let p = &artifact.0;
        if !self.epoch.same(&p.provider.epoch)
            || !self.epoch.same(&required.provider.epoch)
            || !Rc::ptr_eq(&p.producer.0, &self.producer.0)
            || !Rc::ptr_eq(&p.producer.0, &required.producer.0)
            || !Rc::ptr_eq(&p.provider.identity, &required.provider.identity)
            || p.package != required.package
        {
            return Err("package, producer or provider not authorized".into());
        }
        let index = p
            .image
            .exports
            .get(&required.export)
            .ok_or("unknown export")?;
        if p.image.functions[*index].sig != required.signature
            || args.len() != required.signature.params.len()
        {
            return Err("calling contract mismatch".into());
        }
        Ok(Launch {
            artifact: artifact.clone(),
            export: required.export.clone(),
            args: args.to_vec(),
        })
    }
}
/// Version is diagnostic, not identity. Resolved proposals retain exact old code.
pub struct Binding {
    /// Immutable proposal selected by the next successful resolution.
    launch: Launch,
    /// Monotonic publication counter, starting at one; never an identity token.
    version: u64,
}
impl Binding {
    /// Return the diagnostic publication counter, even if reset has retired the binding.
    pub fn version(&self) -> u64 {
        self.version
    }
    /// Retain the current immutable proposal if its reset epoch is still live.
    pub fn resolve(&self) -> Result<Launch, String> {
        self.launch.artifact.0.provider.epoch.check()?;
        Ok(self.launch.clone())
    }
}
/// Immutable launch proposal; possession only permits this isolated execution.
#[derive(Clone)]
pub struct Launch {
    /// Keeps the exact approved image and source provenance alive.
    artifact: Artifact,
    /// Authorized export name within the retained image.
    export: String,
    /// Captured argument cells, unaffected by later caller-side buffer changes.
    args: Vec<u64>,
}
impl Launch {
    /// Provision fresh isolated machine state for this proposal's retained image.
    /// Reject stale epochs before provisioning; guest instructions run through `step`.
    pub fn start(&self) -> Result<Execution<'_>, String> {
        let epoch = &self.artifact.0.provider.epoch;
        epoch.check()?;
        let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let domain = contexts
            .provision_domain([])
            .map_err(|e| format!("{e:?}"))?;
        let mut machine = Machine::new(
            contexts,
            Devices::new(1, 0).ok_or("invalid device geometry")?,
        );
        let context = machine.provision(
            domain,
            ContextSpec::worker(1, 1, 1, c1_isa::DEFAULT_FEATURES),
            &self.artifact.0.image,
            &self.export,
            &self.args,
            Config::default(),
        )?;
        machine
            .contexts
            .bootstrap(0, context)
            .map_err(|e| format!("{e:?}"))?;
        Ok(Execution {
            machine,
            context,
            epoch: epoch.clone(),
        })
    }
}
/// No mutable Cpu/Machine escape: instruction issue always checks freshness.
/// Read-only debugger observations are not guest protected-state exports.
pub struct Execution<'a> {
    /// Private machine state borrowing the immutable launch image.
    machine: Machine<'a>,
    /// Resident worker used for read-only result and call-depth observations.
    context: ContextId,
    /// Shared reset revocation checked before each native step.
    epoch: Epoch,
}
impl Execution<'_> {
    /// Reset invalidates even a previously authorized execution, so check its epoch at every
    /// native boundary.
    pub fn step(&mut self) -> Result<Step, String> {
        self.epoch.check()?;
        self.machine.step()
    }
    /// Observe native call depth for debugging, without issuing work or checking freshness.
    pub fn depth(&self) -> usize {
        self.machine.cpu(self.context).expect("resident").depth
    }
    /// Borrow completed result cells, if present; reset does not erase this observation.
    pub fn result(&self) -> Option<&[u64]> {
        self.machine.cpu(self.context)?.result.as_deref()
    }
}
