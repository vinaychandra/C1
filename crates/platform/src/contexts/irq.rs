use super::*;

pub(super) struct Episode {
    pub handler: ContextId,
    pub source: u32,
    interrupted: ContextId,
    suspension: u64,
    pub recovery: Option<ContextId>,
    pub retry_approved: bool,
}
impl Contexts {
    pub fn exchange_ie(&mut self, core: usize, requested: u64) -> Result<bool, Status> {
        self.boot = false;
        let actor = self.actor(core).ok_or(Status::Unavailable)?;
        if !self.has(actor, Power::InterruptEnable, Scope::Core(core)) {
            return Err(Status::Unavailable);
        }
        let old = self.cores[core].ie;
        self.cores[core].ie = requested != 0;
        Ok(old)
    }
    /// Controller must not claim a source until this returns true. Serialize
    /// source claim with request_irq; no CPU instruction may run between them.
    pub fn irq_ready(&self, core: usize) -> bool {
        if self.actor(core).is_none() {
            return false;
        }
        let c = &self.cores[core];
        c.ie && !c.ia
            && self.routes.get(&Route::Irq(core)).is_some_and(|&h| {
                self.eligible(core, h) && self.contexts[&h].spec.role == Role::Irq(core)
            })
    }
    /// Trusted device API. Source zero is valid. Does NOT complete a source.
    /// On refusal no claim must be committed by the external controller.
    pub fn request_irq(&mut self, core: usize, source: u32) -> Transition {
        self.boot = false;
        if !self.irq_ready(core) {
            return Transition::Stayed(Status::Unavailable);
        }
        let handler = self.routes[&Route::Irq(core)];
        let interrupted = self.current(core).unwrap();
        let result = self.transfer(core, handler);
        if matches!(result, Transition::Transferred { .. }) {
            let suspension = self.contexts[&interrupted].suspension;
            self.cores[core].ia = true;
            self.cores[core].episode = Some(Episode {
                handler,
                source,
                interrupted,
                suspension,
                recovery: None,
                retry_approved: false,
            });
        }
        result
    }
    fn active_irq(&self, core: usize) -> Option<&Episode> {
        self.actor(core)?;
        let e = self.cores[core].episode.as_ref()?;
        (self.current(core) == Some(e.handler)).then_some(e)
    }
    pub fn irq_return(&mut self, core: usize) -> Transition {
        self.boot = false;
        let Some(e) = self.active_irq(core) else {
            return Transition::Stayed(Status::Unavailable);
        };
        let target = e.interrupted;
        if !self.eligible(core, target) || self.contexts[&target].suspension != e.suspension {
            return Transition::Stayed(Status::Unavailable);
        }
        self.final_irq_dispatch(core, target)
    }
    pub fn irq_schedule(&mut self, core: usize) -> Transition {
        self.boot = false;
        if self.active_irq(core).is_none() {
            return Transition::Stayed(Status::Unavailable);
        }
        let target = [
            self.routes.get(&Route::IrqScheduler(core)),
            self.routes.get(&Route::Idle(core)),
        ]
        .into_iter()
        .flatten()
        .copied()
        .find(|&t| self.ordinary_eligible(core, t));
        let Some(target) = target else {
            return Transition::Stayed(Status::Unavailable);
        };
        self.final_irq_dispatch(core, target)
    }
    fn final_irq_dispatch(&mut self, core: usize, target: ContextId) -> Transition {
        let result = self.transfer(core, target);
        if matches!(result, Transition::Transferred { .. }) {
            let c = &mut self.cores[core];
            c.episode = None;
            c.ia = false;
            c.ie = true;
        }
        result
    }
    pub fn irq_retry(&mut self, core: usize) -> Transition {
        self.boot = false;
        if self.actor(core).is_none() {
            return Transition::Stayed(Status::Unavailable);
        }
        let Some(e) = self.cores[core].episode.as_ref() else {
            return Transition::Stayed(Status::Unavailable);
        };
        if !e.retry_approved || e.recovery != self.current(core) || !self.eligible(core, e.handler)
        {
            return Transition::Stayed(Status::Unavailable);
        }
        let target = e.handler;
        let result = self.transfer(core, target);
        if matches!(result, Transition::Transferred { .. }) {
            self.cores[core].episode.as_mut().unwrap().retry_approved = false;
        }
        result
    }
}
