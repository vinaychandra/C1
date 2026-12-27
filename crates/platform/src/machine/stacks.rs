//! Extend a worker's stacks without replaying the call that ran out of space.
//!
//! The handler must name the accepted fault and a matching one-use plan. Adding
//! space leaves the instruction paused until a separate request approves retry.

use super::*;

/// Exact append-only stack limits approved for one resident incarnation.
struct Plan {
    /// Worker whose backing may grow.
    worker: ContextId,
    /// Private instance lifetime prevents reuse for another instantiation.
    instance: u64,
    /// Domain lifetime shared by the worker and accepting recovery handler.
    domain: DomainId,
    /// Expected operand and control capacities in bytes before extension.
    previous: (usize, usize),
    /// Approved operand and control capacities in bytes after extension.
    limits: (usize, usize),
}
/// Successful extension evidence bound to a fault occurrence and unchanged continuation.
struct Completed {
    /// Worker whose entry deficit was repaired.
    worker: ContextId,
    /// Private instance lifetime at extension.
    instance: u64,
    /// Faulting byte PC, still unchanged by backing publication.
    pc: u64,
    /// Published operand and control capacities in bytes.
    limits: (usize, usize),
}
/// One-use extension approvals and repair evidence awaiting fault resolution.
#[derive(Default)]
pub(super) struct Plans {
    /// Monotonic counter for tagged extension handles.
    next: u64,
    /// Host approvals retained until a matching extension succeeds.
    pending: BTreeMap<u64, Plan>,
    /// Completed repairs keyed by their accepted fault occurrence.
    completed: BTreeMap<u64, Completed>,
}

impl Machine<'_> {
    /// Trusted provisioning only: the handle authorizes these exact resident
    /// limits, not arbitrary guest-supplied sizes or another worker's backing.
    pub fn provision_stack_extension(
        &mut self,
        worker: ContextId,
        operand_bytes: usize,
        control_bytes: usize,
    ) -> Result<u64, String> {
        let resident = self.residents.get(&worker).ok_or("unknown worker")?;
        let previous = resident.cpu.stack_limits();
        if self.contexts.state(worker) == Some(State::Terminated)
            || !self.contexts.domain_live(resident.domain)
            || !operand_bytes.is_multiple_of(8)
            || !control_bytes.is_multiple_of(8)
            || operand_bytes < previous.0
            || control_bytes < previous.1
            || operand_bytes > 8 * 1024 * 1024
            || control_bytes > 8 * 1024 * 1024
        {
            return Err("invalid stack backing plan".into());
        }
        let next = self
            .stacks
            .next
            .checked_add(1)
            .filter(|n| *n < (1 << 48))
            .ok_or("stack plan IDs exhausted")?;
        let handle = 0x2200_0000_0000_0000 | next;
        self.stacks.next = next;
        self.stacks.pending.insert(
            handle,
            Plan {
                worker,
                instance: resident.instance.0,
                domain: resident.domain,
                previous,
                limits: (operand_bytes, control_bytes),
            },
        );
        Ok(handle)
    }

    /// Extend a suspended worker only for its accepted, still-matching entry-stack deficit.
    pub(super) fn stacks_request(
        &mut self,
        id: ContextId,
        form: u16,
        args: &[u64],
    ) -> Result<u64, Status> {
        let [event, handle] = args else {
            return Err(Status::Unavailable);
        };
        let plan = self.stacks.pending.get(handle).ok_or(Status::Unavailable)?;
        let worker = self
            .residents
            .get(&plan.worker)
            .ok_or(Status::Unavailable)?;
        let actor = self.residents.get(&id).ok_or(Status::Unavailable)?;
        if form != 0x22
            || self.contexts.current(0) != Some(id)
            || actor.domain != plan.domain
            || worker.domain != plan.domain
            || !self.contexts.domain_live(plan.domain)
            || self.contexts.state(plan.worker) != Some(State::Suspended)
            || worker.instance.0 != plan.instance
            || worker.cpu.stack_limits() != plan.previous
            || self.contexts.pending_occurrence(plan.worker) != Some(*event)
            || self.contexts.event_read(0, EventField::Occurrence) != EventRead::success(*event)
            || self.contexts.event_read(0, EventField::Worker)
                != EventRead::success(plan.worker.raw())
            || self.contexts.event_read(0, EventField::Cause) != EventRead::success(0x30)
        {
            return Err(Status::Unavailable);
        }
        let deficit = worker
            .cpu
            .entry_stack_deficit()
            .ok_or(Status::Unavailable)?;
        if self.contexts.event_read(0, EventField::Info0) != EventRead::success(deficit.0)
            || self.contexts.event_read(0, EventField::Info1) != EventRead::success(deficit.1)
        {
            return Err(Status::Unavailable);
        }
        let completed = Completed {
            worker: plan.worker,
            instance: plan.instance,
            pc: worker.cpu.pc,
            limits: plan.limits,
        };
        let worker = self.residents.get_mut(&plan.worker).unwrap();
        worker
            .cpu
            .extend_stack_backing(plan.limits.0, plan.limits.1)
            .map_err(|_| Status::Unavailable)?;
        worker.capacity = plan.limits.0 / 8;
        self.stacks.pending.remove(handle);
        self.stacks.completed.insert(*event, completed);
        Ok(0)
    }

    /// Revalidate occurrence, instance, PC, and published limits before permitting retry evidence.
    pub(super) fn stack_repaired(&self, event: u64) -> bool {
        self.stacks.completed.get(&event).is_some_and(|repair| {
            self.contexts.event_read(0, EventField::Occurrence) == EventRead::success(event)
                && self.contexts.pending_occurrence(repair.worker) == Some(event)
                && self.residents.get(&repair.worker).is_some_and(|r| {
                    r.instance.0 == repair.instance
                        && r.cpu.pc == repair.pc
                        && r.cpu.stack_limits() == repair.limits
                        && self.contexts.domain_live(r.domain)
                })
        })
    }

    /// Discard extension evidence once the accepted occurrence has been resolved.
    pub(super) fn clear_stack_repair(&mut self, event: u64) {
        self.stacks.completed.remove(&event);
    }
}
