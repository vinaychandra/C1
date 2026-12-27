//! Bounded bootstrap adapter: three private one-page bindings, no physical access.
//!
//! [`Admission::approve_boot`] checks a retained launch against owned [`BootInputs`].
//! [`BootLaunch::start`] rechecks that snapshot, initializes fresh ownership-backed
//! memories, and exposes only read access to information and firmware. Descriptor
//! addresses validate the boot format; they do not grant physical memory access.
use super::*;
use crate::{
    devices::boot::BootProvision,
    ownership::{AddressWidth, Rights},
};
use c1_isa::Ty;

/// Trusted provisioning snapshot, not a guest-supplied descriptor or authority.
/// Physical numbers describe the existing format model; allocation and access
/// below use fresh Ownership objects, never these numbers as capabilities.
#[derive(Clone)]
pub struct BootInputs {
    /// Expected descriptor location, entry, stack extents and header offset.
    pub provision: BootProvision,
    /// Owned 128-byte context descriptor checked against the provisioning contract.
    pub descriptor: [u8; 128],
    /// Boot-information bytes for binding zero, limited to one 64-KiB page.
    pub info: Vec<u8>,
    /// Firmware bytes for binding one, limited to one 64-KiB page.
    pub firmware: Vec<u8>,
    /// Physical base used only to check boot-information format assertions.
    pub info_physical: u64,
    /// Expected interrupt-controller base encoded in the information header.
    pub controller_base: u64,
    /// Expected timer base encoded in the information header.
    pub timer_base: u64,
}
/// Approved launch and owned boot snapshot, reusable only within its live epoch.
pub struct BootLaunch {
    /// Retained immutable code and captured header-offset argument.
    launch: Launch,
    /// Private copy of provisioning data, immune to staging-buffer reuse.
    inputs: BootInputs,
}
impl Admission {
    /// Validate a local launch and consume its boot snapshot without running guest code.
    /// The bounded profile requires three fixed one-page memories and no Wasm start.
    pub fn approve_boot(&self, launch: &Launch, inputs: BootInputs) -> Result<BootLaunch, String> {
        if !self.epoch.same(&launch.artifact.0.provider.epoch) {
            return Err("foreign or stale boot launch".into());
        }
        let boot = BootLaunch {
            launch: launch.clone(),
            inputs,
        };
        boot.validate(&mut Devices::new(1, 0).ok_or("device geometry")?)?;
        Ok(boot)
    }
}
impl BootLaunch {
    /// Check epoch, image shape and descriptor/header consistency before allocation.
    /// The supplied device model checks format addresses, not guest capabilities.
    fn validate(&self, devices: &mut Devices) -> Result<(), String> {
        self.launch.artifact.0.provider.epoch.check()?;
        let i = &self.inputs;
        let p = &i.provision;
        let image = &self.launch.artifact.0.image;
        let f = &image.functions[image.exports[&self.launch.export]];
        // The bounded profile uses the export itself as bootstrap, with ordinary
        // calls to any initializer. It does not silently skip a Wasm start.
        if image.start.is_some()
            || p.pc != f.entry
            || f.sig.params != [Ty::I64]
            || self.launch.args != [p.header_offset]
            || image.memories.len() != 3
            || image
                .memories
                .iter()
                .any(|m| m.wide || m.min != 1 || m.max != Some(1) || !m.data.is_empty())
            || i.info.len() > 65536
            || i.firmware.len() > 65536
        {
            return Err("bootstrap image or binding contract mismatch".into());
        }
        devices
            .check_boot(
                p.descriptor_address,
                p,
                |address, out| {
                    if address == p.descriptor_address && out.len() == 128 {
                        out.copy_from_slice(&i.descriptor);
                        true
                    } else if address == p.operand.start && out.len() == 8 {
                        out.copy_from_slice(&p.header_offset.to_le_bytes());
                        true
                    } else {
                        false
                    }
                },
                &i.info,
                (i.controller_base, i.timer_base),
                |r| {
                    if r.end > i.info.len() as u64 {
                        return None;
                    }
                    i.info_physical.checked_add(r.start)
                },
            )
            .map_err(|e| format!("invalid bootstrap: {e:?}"))?;
        Ok(())
    }
    /// Build fresh read-only information/firmware bindings and zeroed writable RAM.
    /// Stack capacities come from checked extents; physical descriptor numbers are not mappings.
    pub fn start(&self) -> Result<Execution<'_>, String> {
        let mut devices = Devices::new(1, 0).ok_or("device geometry")?;
        self.validate(&mut devices)?;
        let p = &self.inputs.provision;
        let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let domain = contexts
            .provision_domain([])
            .map_err(|e| format!("{e:?}"))?;
        let mut machine = Machine::with_memory(contexts, devices, 3);
        let actor = machine.memory_domain(domain)?;
        let mut bindings = Vec::new();
        for (index, contents) in [&self.inputs.info[..], &self.inputs.firmware[..], &[]]
            .iter()
            .enumerate()
        {
            let ownership = machine.ownership_mut();
            let object = ownership
                .create_memory(actor, AddressWidth::I32, 1, 1, false)
                .map_err(|e| format!("{e:?}"))?;
            let writer = ownership
                .bind_memory(actor, object, Rights::RW)
                .map_err(|e| format!("{e:?}"))?;
            // Initialization is completed before publication. The temporary writer
            // is retained only in private host state, never installed in the guest.
            for (offset, value) in contents.iter().enumerate() {
                ownership
                    .store(
                        actor,
                        writer,
                        offset as u64,
                        0,
                        crate::ownership::Width::B1,
                        false,
                        u64::from(*value),
                    )
                    .map_err(|e| format!("{e:?}"))?;
            }
            let rights = if index < 2 { Rights::READ } else { Rights::RW };
            bindings.push(
                ownership
                    .bind_memory(actor, object, rights)
                    .map_err(|e| format!("{e:?}"))?,
            );
        }
        let config = Config {
            operand_bytes: usize::try_from(p.operand.end - p.operand.start)
                .map_err(|_| "operand extent")?,
            control_bytes: usize::try_from(p.call.end - p.call.start).map_err(|_| "call extent")?,
            ..Config::default()
        };
        let context = machine.provision_mapped(
            domain,
            ContextSpec::worker(1, 1, 1, c1_isa::DEFAULT_FEATURES),
            &self.launch.artifact.0.image,
            &self.launch.export,
            &self.launch.args,
            config,
            &bindings,
        )?;
        // The legacy descriptor's number is checked against this exact newly
        // allocated resident. Epoch and private resident ownership supply freshness.
        if context.raw() != p.context {
            return Err("bootstrap context mismatch".into());
        }
        machine
            .contexts
            .bootstrap(0, context)
            .map_err(|e| format!("{e:?}"))?;
        Ok(Execution {
            machine,
            context,
            epoch: self.launch.artifact.0.provider.epoch.clone(),
        })
    }
}
