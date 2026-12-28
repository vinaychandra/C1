//! Owner approval above the low-level [`Admission`] API. A device starts with a
//! private build. Its owner can approve a second build authority and exact package
//! for inspection, without changing which artifact may run as the original.
//!
//! The host models a trusted provisioning path by keeping [`OwnerKey`] outside
//! the guest machine. Allocation identity is not a signature or a human login.

use super::{Admission, Artifact, Execution, Launch, Requirement};
use std::rc::Rc;

/// The privacy term of this model's fixed application contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Contract {
    /// No instrumentation for external inspection.
    Private,
    /// A separate build explicitly exports a diagnostic.
    Inspectable,
}

/// Authority for one device policy. Creating another policy cannot mint this key.
pub struct OwnerKey(Rc<()>);

/// Protected requirements for future launches. Neither branch is guest-writable.
pub struct DevicePolicy {
    owner: Rc<()>,
    private: Requirement,
    inspection: Option<Requirement>,
}

impl DevicePolicy {
    /// Install the initial requirements and return the owner's separate capability.
    pub fn provision(private: Requirement) -> (Self, OwnerKey) {
        let owner = Rc::new(());
        let key = OwnerKey(owner.clone());
        (
            Self {
                owner,
                private,
                inspection: None,
            },
            key,
        )
    }

    /// Pin a proposed inspection package, producer and provider for future launches.
    /// The factory has no approval role. A failed update leaves both policies intact.
    pub fn approve_inspection(
        &mut self,
        key: &OwnerKey,
        proposal: Requirement,
    ) -> Result<(), String> {
        if !Rc::ptr_eq(&self.owner, &key.0) {
            return Err("owner approval required".into());
        }
        proposal.provider.epoch.check()?;
        self.inspection = Some(proposal);
        Ok(())
    }

    /// Select requirements from protected state, never from the proposed artifact.
    /// A delivered build must still pass the exact admission and epoch checks.
    pub fn launch(
        &self,
        contract: Contract,
        root: &Admission,
        candidate: &Artifact,
        args: &[u64],
    ) -> Result<Approved, String> {
        let required = match contract {
            Contract::Private => &self.private,
            Contract::Inspectable => self.inspection.as_ref().ok_or("owner approval required")?,
        };
        Ok(Approved {
            contract,
            launch: root.authorize(candidate, required, args)?,
        })
    }
}

/// A sealed launch paired with its privacy term. No path to another session's CPU.
pub struct Approved {
    contract: Contract,
    launch: Launch,
}

impl Approved {
    /// Compare portable package and contract, not the producer or instance address.
    /// Only the trusted host calls this; bytes are not exposed to the guest.
    pub fn identity(&self) -> (&[u8], Contract) {
        (&self.launch.artifact.0.package, self.contract)
    }

    /// Start with fresh memory, stack and context under the approved build.
    pub fn start(&self) -> Result<Execution<'_>, String> {
        self.launch.start()
    }
}
