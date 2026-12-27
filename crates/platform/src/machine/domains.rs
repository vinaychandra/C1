//! Native launch and routing requests; host approval captures executable state.
use super::*;

/// A protected domain launch paired with an already initialized root CPU.
struct LaunchPlan<'a> {
    /// Context service's one-use launch identity.
    launch: LaunchId,
    /// Root worker manifest and exclusive stack identity.
    spec: ContextSpec,
    /// Root CPU moved into the resident map only after domain publication.
    cpu: Cpu<'a>,
    /// Admitted native image for root instruction fetch.
    image: &'a Image,
    /// Root operand capacity in eight-byte slots.
    capacity: usize,
    /// Enabled CPU features used for native validation.
    features: u64,
}
/// Launch approvals and trusted root lookup for domains created through native requests.
#[derive(Default)]
pub(super) struct Plans<'a> {
    /// Unconsumed launch plans indexed by raw launch ID.
    pending: BTreeMap<u64, LaunchPlan<'a>>,
    /// Raw created-domain identity to its original root context.
    roots: BTreeMap<u64, ContextId>,
}

impl<'a> Machine<'a> {
    /// Trusted admission of an immutable launch plus its fully initialized CPU.
    /// The launch ID carries no authority: commitment checks the caller's scope.
    #[expect(
        clippy::too_many_arguments,
        reason = "trusted launch admission captures the complete executable"
    )]
    pub fn approve_domain_launch(
        &mut self,
        ceiling: impl IntoIterator<Item = Permission>,
        spec: ContextSpec,
        scheduler: Option<ContextId>,
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
    ) -> Result<LaunchId, String> {
        if spec.role != Role::Worker
            || config.control_bytes == 0
            || config.operand_bytes == 0
            || image.required & !spec.features != 0
            || spec.features & !config.features != 0
            || scheduler.is_some_and(|id| !self.residents.contains_key(&id))
        {
            return Err("unsupported launch role, features or scheduler".into());
        }
        let capacity = config.operand_bytes / 8;
        let features = config.features;
        let cpu = Cpu::with_config(image, export, args, config)?;
        let launch = self
            .contexts
            .admit_launch(ceiling, spec.clone(), scheduler)
            .map_err(|s| format!("{s:?}"))?;
        self.domains.pending.insert(
            launch.raw(),
            LaunchPlan {
                launch,
                spec,
                cpu,
                image,
                capacity,
                features,
            },
        );
        Ok(launch)
    }

    /// Trusted lookup only, not an architectural disclosure or scheduling grant.
    pub fn created_domain_root(&self, domain: u64) -> Option<ContextId> {
        let id = *self.domains.roots.get(&domain)?;
        let resident = self.residents.get(&id)?;
        (self.contexts.domain_live(resident.domain)
            && self
                .contexts
                .state(id)
                .is_some_and(|state| state != State::Terminated))
        .then_some(id)
    }

    /// Publish an approved root or bind a future dispatch route after live identity checks.
    pub(super) fn domains_request(
        &mut self,
        id: ContextId,
        form: u16,
        args: &[u64],
    ) -> Result<u64, Status> {
        match (form, args) {
            (0x01, [raw]) => {
                let plan = self.domains.pending.get(raw).ok_or(Status::Unavailable)?;
                // Retired residents still retain their stack backing until release.
                if self
                    .residents
                    .keys()
                    .any(|id| self.contexts.stack_identity(*id) == Some(plan.spec.stacks))
                {
                    return Err(Status::Unavailable);
                }
                let next = self
                    .next_instance
                    .checked_sub(1)
                    .ok_or(Status::Unavailable)?;
                let (domain, root) = self.contexts.create_domain(0, plan.launch)?;
                let plan = self.domains.pending.remove(raw).unwrap();
                let instance = InstanceId(self.next_instance);
                self.next_instance = next;
                self.residents.insert(
                    root,
                    Resident {
                        memory: None,
                        cpu: plan.cpu,
                        instance,
                        image: plan.image,
                        domain,
                        capacity: plan.capacity,
                        features: plan.features,
                        role: plan.spec.role,
                    },
                );
                self.domains.roots.insert(domain.raw(), root);
                Ok(domain.raw())
            }
            (0x23, [kind, subject, target]) => {
                let actor = self.residents.get(&id).ok_or(Status::Unavailable)?.domain;
                let route = match kind {
                    0 => {
                        let worker = self.resident_id(*subject).ok_or(Status::Unavailable)?;
                        if self
                            .contexts
                            .state(worker)
                            .is_none_or(|s| s == State::Terminated)
                            || !self.contexts.domain_live(self.residents[&worker].domain)
                        {
                            return Err(Status::Unavailable);
                        }
                        Route::Scheduler(worker)
                    }
                    1 if *subject == actor.raw() => Route::Fault(actor),
                    2 => Route::Irq(usize::try_from(*subject).map_err(|_| Status::Unavailable)?),
                    3 => Route::Idle(usize::try_from(*subject).map_err(|_| Status::Unavailable)?),
                    4 => Route::IrqScheduler(
                        usize::try_from(*subject).map_err(|_| Status::Unavailable)?,
                    ),
                    _ => return Err(Status::Unavailable),
                };
                let target = if *target == 0 {
                    None
                } else {
                    let target = self.resident_id(*target).ok_or(Status::Unavailable)?;
                    if !self.contexts.domain_live(self.residents[&target].domain) {
                        return Err(Status::Unavailable);
                    }
                    Some(target)
                };
                if self.contexts.bind_route(0, route, target) != Status::Success {
                    return Err(Status::Unavailable);
                }
                Ok(0)
            }
            _ => Err(Status::Unavailable),
        }
    }
}
