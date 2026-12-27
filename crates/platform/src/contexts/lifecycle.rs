//! Role-aware routes, retirement, and core-local containment.
//!
//! [`Contexts::yield_now`] follows a registered scheduler route without creating
//! new authority. [`Contexts::exit`] retires first, then selects a scheduler or
//! local idle destination; missing mandatory destinations stop issue.

use super::*;

/// Trusted CPU containment reports, not guest-selectable trap causes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FatalReason {
    /// Unclassified trusted containment report.
    Unspecified = 0,
    /// Outgoing execution lacks a valid protected context.
    InvalidOutgoing = 1,
    /// State preservation or a nonwrapping continuation counter failed.
    Preservation = 2,
    /// A mandatory dispatch route cannot be used.
    MandatoryRoute = 3,
    /// Loading the selected handler failed.
    HandlerLoad = 4,
    /// Handler state does not permit the requested nonreturning path.
    HandlerState = 5,
    /// Boot state refers to an invalid address.
    BootAddress = 8,
    /// Reading boot state failed.
    BootRead = 9,
    /// Boot state failed validation.
    BootState = 10,
    /// The active IRQ continuation or its required recovery was lost.
    LostIrqContinuation = 11,
    /// Retirement left no eligible scheduler or local idle context.
    NoRetirementDestination = 12,
}

/// Immutable admission role constraining how a context may be dispatched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Ordinary schedulable execution, including scheduler code.
    Worker,
    /// Same-domain synchronous fault handler.
    Recovery,
    /// Persistent IRQ handler pinned to this zero-based core index.
    Irq(usize),
    /// Retirement fallback pinned to this zero-based core index.
    Idle(usize),
}
/// Dispatch registration key; a route never grants general scheduling authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Route {
    /// Scheduler destination for one outgoing context lifetime.
    Scheduler(ContextId),
    /// Optional recovery destination for one domain lifetime.
    Fault(DomainId),
    /// Persistent interrupt handler for a core.
    Irq(usize),
    /// Core-local fallback when no designated scheduler is eligible.
    Idle(usize),
    /// Ordinary scheduler selected by final IRQ scheduling on a core.
    IrqScheduler(usize),
}
/// Trusted resource subsystem evidence; never supplied by guest operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Withdrawal {
    /// Resource withdrawal has not completed; retirement must refuse.
    Pending,
    /// The trusted adapter completed withdrawal under the same serialized commitment.
    Complete,
}

