//! Keep track of who may run, which core owns a context and who may resume it.
//!
//! Start with [`Contexts::new`], provision domains and contexts, then close
//! trusted setup with [`Contexts::finish_boot`]. Owning a worker does not grant
//! permission to schedule it: [`Contexts::switch`] checks the current domain's
//! authority each time.
//!
//! When a worker faults, [`Contexts::raise_fault`] records the event and chooses
//! a recovery handler. [`Contexts::resolve_fault`] can make the worker eligible
//! again without running it. The machine keeps its registers and stacks intact
//! until a scheduler selects it.

use std::collections::{BTreeMap, BTreeSet};

/// Generate opaque, typed handles; raw values identify objects but confer no authority.
macro_rules! identity {
    ($($name:ident),*) => {$(
        /// Opaque protection-system handle, valid only in the system that issued it.
        /// `DomainId` names a domain lifetime; `ContextId` encodes a slot and generation.
        /// `ApprovalId` and `LaunchId` name single-use owner approvals and admitted launches.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(
            /// Encoded identity, not a pointer or a transferable permission.
            u64
        );
        impl $name {
            /// Expose the encoded identity for checked requests and diagnostics.
            pub fn raw(self) -> u64 { self.0 }
        }
    )*};
}
identity!(DomainId, ContextId, ApprovalId, LaunchId);

/// Guest-visible result of a checked management operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Status {
    /// The requested operation committed.
    Success = 0,
    /// Authority, identity, readiness, or resource checks refused the operation.
    Unavailable = 1,
    /// An authorized query reached a retained but retired context lifetime.
    Terminated = 2,
}
/// Lifecycle state retained until explicit context release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Assigned to a core for execution.
    Running,
    /// Preserved off-core; pending faults can still prevent activation.
    Suspended,
    /// Irreversibly retired, but its identity has not yet been released.
    Terminated,
}
/// Control-flow outcome that the CPU adapter must commit with its saved state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    /// Execution remains with the caller and receives this status.
    Stayed(Status),
    /// Execution moves between protected context lifetimes.
    Transferred {
        /// Outgoing context whose CPU state the adapter preserves as appropriate.
        from: ContextId,
        /// Incoming context whose preserved state the adapter loads.
        to: ContextId,
    },
    /// Core-local containment stopped issue with this reason code.
    Fatal(u8),
}
/// Independently scoped management powers; creation implies none of the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Power {
    /// Activate an eligible context in the covered domain.
    Schedule,
    /// Publish a context using its owner's approval.
    CreateContext,
    /// Consume an admitted launch plan to create a domain and root.
    CreateDomain,
    /// Retire a domain after resource withdrawal completes.
    Terminate,
    /// Release a terminated context identity for generational reuse.
    Release,
    /// Configure scoped scheduler or core routes.
    Routes,
    /// Exchange a core's interrupt-enable mask.
    InterruptEnable,
    /// Manage images within the covered scope.
    Images,
    /// Manage device resources within the covered scope.
    Devices,
    /// Manage table resources within the covered scope.
    Tables,
}
/// Resource boundary over which a management power is effective.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// One exact domain lifetime.
    Domain(DomainId),
    /// All domain lifetimes, subject to recorded narrow exclusions.
    AllDomains,
    /// One core, indexed from zero.
    Core(usize),
    /// One trusted, single-use launch plan.
    Launch(LaunchId),
}
/// A power paired with its explicit authority boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permission {
    /// Operation family that may be exercised.
    pub power: Power,
    /// Exact target or explicitly admitted range.
    pub scope: Scope,
}

