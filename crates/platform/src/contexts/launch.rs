use super::*;

#[derive(Clone)]
pub(super) struct Launch {
    ceiling: BTreeSet<Permission>,
    root: ContextSpec,
    scheduler: Option<ContextId>,
}
impl Contexts {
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
        let next = self.next.checked_add(2).ok_or(Status::Unavailable)?;
        let domain = DomainId(self.next);
        let context = ContextId(self.next + 1);
        self.next = next;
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
        Ok((domain, context))
    }
}
