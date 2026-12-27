//! Trusted provisioning selects valid power/scope pairs and one-use backing plans.
use super::*;
use ownership::{MappingVersion, MemoryId, Unavailable};

/// Exact backing operation approved by the host, without exposing physical frame addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allocation {
    /// Publish an ordinary memory's larger visible extent.
    Grow {
        /// Expected current extent in pages.
        old: u64,
        /// Approved new extent in pages.
        new: u64,
    },
    /// Restore zeroed backing to one surrendered page.
    Reacquire {
        /// Logical page index within the owned memory.
        page: u64,
    },
    /// Replace backing for one page under an expected mapping version.
    Remap {
        /// Logical page index whose backing is replaced.
        page: u64,
    },
}

/// One-use backing approval tied to an exact owner, memory, and mapping generation.
#[derive(Clone, Copy)]
struct Plan {
    /// Context-domain lifetime allowed to consume the plan.
    owner: DomainId,
    /// Owned memory object, not a local CPU memory index.
    memory: MemoryId,
    /// Mapping version captured at approval and rechecked at issue.
    version: MappingVersion,
    /// Exact extent or page operation the host approved.
    allocation: Allocation,
}

/// Host-defined permission operands and pending authoritative backing approvals.
#[derive(Default)]
pub(super) struct Management {
    /// Immutable native power/scope operand meanings; registration grants no authority.
    permissions: BTreeMap<(u32, u64), Permission>,
    /// Backing plans removed only after successful publication.
    plans: BTreeMap<u64, Plan>,
    /// Monotonic plan identity counter.
    next: u64,
}

impl Machine<'_> {
    /// Register an immutable, platform-specific meaning, not a grant to a caller.
    pub fn define_permission(
        &mut self,
        power: u32,
        scope: u64,
        permission: Permission,
    ) -> Result<(), Unavailable> {
        let key = (power, scope);
        if scope == 0 || self.management.permissions.contains_key(&key) {
            return Err(Unavailable);
        }
        self.management.permissions.insert(key, permission);
        Ok(())
    }

    /// Authorize an exact allocation from protected free RAM. No frame is exposed or reserved by the plan.
    pub fn plan_backing(
        &mut self,
        owner: DomainId,
        memory: MemoryId,
        allocation: Allocation,
    ) -> Result<u64, Unavailable> {
        let actor = *self.memory_domains.get(&owner).ok_or(Unavailable)?;
        let version = self.ownership.mapping_version(actor, memory)?;
        let key = self.management.next.checked_add(1).ok_or(Unavailable)?;
        self.management.next = key;
        self.management.plans.insert(
            key,
            Plan {
                owner,
                memory,
                version,
                allocation,
            },
        );
        Ok(key)
    }

    /// Use the captured operands but check current authority and mapping versions, which can
    /// change while suspended.
    pub(super) fn management_request(
        &mut self,
        id: ContextId,
        form: u16,
        args: &[u64],
    ) -> Result<(), Unavailable> {
        let domain = self.residents[&id].domain;
        if matches!(form, 2 | 3) {
            let power = u32::try_from(args[args.len() - 2]).map_err(|_| Unavailable)?;
            let key = (power, args[args.len() - 1]);
            let &permission = self.management.permissions.get(&key).ok_or(Unavailable)?;
            return self
                .contexts
                .request_permission(0, (form == 2).then_some(args[0]), permission)
                .then_some(())
                .ok_or(Unavailable);
        }
        let actor = *self.memory_domains.get(&domain).ok_or(Unavailable)?;
        let memory = MemoryId::from_slot(args[0]);
        if form == 0x32 {
            return self.ownership.surrender(actor, memory, args[1]);
        }
        let key = args.last().unwrap();
        let &plan = self.management.plans.get(key).ok_or(Unavailable)?;
        if plan.owner != domain
            || plan.memory != memory
            || plan.version != self.ownership.mapping_version(actor, memory)?
        {
            return Err(Unavailable);
        }
        match (form, plan.allocation) {
            (0x30, Allocation::Grow { old, new }) if (old, new) == (args[1], args[2]) => {
                self.ownership.publish_growth(actor, memory, old, new)?;
            }
            (0x33, Allocation::Reacquire { page }) if page == args[1] => {
                self.ownership.reacquire(actor, memory, page)?;
            }
            (0x34, Allocation::Remap { page }) if plan.version.raw() == args[1] => {
                self.ownership
                    .publish_remap(actor, memory, plan.version, page)?;
            }
            _ => return Err(Unavailable),
        }
        self.management.plans.remove(key);
        Ok(())
    }
}
