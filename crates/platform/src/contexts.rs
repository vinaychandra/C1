//! Protected context transitions. See `contexts/README.md` for the host boundary.

use std::collections::{BTreeMap, BTreeSet};

macro_rules! identity {
    ($($name:ident),*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u64);
        impl $name { pub fn raw(self) -> u64 { self.0 } }
    )*};
}
identity!(DomainId, ContextId, ApprovalId, LaunchId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Status {
    Success = 0,
    Unavailable = 1,
    Terminated = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Suspended,
    Terminated,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    Stayed(Status),
    Transferred { from: ContextId, to: ContextId },
    Fatal(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Power {
    Schedule,
    CreateContext,
    CreateDomain,
    Terminate,
    Release,
    Routes,
    InterruptEnable,
    Images,
    Devices,
    Tables,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Domain(DomainId),
    AllDomains,
    Core(usize),
    Launch(LaunchId),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Permission {
    pub power: Power,
    pub scope: Scope,
}

/// Trusted admission's immutable, validated identities, not PCs or stack snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextSpec {
    pub role: Role,
    pub entry: u64,
    pub arguments: u64,
    pub stacks: u64,
    pub features: u64,
}
impl ContextSpec {
    pub fn worker(entry: u64, arguments: u64, stacks: u64, features: u64) -> Self {
        Self {
            entry,
            arguments,
            stacks,
            features,
            role: Role::Worker,
        }
    }
    pub fn with_role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }
    fn valid(&self) -> bool {
        self.entry != 0 && self.arguments != 0 && self.stacks != 0
    }
}
struct Domain {
    authority: BTreeSet<Permission>,
    ceiling: BTreeSet<Permission>,
    dropped: BTreeSet<Permission>,
    executed: bool,
    dead: bool,
}
struct Context {
    domain: DomainId,
    spec: ContextSpec,
    state: State,
    suspension: u64,
    pending: Option<u64>,
    accepted: Option<u64>,
}
struct Core {
    features: u64,
    current: Option<ContextId>,
    ie: bool,
    ia: bool,
    fatal: Option<u8>,
    episode: Option<irq::Episode>,
}

/// One protection system; exclusive mutable access serializes every commitment.
/// Provisioning and inspection APIs are trusted host APIs, never guest exports.
pub struct Contexts {
    next: u64,
    recycled: Vec<ContextId>,
    boot: bool,
    domains: BTreeMap<DomainId, Domain>,
    contexts: BTreeMap<ContextId, Context>,
    approvals: BTreeMap<ApprovalId, (DomainId, ContextSpec)>,
    cores: Vec<Core>,
    routes: BTreeMap<Route, ContextId>,
    faults: BTreeMap<u64, faults::PendingFault>,
    launches: BTreeMap<LaunchId, launch::Launch>,
}
impl Contexts {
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

    pub(crate) fn domain_live(&self, domain: DomainId) -> bool {
        self.domains.get(&domain).is_some_and(|d| !d.dead)
    }
    pub(crate) fn stack_identity(&self, id: ContextId) -> Option<u64> {
        self.contexts.get(&id).map(|worker| worker.spec.stacks)
    }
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
    /// Inputs are captured scalar permissions; never reread an untrusted request buffer.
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

    fn has(&self, actor: DomainId, power: Power, scope: Scope) -> bool {
        self.domains.get(&actor).is_some_and(|d| {
            !d.dead && Self::covers(&d.authority, &d.dropped, Permission { power, scope })
        })
    }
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
    fn activate(&mut self, core: usize, context: ContextId) {
        let w = self.contexts.get_mut(&context).unwrap();
        w.state = State::Running;
        self.domains.get_mut(&w.domain).unwrap().executed = true;
        self.cores[core].current = Some(context);
    }
    pub fn state(&self, context: ContextId) -> Option<State> {
        self.contexts.get(&context).map(|w| w.state)
    }
    pub fn current(&self, core: usize) -> Option<ContextId> {
        self.cores.get(core).and_then(|c| c.current)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
