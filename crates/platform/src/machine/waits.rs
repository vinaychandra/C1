//! Trusted software wait service, serialized with native instruction boundaries.
//! These calls are not guest opcodes or scheduler-supplied completion evidence.
use super::*;
use ownership::{WaitError, WaitOutcome, WaitStart, WaitWidth};

impl Machine<'_> {
    /// Resolve the memory index through the running worker so the caller cannot select a
    /// different domain's binding.
    fn wait_binding(
        &self,
        index: u32,
    ) -> Result<(ContextId, ownership::DomainId, BindingId), String> {
        let id = self.contexts.current(0).ok_or("no running context")?;
        let r = self.residents.get(&id).ok_or("unknown resident")?;
        if self.devices.stop().is_some()
            || self.contexts.fatal_reason(0).is_some()
            || self.contexts.state(id) != Some(State::Running)
            || !self.contexts.domain_live(r.domain)
            || r.role != Role::Worker
            || r.cpu.result.is_some()
            || self.waits.contains_key(&id)
        {
            return Err("worker unavailable for runtime wait service".into());
        }
        let (actor, bindings) = r
            .memory
            .as_ref()
            .ok_or("no authoritative memory bindings")?;
        let binding = *bindings
            .get(index as usize)
            .ok_or("unknown local memory index")?;
        Ok((id, *actor, binding))
    }

    /// Called by trusted software lowering at a native boundary for the current
    /// worker. No caller-selected domain, binding, wait ticket or outcome is accepted.
    /// Timeout units are those of `runtime_advance_time`; negative means indefinite.
    /// The returned Step is delivered to trusted runtime code, not pushed onto the
    /// guest stack. The runtime owns software-call continuation; PC is unchanged.
    pub fn runtime_wait(
        &mut self,
        index: u32,
        address: u64,
        width: WaitWidth,
        expected: u64,
        timeout: i64,
    ) -> Result<Step, String> {
        let (id, actor, binding) = self.wait_binding(index)?;
        match self
            .ownership
            .wait(actor, binding, address, width, expected, timeout)
        {
            Ok(WaitStart::Pending(ticket)) => {
                self.waits.insert(id, (ticket, index));
                Ok(Step::Waiting { context: id })
            }
            Ok(WaitStart::Ready(outcome)) => Ok(self.wait_outcome(id, index, outcome)),
            Err(WaitError::Access(f)) => Ok(self.fault(id, f.cause, f.address, f.info1(index))),
            Err(WaitError::Unavailable) => Err("wait service unavailable".into()),
        }
    }

    /// Notify through the current live worker's local binding. The returned count
    /// reflects committed matches even if those workers have not been dispatched.
    pub fn runtime_notify(&mut self, index: u32, address: u64, count: u32) -> Result<Step, String> {
        let (id, actor, binding) = self.wait_binding(index)?;
        Ok(
            match self.ownership.notify(actor, binding, address, count) {
                Ok(result) => Step::WaitResult {
                    context: id,
                    result,
                },
                Err(f) => self.fault(id, f.cause, f.address, f.info1(index)),
            },
        )
    }

    /// Trusted deterministic monotonic clock publication, never a scheduler claim
    /// that a particular waiter timed out. Delivery occurs on its next boundary.
    pub fn runtime_advance_time(&mut self, now: u128) -> Result<(), String> {
        self.ownership
            .advance_time(now)
            .map_err(|_| "clock moved backwards".into())
    }

    /// Convert authoritative wait completion into a runtime result or a native revocation fault.
    fn wait_outcome(&mut self, id: ContextId, index: u32, outcome: WaitOutcome) -> Step {
        let result = match outcome {
            WaitOutcome::Notified => 0,
            WaitOutcome::Mismatch => 1,
            WaitOutcome::TimedOut => 2,
            WaitOutcome::GrantRevoked(f) => {
                return self.fault(id, f.cause, f.address, f.info1(index));
            }
        };
        Step::WaitResult {
            context: id,
            result,
        }
    }

    /// IRQ acceptance precedes this hook; pending workers cannot fetch another
    /// instruction. Readiness and revocation are consumed only from Ownership.
    pub(super) fn wait_boundary(&mut self, id: ContextId) -> Option<Step> {
        let (ticket, index) = *self.waits.get(&id)?;
        let actor = self.residents.get(&id)?.memory.as_ref()?.0;
        match self.ownership.take_wait(actor, ticket) {
            Ok(None) => Some(Step::Waiting { context: id }),
            Ok(Some(outcome)) => {
                self.waits.remove(&id);
                Some(self.wait_outcome(id, index, outcome))
            }
            Err(_) => {
                // Broken trusted ticket/domain association must never permit fetch
                // or fabricate a language-level wait result.
                self.waits.remove(&id);
                Some(self.fault(id, 0x60, 0, 0x10c59))
            }
        }
    }
}