/// Trusted admission's immutable, validated identities, not PCs or stack snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextSpec {
    /// Dispatch role validated by the trusted admission layer.
    pub role: Role,
    /// Nonzero approved entry identity, not a raw program counter.
    pub entry: u64,
    /// Nonzero identity of the validated initial arguments.
    pub arguments: u64,
    /// Nonzero resident stack-allocation token, exclusive among live contexts.
    pub stacks: u64,
    /// Required core feature bitmask.
    pub features: u64,
}
impl ContextSpec {
    /// Describe an ordinary worker using already validated admission tokens.
    pub fn worker(entry: u64, arguments: u64, stacks: u64, features: u64) -> Self {
        Self {
            entry,
            arguments,
            stacks,
            features,
            role: Role::Worker,
        }
    }
    /// Select a handler or idle role without changing the admitted resource identities.
    pub fn with_role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }
    /// Reject missing tokens; physical allocation and type checks belong to admission.
    fn valid(&self) -> bool {
        self.entry != 0 && self.arguments != 0 && self.stacks != 0
    }
}
/// Shared authority and retirement state for every context in one domain.
struct Domain {
    /// Currently held permissions, rechecked on each operation.
    authority: BTreeSet<Permission>,
    /// Maximum permissions receivable before first execution.
    ceiling: BTreeSet<Permission>,
    /// Permanent exclusions that also narrow broad grants.
    dropped: BTreeSet<Permission>,
    /// First activation closes further incoming grants.
    executed: bool,
    /// Retirement tombstone for this exact domain lifetime.
    dead: bool,
}
/// Protected lifecycle metadata, separate from adapter-owned CPU state.
struct Context {
    /// Immutable owning domain.
    domain: DomainId,
    /// Immutable admitted entry and resources.
    spec: ContextSpec,
    /// Activation or retirement state.
    state: State,
    /// Nonwrapping suspension sequence used by exact IRQ return.
    suspension: u64,
    /// Fault occurrence blocking this context's activation.
    pending: Option<u64>,
    /// Fault occurrence currently owned by this recovery handler.
    accepted: Option<u64>,
}
/// Core-local dispatch and interrupt state, never saved in a worker.
struct Core {
    /// Supported feature bitmask.
    features: u64,
    /// Context currently assigned to execute, absent after containment.
    current: Option<ContextId>,
    /// Interrupt delivery enabled.
    ie: bool,
    /// An IRQ episode remains active, including during recovery.
    ia: bool,
    /// Latched containment reason.
    fatal: Option<u8>,
    /// Protected interrupted suspension and captured device source.
    episode: Option<irq::Episode>,
}

/// One protection system; exclusive mutable access serializes every commitment.
/// Provisioning and inspection APIs are trusted host APIs, never guest exports.
pub struct Contexts {
    /// Next fresh scalar identity or context slot candidate.
    next: u64,
    /// Released context slots already advanced to a fresh generation.
    recycled: Vec<ContextId>,
    /// Whether trusted boot provisioning remains open.
    boot: bool,
    /// Domain lifetimes, including retirement tombstones.
    domains: BTreeMap<DomainId, Domain>,
    /// Unreleased context lifetimes and their protected metadata.
    contexts: BTreeMap<ContextId, Context>,
    /// Single-use owner approvals bound to immutable specifications.
    approvals: BTreeMap<ApprovalId, (DomainId, ContextSpec)>,
    /// Per-core features, masks, and active execution.
    cores: Vec<Core>,
    /// Future dispatch destinations, not ownership of accepted events.
    routes: BTreeMap<Route, ContextId>,
    /// Pending and accepted synchronous occurrences.
    faults: BTreeMap<u64, faults::PendingFault>,
    /// Trusted launch contracts awaiting authorized consumption.
    launches: BTreeMap<LaunchId, launch::Launch>,
    /// Protected future lifetimes, excluded from ordinary slot recycling.
    successors: BTreeMap<LaunchId, (ContextId, DomainId, ContextId, ContextSpec)>,
}
impl Contexts {
    /// Start an independent protection system with one feature bitmask per core.
    /// Retained handles from another system must never be imported into this one.
    pub fn new(features: impl IntoIterator<Item = u64>) -> Self {
        Self {
            next: 1,
            recycled: Vec::new(),
            boot: true,
            domains: BTreeMap::new(),
            contexts: BTreeMap::new(),
            approvals: BTreeMap::new(),
            routes: BTreeMap::new(),
            faults: BTreeMap::new(),
            launches: BTreeMap::new(),
            successors: BTreeMap::new(),
            cores: features
                .into_iter()
                .map(|features| Core {
                    features,
                    current: None,
                    ie: false,
                    ia: false,
                    fatal: None,
                    episode: None,
                })
                .collect(),
        }
    }
    /// Allocate a scalar identity without wrapping or changing state on exhaustion.
    fn id(&mut self) -> Result<u64, Status> {
        let id = self.next;
        self.next = self.next.checked_add(1).ok_or(Status::Unavailable)?;
        Ok(id)
    }
    /// Reserve a lifetime, optionally alongside the launch domain's preceding ID.
    /// Only released slots can be recycled; the high half never wraps.
    fn context_id(&mut self, launching: bool) -> Result<ContextId, Status> {
        let slot = self
            .next
            .checked_add(u64::from(launching))
            .ok_or(Status::Unavailable)?;
        if let Some(id) = self.recycled.pop() {
            self.next = slot;
            return Ok(id);
        }
        if slot > u64::from(u32::MAX) {
            return Err(Status::Unavailable);
        }
        self.next = slot + 1;
        Ok(ContextId(slot))
    }

