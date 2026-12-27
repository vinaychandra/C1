//! Protected, single-threaded simulator admission boundary.
//!
//! Only portable bytes enter this boundary: the built-in approved producer validates
//! and translates them before publication. No caller can submit or edit an Image.
//! Owner provisioning and authorization methods are trusted host APIs, not guest
//! exports. Identity is an opaque object lifetime plus a live reset epoch, never a
//! numeric host ID or publisher claim. Unsigned input acquires no publisher identity
//! or management powers. Rc provides retention, NOT authentication or hardware sealing.
//!
//! This models serialized publication in one coherent simulator. It does not model
//! DMA draining, executable page permissions, multicore cache visibility, cryptographic
//! package signatures, or an on-target translator domain. Imports remain unsupported.
//! `Binding` selects whole launches; `LinkedBinding` seals a fixed typed caller with
//! an authenticated single-function provider via portable composition and the real
//! producer. Its native CALL stays private to one instance, not cross-instance.
mod boot;
mod link;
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

#[derive(Clone)]
struct Epoch(Rc<Cell<bool>>);
impl Epoch {
    fn new() -> Self {
        Self(Rc::new(Cell::new(true)))
    }
    fn check(&self) -> Result<(), String> {
        if self.0.get() {
            Ok(())
        } else {
            Err("stale reset epoch".into())
        }
    }
    fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) && self.0.get()
    }
}
#[derive(Clone)]
pub struct Producer(Rc<()>);
#[derive(Clone)]
pub struct Provider {
    epoch: Epoch,
    identity: Rc<()>,
}
struct Published {
    image: Image,
    package: Vec<u8>,
    producer: Producer,
    provider: Provider,
}
/// Immutable approved output and its exact owned portable package.
#[derive(Clone)]
pub struct Artifact(Rc<Published>);
/// Trusted owner policy; strings and structurally compatible signatures alone
/// cannot authorize a different package, producer, or provider lifetime.
pub struct Requirement {
    pub package: Vec<u8>,
    pub producer: Producer,
    pub provider: Provider,
    pub export: String,
    pub signature: Signature,
}
#[derive(Clone, Copy, Debug)]
pub enum Reset {
    Cold,
    Warm,
}
pub struct Admission {
    epoch: Epoch,
    producer: Producer,
}
impl Default for Admission {
    fn default() -> Self {
        Self::new()
    }
}
impl Admission {
    pub fn new() -> Self {
        Self {
            epoch: Epoch::new(),
            producer: Producer(Rc::new(())),
        }
    }
    /// Both reset forms retire all admission lifetimes before issuing fresh ones.
    /// Serial execution has no outstanding DMA; hardware drain is not modeled.
    pub fn reset(&mut self, _kind: Reset) {
        self.epoch.0.set(false);
        self.epoch = Epoch::new();
    }
    /// Owner-authorized publication for future resolutions only.
    pub fn bind(&self, launch: Launch) -> Result<Binding, String> {
        if !self.epoch.same(&launch.artifact.0.provider.epoch) {
            return Err("foreign or stale launch".into());
        }
        Ok(Binding { launch, version: 1 })
    }
    /// Replace future resolutions only. Existing launches retain the code and records needed by
    /// outstanding returns.
    pub fn replace(&self, binding: &mut Binding, launch: Launch) -> Result<(), String> {
        if !self.epoch.same(&binding.launch.artifact.0.provider.epoch)
            || !self.epoch.same(&launch.artifact.0.provider.epoch)
        {
            return Err("foreign or stale binding".into());
        }
        let old = &binding.launch;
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
    launch: Launch,
    version: u64,
}
impl Binding {
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn resolve(&self) -> Result<Launch, String> {
        self.launch.artifact.0.provider.epoch.check()?;
        Ok(self.launch.clone())
    }
}
/// Immutable launch proposal; possession only permits this isolated execution.
#[derive(Clone)]
pub struct Launch {
    artifact: Artifact,
    export: String,
    args: Vec<u64>,
}
impl Launch {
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
    machine: Machine<'a>,
    context: ContextId,
    epoch: Epoch,
}
impl Execution<'_> {
    /// Reset invalidates even a previously authorized execution, so check its epoch at every
    /// native boundary.
    pub fn step(&mut self) -> Result<Step, String> {
        self.epoch.check()?;
        self.machine.step()
    }
    pub fn depth(&self) -> usize {
        self.machine.cpu(self.context).expect("resident").depth
    }
    pub fn result(&self) -> Option<&[u64]> {
        self.machine.cpu(self.context)?.result.as_deref()
    }
}