impl Contexts {
    /// Stop issue on one core after a trusted preservation, load, or routing failure.
    pub fn contain(&mut self, core: usize, reason: FatalReason) -> Transition {
        self.boot = false;
        self.fatal(core, reason as u8)
    }
    /// Add role checks to basic eligibility, excluding IRQ entries and idle recovery handlers.
    pub(super) fn ordinary_eligible(&self, core: usize, target: ContextId) -> bool {
        self.eligible(core, target)
            && matches!(
                self.contexts[&target].spec.role,
                Role::Worker | Role::Recovery | Role::Idle(_)
            )
            && match self.contexts[&target].spec.role {
                Role::Idle(c) => c == core,
                Role::Recovery => self.contexts[&target].accepted.is_some(),
                _ => true,
            }
    }
    /// Validate destination role and route affinity without promising immediate availability.
    fn route_valid(&self, route: Route, target: ContextId) -> bool {
        let Some(t) = self.contexts.get(&target) else {
            return false;
        };
        if t.state == State::Terminated {
            return false;
        }
        match route {
            Route::Scheduler(w) => {
                self.contexts.contains_key(&w) && w != target && t.spec.role == Role::Worker
            }
            Route::Fault(d) => {
                self.domains.get(&d).is_some_and(|d| !d.dead)
                    && t.domain == d
                    && t.spec.role == Role::Recovery
            }
            Route::Irq(c) => {
                self.cores
                    .get(c)
                    .is_some_and(|k| t.spec.features & !k.features == 0)
                    && t.spec.role == Role::Irq(c)
            }
            Route::Idle(c) => {
                self.cores
                    .get(c)
                    .is_some_and(|k| t.spec.features & !k.features == 0)
                    && t.spec.role == Role::Idle(c)
            }
            Route::IrqScheduler(c) => {
                self.cores
                    .get(c)
                    .is_some_and(|k| t.spec.features & !k.features == 0)
                    && t.spec.role == Role::Worker
            }
        }
    }
    /// Install a role-checked route during trusted boot, without guest permission checks.
    pub fn provision_route(&mut self, route: Route, target: ContextId) -> Result<(), Status> {
        if !self.boot || !self.route_valid(route, target) {
            return Err(Status::Unavailable);
        }
        self.routes.insert(route, target);
        Ok(())
    }
    /// Change future routing under current route and destination authority.
    /// Only owners change fault registration; accepted events retain their handler.
    pub fn bind_route(&mut self, core: usize, route: Route, target: Option<ContextId>) -> Status {
        self.boot = false;
        let Some(actor) = self.actor(core) else {
            return Status::Unavailable;
        };
        let scope = match route {
            Route::Fault(d) => {
                if actor != d {
                    return Status::Unavailable;
                }
                Scope::Domain(d)
            }
            Route::Scheduler(w) => {
                let Some(w) = self.contexts.get(&w) else {
                    return Status::Unavailable;
                };
                Scope::Domain(w.domain)
            }
            Route::Irq(c) | Route::Idle(c) | Route::IrqScheduler(c) => Scope::Core(c),
        };
        if !matches!(route, Route::Fault(_)) && !self.has(actor, Power::Routes, scope) {
            return Status::Unavailable;
        }
        if let Route::Irq(c) | Route::Idle(c) | Route::IrqScheduler(c) = route
            && self.cores.get(c).is_none_or(|c| c.ia)
        {
            return Status::Unavailable;
        }
        let Some(target) = target else {
            if !matches!(route, Route::Fault(_)) {
                return Status::Unavailable;
            }
            self.routes.remove(&route);
            return Status::Success;
        };
        if !self.route_valid(route, target) {
            return Status::Unavailable;
        }
        let t = &self.contexts[&target];
        if actor != t.domain && !self.has(actor, Power::Schedule, Scope::Domain(t.domain)) {
            return Status::Unavailable;
        }
        // Do not replace a mandatory destination with an already occupied one.
        if !matches!(route, Route::Fault(_)) && t.state != State::Suspended {
            return Status::Unavailable;
        }
        self.routes.insert(route, target);
        Status::Success
    }
    /// Inspect core-local `(interrupt_enabled, irq_active)` through the trusted host API.
    pub fn masks(&self, core: usize) -> Option<(bool, bool)> {
        self.cores.get(core).map(|c| (c.ie, c.ia))
    }
    /// Inspect the core's latched containment reason, if any.
    pub fn fatal_reason(&self, core: usize) -> Option<u8> {
        self.cores.get(core).and_then(|c| c.fatal)
    }
    /// Clear the core's execution assignment and delivery enable without touching other cores.
    pub(super) fn fatal(&mut self, core: usize, reason: u8) -> Transition {
        if let Some(c) = self.cores.get_mut(core) {
            c.fatal = Some(reason);
            c.current = None;
            c.ie = false;
        }
        Transition::Fatal(reason)
    }
    /// Dispatch only the caller's designated scheduler, refusing during an active IRQ episode.
    pub fn yield_now(&mut self, core: usize) -> Transition {
        self.boot = false;
        if self.actor(core).is_none() {
            return Transition::Stayed(Status::Unavailable);
        }
        if self.cores[core].ia {
            return Transition::Stayed(Status::Unavailable);
        }
        let from = self.current(core).unwrap();
        let Some(&target) = self.routes.get(&Route::Scheduler(from)) else {
            return Transition::Stayed(Status::Unavailable);
        };
        if !self.ordinary_eligible(core, target) {
            return Transition::Stayed(Status::Unavailable);
        }
        self.dispatch_ordinary(core, target)
    }
    /// Retire a context and detach faults; a retiring handler also retires its accepted worker.
    pub(super) fn retire_context(&mut self, context: ContextId) {
        let Some(w) = self.contexts.get_mut(&context) else {
            return;
        };
        w.state = State::Terminated;
        let pending = w.pending.take();
        let accepted = w.accepted.take();
        if let Some(event) = pending
            && let Some(f) = self.faults.remove(&event)
            && let Some(handler) = f.handler
            && let Some(h) = self.contexts.get_mut(&handler)
        {
            h.accepted = None;
        }
        if let Some(event) = accepted
            && let Some(f) = self.faults.remove(&event)
        {
            if let Some(w) = self.contexts.get_mut(&f.worker) {
                w.pending = None;
            }
            self.retire_context(f.worker);
        }
    }
    /// Choose the outgoing context's scheduler, then local idle, or contain the core.
    /// A successful mandatory handoff enables interrupt delivery.
    pub(super) fn retirement_destination(&mut self, core: usize, from: ContextId) -> Transition {
        let target = [
            self.routes.get(&Route::Scheduler(from)),
            self.routes.get(&Route::Idle(core)),
        ]
        .into_iter()
        .flatten()
        .copied()
        .find(|&t| self.ordinary_eligible(core, t));
        let Some(to) = target else {
            return self.fatal(core, 0x0c);
        };
        self.activate(core, to);
        self.cores[core].ie = true;
        Transition::Transferred { from, to }
    }
    /// EXIT and legitimate root return share this nonreturning transition.
    pub fn exit(&mut self, core: usize) -> Transition {
        self.boot = false;
        if self.actor(core).is_none() {
            return self.fatal(core, 0x01);
        }
        let from = self.current(core).unwrap();
        if self.contexts[&from].spec.role != Role::Worker {
            return self.fatal(core, 0x05);
        }
        self.retire_context(from);
        self.retirement_destination(core, from)
    }
    /// Release an authorized terminated lifetime and recycle only a fresh generation.
    /// Generation exhaustion permanently removes the slot from reuse.
    pub fn release_context(&mut self, core: usize, target: ContextId) -> Status {
        self.boot = false;
        let Some(actor) = self.actor(core) else {
            return Status::Unavailable;
        };
        let Some(w) = self.contexts.get(&target) else {
            return Status::Unavailable;
        };
        if w.state != State::Terminated || !self.has(actor, Power::Release, Scope::Domain(w.domain))
        {
            return Status::Unavailable;
        }
        self.contexts.remove(&target);
        if let Some(fresh) = target.raw().checked_add(1 << 32)
            && !self.successors.values().any(|r| r.2 == ContextId(fresh))
        {
            self.recycled.push(ContextId(fresh));
        }
        Status::Success
    }
    /// Resolve only a live, currently authorized domain lifetime. The native
    /// adapter refuses retirement during IRQ episodes rather than destroying a
    /// protected continuation. No state changes before resource withdrawal.
    pub(crate) fn retirement_target(&self, core: usize, raw: u64) -> Option<DomainId> {
        let actor = self.actor(core)?;
        if self.cores.iter().any(|c| c.ia) {
            return None;
        }
        self.domains.keys().copied().find(|&d| {
            d.raw() == raw
                && self.domain_live(d)
                && self.has(actor, Power::Terminate, Scope::Domain(d))
        })
    }