    /// Check that an exact domain lifetime still exists and has not retired.
    pub(crate) fn domain_live(&self, domain: DomainId) -> bool {
        self.domains.get(&domain).is_some_and(|d| !d.dead)
    }
    /// Resolve the admitted stack token for an unreleased context lifetime.
    pub(crate) fn stack_identity(&self, id: ContextId) -> Option<u64> {
        self.contexts.get(&id).map(|worker| worker.spec.stacks)
    }
    /// Trusted boot-only creation with identical initial authority and ceiling.
    pub fn provision_domain(
        &mut self,
        permissions: impl IntoIterator<Item = Permission>,
    ) -> Result<DomainId, Status> {
        if !self.boot {
            return Err(Status::Unavailable);
        }
        let id = DomainId(self.id()?);
        let authority: BTreeSet<_> = permissions.into_iter().collect();
        self.domains.insert(
            id,
            Domain {
                ceiling: authority.clone(),
                authority,
                dropped: BTreeSet::new(),
                executed: false,
                dead: false,
            },
        );
        Ok(id)
    }
    /// Trusted boot-only replacement of an unexecuted domain's ceiling and grants.
    /// Initial grants must fit the ceiling and any permanent exclusions.
    pub fn provision_authority(
        &mut self,
        domain: DomainId,
        ceiling: impl IntoIterator<Item = Permission>,
        initial: impl IntoIterator<Item = Permission>,
    ) -> Result<(), Status> {
        if !self.boot {
            return Err(Status::Unavailable);
        }
        let ceiling: BTreeSet<_> = ceiling.into_iter().collect();
        let initial: BTreeSet<_> = initial.into_iter().collect();
        let d = self.domains.get_mut(&domain).ok_or(Status::Unavailable)?;
        if d.executed
            || !initial
                .iter()
                .all(|p| Self::covers(&ceiling, &d.dropped, *p))
        {
            return Err(Status::Unavailable);
        }
        d.ceiling = ceiling;
        d.authority = initial;
        Ok(())
    }
    /// Delegate currently held permissions within an unexecuted recipient's ceiling.
    /// Inputs are captured scalars; never reread an untrusted request buffer at commitment.
    pub fn grant(&mut self, core: usize, recipient: DomainId, requested: &[Permission]) -> Status {
        self.boot = false;
        let Some(actor) = self.actor(core) else {
            return Status::Unavailable;
        };
        if !requested.iter().all(|p| self.has(actor, p.power, p.scope)) {
            return Status::Unavailable;
        }
        let Some(d) = self.domains.get_mut(&recipient) else {
            return Status::Unavailable;
        };
        if d.dead
            || d.executed
            || !requested
                .iter()
                .all(|p| Self::covers(&d.ceiling, &d.dropped, *p))
        {
            return Status::Unavailable;
        }
        d.authority.extend(requested.iter().copied());
        Status::Success
    }
    /// Resolve a sealed permission against current authority, never the suspension's old scope.
    pub(crate) fn request_permission(
        &mut self,
        core: usize,
        recipient: Option<u64>,
        permission: Permission,
    ) -> bool {
        if let Scope::Domain(d) = permission.scope
            && !self.domain_live(d)
        {
            return false;
        }
        let Some(actor) = self.actor(core) else {
            return false;
        };
        if !self.has(actor, permission.power, permission.scope) {
            return false;
        }
        match recipient {
            Some(raw) => self.grant(core, DomainId(raw), &[permission]) == Status::Success,
            None => self.drop_authority(core, &[permission]) == Status::Success,
        }
    }

