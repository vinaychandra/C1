//! Trusted launch admission followed by authority-checked domain creation.
//!
//! [`Contexts::admit_launch`] records an externally validated contract, even after
//! boot. [`Contexts::create_domain`] consumes it only when the current actor holds
//! launch-scoped authority, publishing an empty-authority domain and suspended root.

use super::*;

/// Immutable admission contract consumed only after successful domain publication.
#[derive(Clone)]
pub(super) struct Launch {
    /// Maximum incoming grants before the new domain first executes.
    ceiling: BTreeSet<Permission>,
    /// Approved ordinary root and its exclusive stack-allocation token.
    root: ContextSpec,
    /// Optional designated scheduler installed for the new root.
    scheduler: Option<ContextId>,
}
impl Contexts {
    /// Reserve identifiers without publishing a domain, root or admitted launch.
    pub(crate) fn reserve_successor(
        &mut self,
        predecessor: ContextId,
    ) -> Result<(LaunchId, DomainId, ContextId), Status> {
        let old = self.contexts.get(&predecessor).ok_or(Status::Unavailable)?;
        if !self.boot
            || old.spec.role != Role::Worker
            || old.state == State::Terminated
            || !self.domain_live(old.domain)
            || self.successors.values().any(|r| r.0 == predecessor)
        {
            return Err(Status::Unavailable);
        }
        let root = ContextId(
            predecessor
                .raw()
                .checked_add(1 << 32)
                .ok_or(Status::Unavailable)?,
        );
        let next = self.next.checked_add(2).ok_or(Status::Unavailable)?;
        let launch = LaunchId(self.next);
        let domain = DomainId(self.next + 1);
        let spec = ContextSpec::worker(launch.raw(), domain.raw(), old.spec.stacks, 0);
        self.next = next;
        self.successors
            .insert(launch, (predecessor, domain, root, spec));
        Ok((launch, domain, root))
    }

    /// Admit the reserved root only after the predecessor's domain and slot are gone.
    pub(crate) fn admit_successor(
        &mut self,
        launch: LaunchId,
        scheduler: ContextId,
    ) -> Result<ContextSpec, Status> {
        let (old, _, _, spec) = self.successors.get(&launch).ok_or(Status::Unavailable)?;
        if self.contexts.contains_key(old)
            || self.launches.contains_key(&launch)
            || !self.contexts.get(&scheduler).is_some_and(|w| {
                w.state != State::Terminated
                    && w.spec.role == Role::Worker
                    && self.domain_live(w.domain)
            })
        {
            return Err(Status::Unavailable);
        }
        let spec = spec.clone();
        self.launches.insert(
            launch,
            Launch {
                ceiling: BTreeSet::new(),
                root: spec.clone(),
                scheduler: Some(scheduler),
            },
        );
        Ok(spec)
    }
    /// Trusted admission hook, not a guest request. The host has verified the
    /// exact package, entry, argument types, resident stacks and launch contract.
    /// May be used after boot for newly approved offline translations.
    pub fn admit_launch(
        &mut self,
        ceiling: impl IntoIterator<Item = Permission>,
        root: ContextSpec,
        scheduler: Option<ContextId>,
    ) -> Result<LaunchId, Status> {
        if !root.valid() || root.role != Role::Worker {
            return Err(Status::Unavailable);
        }
        let id = LaunchId(self.id()?);
        self.launches.insert(
            id,
            Launch {
                ceiling: ceiling.into_iter().collect(),
                root,
                scheduler,
            },
        );
        Ok(id)
    }
    /// Atomic convenience composition of DOMAIN.CREATE and its approved initial
    /// CONTEXT.CREATE. No implicit management powers follow from creation.
    pub fn create_domain(
        &mut self,
        core: usize,
        plan: LaunchId,
    ) -> Result<(DomainId, ContextId), Status> {
        self.boot = false;
        let actor = self.actor(core).ok_or(Status::Unavailable)?;
        if !self.has(actor, Power::CreateDomain, Scope::Launch(plan)) {
            return Err(Status::Unavailable);
        }
        let launch = self
            .launches
            .get(&plan)
            .cloned()
            .ok_or(Status::Unavailable)?;
        if self
            .contexts
            .values()
            .any(|w| w.state != State::Terminated && w.spec.stacks == launch.root.stacks)
        {
            return Err(Status::Unavailable);
        }
        if let Some(s) = launch.scheduler
            && !self.contexts.get(&s).is_some_and(|w| {
                w.state != State::Terminated
                    && w.spec.role == Role::Worker
                    && !self.domains[&w.domain].dead
            })
        {
            return Err(Status::Unavailable);
        }
        // Reserve both identities before publication so exhaustion changes nothing.
        let (domain, context) = if let Some((_, domain, root, _)) = self.successors.get(&plan) {
            (*domain, *root)
        } else {
            (DomainId(self.next), self.context_id(true)?)
        };
        self.domains.insert(
            domain,
            Domain {
                authority: BTreeSet::new(),
                ceiling: launch.ceiling,
                dropped: BTreeSet::new(),
                executed: false,
                dead: false,
            },
        );
        self.contexts.insert(
            context,
            Context {
                domain,
                spec: launch.root,
                state: State::Suspended,
                suspension: 0,
                pending: None,
                accepted: None,
            },
        );
        if let Some(s) = launch.scheduler {
            self.routes.insert(Route::Scheduler(context), s);
        }
        self.launches.remove(&plan);
        self.successors.remove(&plan);
        Ok((domain, context))
    }
}