    /// Retire every context in an authorized domain after trusted resource withdrawal.
    /// Caller must serialize withdrawal with this commitment and inspect affected cores:
    /// success does not imply that the invoking context is still running.
    pub fn retire_domain(
        &mut self,
        core: usize,
        domain: DomainId,
        withdrawal: Withdrawal,
    ) -> Status {
        self.boot = false;
        let Some(actor) = self.actor(core) else {
            return Status::Unavailable;
        };
        if withdrawal != Withdrawal::Complete
            || !self.has(actor, Power::Terminate, Scope::Domain(domain))
            || !self.domains.get(&domain).is_some_and(|d| !d.dead)
        {
            return Status::Unavailable;
        }
        self.domains.get_mut(&domain).unwrap().dead = true;
        let victims: Vec<_> = self
            .contexts
            .iter()
            .filter_map(|(&id, w)| (w.domain == domain).then_some(id))
            .collect();
        for id in victims {
            self.retire_context(id);
        }
        for c in 0..self.cores.len() {
            if let Some(w) = self.current(c)
                && self.contexts[&w].state == State::Terminated
            {
                if self.cores[c].ia {
                    self.fatal(c, 0x0b);
                } else {
                    self.retirement_destination(c, w);
                }
            }
        }
        Status::Success
    }
}