    /// Permanently surrender scopes for all sibling contexts, including saved ones.
    /// Earlier independent delegations remain effective in their recipients.
    pub fn drop_authority(&mut self, core: usize, requested: &[Permission]) -> Status {
        self.boot = false;
        let Some(actor) = self.actor(core) else {
            return Status::Unavailable;
        };
        let d = self.domains.get_mut(&actor).unwrap();
        for p in requested {
            d.authority.remove(p);
            d.ceiling.remove(p);
            d.dropped.insert(*p);
        }
        Status::Success
    }
    /// Trusted boot-only publication of a suspended context, without guest authority checks.
    pub fn provision_context(
        &mut self,
        domain: DomainId,
        spec: ContextSpec,
    ) -> Result<ContextId, Status> {
        if !self.boot {
            return Err(Status::Unavailable);
        }
        self.publish(domain, spec)
    }
    /// Publish only valid tokens in a live domain with no live stack-token alias.
    fn publish(&mut self, domain: DomainId, spec: ContextSpec) -> Result<ContextId, Status> {
        if !spec.valid()
            || !self.domains.get(&domain).is_some_and(|d| !d.dead)
            || self
                .contexts
                .values()
                .any(|w| w.state != State::Terminated && w.spec.stacks == spec.stacks)
        {
            return Err(Status::Unavailable);
        }
        let id = self.context_id(false)?;
        self.contexts.insert(
            id,
            Context {
                domain,
                spec,
                state: State::Suspended,
                suspension: 0,
                pending: None,
                accepted: None,
            },
        );
        Ok(id)
    }
    /// Trusted boot-only activation on an empty core; does not grant scheduling power.
    pub fn bootstrap(&mut self, core: usize, context: ContextId) -> Result<(), Status> {
        if !self.boot
            || !self.cores.get(core).is_some_and(|c| c.current.is_none())
            || !self.eligible(core, context)
        {
            return Err(Status::Unavailable);
        }
        self.activate(core, context);
        Ok(())
    }
    /// Close the trusted provisioning phase; operations also close it on first use.
    pub fn finish_boot(&mut self) {
        self.boot = false;
    }
    /// Identify the live running domain, refusing contained cores and retired actors.
    fn actor(&self, core: usize) -> Option<DomainId> {
        let c = self.cores.get(core)?;
        if c.fatal.is_some() {
            return None;
        }
        let w = self.contexts.get(&c.current?)?;
        (w.state == State::Running && !self.domains.get(&w.domain)?.dead).then_some(w.domain)
    }
    /// Revalidate the exact domain lifetime and scoped authority at commitment.
    pub(crate) fn permits(&self, actor: DomainId, power: Power, scope: Scope) -> bool {
        if let Scope::Domain(target) = scope
            && !self.domain_live(target)
        {
            return false;
        }
        self.has(actor, power, scope)
    }

