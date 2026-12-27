use super::*;
use access::{REVOKED, fault};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitWidth {
    I32,
    I64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitOutcome {
    Notified,                  // Wasm 0
    Mismatch,                  // Wasm 1
    TimedOut,                  // Wasm 2
    GrantRevoked(AccessFault), // fault, not a Wasm result
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitStart {
    Ready(WaitOutcome),
    Pending(WaitId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitError {
    Access(AccessFault),
    Unavailable,
}

pub(super) struct Waiter {
    actor: DomainId,
    location: (MemoryId, u64),
    borrowed: Option<(GrantId, WindowId, u64)>,
    local_address: u64,
    width: Width,
    deadline: Option<u128>,
    outcome: Option<WaitOutcome>,
}

impl Ownership {
    /// Value comparison and registration share the publication order with notify,
    /// time advancement and all grant withdrawals. Negative timeout is indefinite.
    pub fn wait(
        &mut self,
        actor: DomainId,
        binding: BindingId,
        address: u64,
        width: WaitWidth,
        expected: u64,
        timeout: i64,
    ) -> Result<WaitStart, WaitError> {
        let (width, expected) = match width {
            WaitWidth::I32 => (Width::B4, u64::from(expected as u32)),
            WaitWidth::I64 => (Width::B8, expected),
        };
        let (lo, hi) = self
            .scalar(actor, binding, address, 0, width, true, Rights::READ)
            .map_err(WaitError::Access)?;
        if self.read_parts(lo, hi, width) != expected {
            return Ok(WaitStart::Ready(WaitOutcome::Mismatch));
        }
        if timeout == 0 {
            return Ok(WaitStart::Ready(WaitOutcome::TimedOut));
        }
        let deadline = if timeout > 0 {
            Some(
                self.now
                    .checked_add(timeout as u128)
                    .ok_or(WaitError::Unavailable)?,
            )
        } else {
            None
        };
        let id = WaitId(self.fresh().map_err(|_| WaitError::Unavailable)?);
        self.waits.insert(
            id,
            Waiter {
                actor,
                location: lo.location,
                borrowed: lo.borrowed,
                local_address: address,
                width,
                deadline,
                outcome: None,
            },
        );
        Ok(WaitStart::Pending(id))
    }

    /// A notify counts committed matches, regardless of subsequent dispatch.
    pub fn notify(
        &mut self,
        actor: DomainId,
        binding: BindingId,
        address: u64,
        count: u32,
    ) -> Result<u32, AccessFault> {
        let (lo, _) = self.scalar(actor, binding, address, 0, Width::B4, true, Rights::WRITE)?;
        let mut matched = 0;
        for waiter in self.waits.values_mut() {
            if matched == count {
                break;
            }
            if waiter.outcome.is_none() && waiter.location == lo.location {
                waiter.outcome = Some(WaitOutcome::Notified);
                matched += 1;
            }
        }
        Ok(matched)
    }

    /// Trusted coordinator clock. Advance it as its own explicit commit; waiter
    /// deadlines cannot undo a notification committed before this call.
    pub fn advance_time(&mut self, now: u128) -> Result<(), Unavailable> {
        if now < self.now {
            return Err(Unavailable);
        }
        self.now = now;
        for waiter in self.waits.values_mut() {
            if waiter.outcome.is_none() && waiter.deadline.is_some_and(|due| due <= now) {
                waiter.outcome = Some(WaitOutcome::TimedOut);
            }
        }
        Ok(())
    }

    /// Trusted adapter can look for work without exposing cause or location to
    /// the scheduler. A ready record stays ready until consumed or worker exit.
    pub fn ready_waits(&self) -> impl Iterator<Item = WaitId> + '_ {
        self.waits
            .iter()
            .filter_map(|(&id, waiter)| waiter.outcome.map(|_| id))
    }

    pub fn take_wait(
        &mut self,
        actor: DomainId,
        id: WaitId,
    ) -> Result<Option<WaitOutcome>, Unavailable> {
        self.live(actor)?;
        let waiter = self
            .waits
            .get(&id)
            .filter(|w| w.actor == actor)
            .ok_or(Unavailable)?;
        let result = waiter.outcome;
        if result.is_some() {
            self.waits.remove(&id);
        }
        Ok(result)
    }

    /// Trusted worker-teardown hook. The adapter keeps the ticket associated
    /// with that worker; a guest must not be able to submit arbitrary tickets.
    pub fn abandon_wait(&mut self, actor: DomainId, id: WaitId) -> Result<(), Unavailable> {
        self.resumable(actor)?;
        if self.waits.get(&id).is_none_or(|w| w.actor != actor) {
            return Err(Unavailable);
        }
        self.waits.remove(&id);
        Ok(())
    }

    pub(super) fn cancel_grant_waits(&mut self, original: GrantId) {
        for waiter in self.waits.values_mut() {
            if waiter.outcome.is_none()
                && waiter
                    .borrowed
                    .is_some_and(|(grant, _, _)| grant == original)
            {
                waiter.outcome = Some(WaitOutcome::GrantRevoked(fault(
                    REVOKED,
                    waiter.local_address,
                    Rights::READ,
                    waiter.width as u8,
                    0,
                )));
            }
        }
    }

    pub(super) fn has_owner_wait(&self, memory: MemoryId, page: u64) -> bool {
        self.waits.values().any(|w| {
            w.outcome.is_none()
                && w.borrowed.is_none()
                && w.location.0 == memory
                && w.location.1 >> 16 == page
        })
    }

    pub(super) fn has_slot_wait(&self, window: WindowId, slot: u64) -> bool {
        self.waits.values().any(|w| {
            w.outcome.is_none()
                && w.borrowed
                    .is_some_and(|(_, id, page)| id == window && page == slot)
        })
    }

    pub(super) fn discard_domain_waits(&mut self, actor: DomainId) {
        self.waits.retain(|_, w| w.actor != actor);
    }
}