    /// Check current domain authority rather than authority saved with a suspension.
    fn has(&self, actor: DomainId, power: Power, scope: Scope) -> bool {
        self.domains.get(&actor).is_some_and(|d| {
            !d.dead && Self::covers(&d.authority, &d.dropped, Permission { power, scope })
        })
    }
    /// Apply broad-domain coverage and exclusions, including holes in a requested broad grant.
    fn covers(set: &BTreeSet<Permission>, dropped: &BTreeSet<Permission>, p: Permission) -> bool {
        let covered = set.contains(&p)
            || (matches!(p.scope, Scope::Domain(_))
                && set.contains(&Permission {
                    power: p.power,
                    scope: Scope::AllDomains,
                }));
        covered
            && !dropped.iter().any(|d| {
                d.power == p.power
                    && (d.scope == p.scope
                        || (d.scope == Scope::AllDomains && matches!(p.scope, Scope::Domain(_)))
                        || (p.scope == Scope::AllDomains && matches!(d.scope, Scope::Domain(_))))
            })
    }
    /// Check suspension, fault freedom, live ownership, and core feature compatibility.
    fn eligible(&self, core: usize, context: ContextId) -> bool {
        let Some(c) = self.cores.get(core) else {
            return false;
        };
        self.contexts.get(&context).is_some_and(|w| {
            w.state == State::Suspended
                && w.pending.is_none()
                && w.spec.features & !c.features == 0
                && !self.domains[&w.domain].dead
        })
    }
    /// Commit a prevalidated activation and permanently close the domain's grant window.
    fn activate(&mut self, core: usize, context: ContextId) {
        let w = self.contexts.get_mut(&context).unwrap();
        w.state = State::Running;
        self.domains.get_mut(&w.domain).unwrap().executed = true;
        self.cores[core].current = Some(context);
    }
    /// Inspect an unreleased lifetime's state through the trusted simulator interface.
    pub fn state(&self, context: ContextId) -> Option<State> {
        self.contexts.get(&context).map(|w| w.state)
    }
    /// Inspect the core's assigned context; this is not a guest snapshot interface.
    pub fn current(&self, core: usize) -> Option<ContextId> {
        self.cores.get(core).and_then(|c| c.current)
    }
    /// Bind the current owner's single-use approval to an already validated specification.
    /// The adapter must validate admission tokens before presenting this request.
    pub fn approve_context(
        &mut self,
        core: usize,
        spec: ContextSpec,
    ) -> Result<ApprovalId, Status> {
        self.boot = false;
        let domain = self.actor(core).ok_or(Status::Unavailable)?;
        if !spec.valid() {
            return Err(Status::Unavailable);
        }
        let id = ApprovalId(self.id()?);
        self.approvals.insert(id, (domain, spec));
        Ok(id)
    }
    /// Consume owner approval only after authorized publication of a suspended context.
    /// Cross-domain creators need explicit creation power; neither path grants scheduling power.
    pub fn create_context(
        &mut self,
        core: usize,
        approval: ApprovalId,
    ) -> Result<ContextId, Status> {
        self.boot = false;
        let actor = self.actor(core).ok_or(Status::Unavailable)?;
        let (domain, spec) = self
            .approvals
            .get(&approval)
            .cloned()
            .ok_or(Status::Unavailable)?;
        if actor != domain && !self.has(actor, Power::CreateContext, Scope::Domain(domain)) {
            return Err(Status::Unavailable);
        }
        let id = self.publish(domain, spec)?;
        self.approvals.remove(&approval);
        Ok(id)
    }
    /// Dispatch an eligible target using current scheduling authority, outside IRQ episodes.
    /// Refusal preserves masks; successful dispatch enables interrupt delivery.
    pub fn switch(&mut self, core: usize, target: ContextId) -> Transition {
        self.boot = false;
        let Some(actor) = self.actor(core) else {
            return Transition::Stayed(Status::Unavailable);
        };
        if self.cores[core].ia {
            return Transition::Stayed(Status::Unavailable);
        }
        let Some(w) = self.contexts.get(&target) else {
            return Transition::Stayed(Status::Unavailable);
        };
        if !self.has(actor, Power::Schedule, Scope::Domain(w.domain)) {
            return Transition::Stayed(Status::Unavailable);
        }
        if w.state == State::Terminated {
            return Transition::Stayed(Status::Terminated);
        }
        if !self.ordinary_eligible(core, target) {
            return Transition::Stayed(Status::Unavailable);
        }
        self.dispatch_ordinary(core, target)
    }

    /// SWITCH and YIELD enable delivery on commit, unlike internal recovery handoffs.
    fn dispatch_ordinary(&mut self, core: usize, target: ContextId) -> Transition {
        let result = self.transfer(core, target);
        if matches!(result, Transition::Transferred { .. }) {
            self.cores[core].ie = true;
        }
        result
    }

    /// Suspend the outgoing context and activate a prevalidated target without changing masks.
    /// Suspension-sequence exhaustion contains the core rather than reusing a continuation.
    fn transfer(&mut self, core: usize, target: ContextId) -> Transition {
        let from = self.cores[core].current.unwrap();
        let w = self.contexts.get_mut(&from).unwrap();
        let Some(next) = w.suspension.checked_add(1) else {
            return self.fatal(core, 2);
        };
        w.suspension = next;
        w.state = State::Suspended;
        self.activate(core, target);
        Transition::Transferred { from, to: target }
    }
}

#[path = "contexts/lifecycle.rs"]
mod lifecycle;
pub use lifecycle::{FatalReason, Role, Route, Withdrawal};
#[path = "contexts/faults.rs"]
mod faults;
pub use faults::{EventField, EventRead, Fault, Repair, Resolution};
#[path = "contexts/irq.rs"]
mod irq;
#[path = "contexts/launch.rs"]
mod launch;

#[cfg(test)]
#[path = "contexts/authority_tests.rs"]
mod authority_tests;

#[cfg(test)]
#[path = "contexts/lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
#[path = "contexts/fault_tests.rs"]
mod fault_tests;

#[cfg(test)]
#[path = "contexts/irq_tests.rs"]
mod irq_tests;

#[cfg(test)]
#[path = "contexts/boundary_tests.rs"]
mod boundary_tests;

#[cfg(test)]
#[path = "contexts/launch_tests.rs"]
mod launch_tests;

/// Regression checks for creation approvals and exact recovery continuation return.
#[cfg(test)]
mod tests {
    use super::*;

    /// Exact IRQ return remains valid after recovery consumes its synchronous event.
    #[test]
    fn irq_return_resumes_preempted_recovery_even_after_disposition() {
        let mut m = Contexts::new([0]);
        let d = m.provision_domain([]).unwrap();
        let ie = Permission {
            power: Power::InterruptEnable,
            scope: Scope::Core(0),
        };
        m.provision_authority(d, [ie], [ie]).unwrap();
        let w = m
            .provision_context(d, ContextSpec::worker(1, 1, 1, 0))
            .unwrap();
        let r = m
            .provision_context(d, ContextSpec::worker(2, 2, 2, 0).with_role(Role::Recovery))
            .unwrap();
        let h = m
            .provision_context(d, ContextSpec::worker(3, 3, 3, 0).with_role(Role::Irq(0)))
            .unwrap();
        m.provision_route(Route::Fault(d), r).unwrap();
        m.provision_route(Route::Irq(0), h).unwrap();
        m.bootstrap(0, w).unwrap();
        m.exchange_ie(0, 1).unwrap();
        m.raise_fault(0, Fault::physical(0, 0, true));
        let event = m.event_read(0, EventField::Occurrence).value;
        m.resolve_fault(0, event, Resolution::Retry, Repair::Complete);
        assert_eq!(
            m.request_irq(0, 0),
            Transition::Transferred { from: r, to: h }
        );
        assert_eq!(m.irq_return(0), Transition::Transferred { from: h, to: r });
    }

    /// Consuming an approval creates a suspended worker but grants no scheduling authority.
    #[test]
    fn c1_creation_approval_is_single_use_and_activation_is_exclusive() {
        let mut m = Contexts::new([0, 0]);
        let d = m.provision_domain([]).unwrap();
        let root = m
            .provision_context(d, ContextSpec::worker(1, 2, 3, 0))
            .unwrap();
        m.bootstrap(0, root).unwrap();
        let a = m
            .approve_context(0, ContextSpec::worker(4, 5, 6, 0))
            .unwrap();
        let w = m.create_context(0, a).unwrap();
        assert_eq!(m.create_context(0, a), Err(Status::Unavailable));
        assert_eq!(m.state(w), Some(State::Suspended));
        // Owning a context is not scheduling authority.
        assert_eq!(m.switch(0, w), Transition::Stayed(Status::Unavailable));
    }
}
