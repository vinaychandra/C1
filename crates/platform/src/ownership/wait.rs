//! Serialized wait/notify keyed by original memory and byte offset.
//!
//! Aliases at different local addresses share a notification location. Notify,
//! time advancement and revocation resolve pending records in call order; later
//! events cannot replace a committed outcome awaiting consumption.

use super::*;
use access::{REVOKED, fault};

/// Naturally aligned comparison size for an atomic wait.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitWidth {
    /// Compare four bytes with the low 32 bits of the expected value.
    I32,
    /// Compare eight bytes with the full expected value.
    I64,
}

/// Committed wait result, with grant withdrawal represented as a data fault.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitOutcome {
    /// A matching notification selected this waiter (Wasm result zero).
    Notified, // Wasm 0
    /// Initial memory contents differed from the expectation (Wasm result one).
    Mismatch, // Wasm 1
    /// Zero timeout or explicit clock advancement expired the wait (Wasm result two).
    TimedOut, // Wasm 2
    /// The borrowed grant was withdrawn before another outcome committed.
    GrantRevoked(AccessFault), // fault, not a Wasm result
}

/// Immediate result or protected ticket returned by wait registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitStart {
    /// Comparison or zero timeout completed without retaining a wait record.
    Ready(WaitOutcome),
    /// Registration retained until completion is consumed or explicitly abandoned.
    Pending(WaitId),
}

/// Failure before a wait has registered or produced an immediate result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitError {
    /// The aligned read failed its binding, range or backing checks.
    Access(AccessFault),
    /// Deadline arithmetic or ticket allocation exhausted the model's range.
    Unavailable,
}

/// Logical wait reference with a write-once outcome, independent of dispatch.
pub(super) struct Waiter {
    /// Domain allowed to consume or abandon this record.
    actor: DomainId,
    /// Original memory and byte offset used for alias-independent notification.
    location: (MemoryId, u64),
    /// Original grant, window and local page retained for revocation and release checks.
    borrowed: Option<(GrantId, WindowId, u64)>,
    /// Caller-visible byte address used if withdrawal commits a fault.
    local_address: u64,
    /// Scalar width encoded in a withdrawal fault.
    width: Width,
    /// Absolute coordinator time; absent for an indefinite wait.
    deadline: Option<u128>,
    /// First committed result, retained until consumption or teardown.
    outcome: Option<WaitOutcome>,
}

impl Ownership {
    /// Value comparison and registration share the publication order with notify,
    /// time advancement and all grant withdrawals. Negative timeout is indefinite.
    /// Positive timeouts use the coordinator clock's units, not host wall time.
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

    /// Consume a ready result for its active holder, leaving pending records intact.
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

    /// Commit revocation faults only for unresolved waiters borrowing this root grant.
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

    /// Detect pending direct-owner references that prevent page surrender.
    pub(super) fn has_owner_wait(&self, memory: MemoryId, page: u64) -> bool {
        self.waits.values().any(|w| {
            w.outcome.is_none()
                && w.borrowed.is_none()
                && w.location.0 == memory
                && w.location.1 >> 16 == page
        })
    }

    /// Detect pending borrowed references that prevent explicit slot release.
    pub(super) fn has_slot_wait(&self, window: WindowId, slot: u64) -> bool {
        self.waits.values().any(|w| {
            w.outcome.is_none()
                && w.borrowed
                    .is_some_and(|(_, id, page)| id == window && page == slot)
        })
    }

    /// Remove all wait records at domain termination, including committed results.
    pub(super) fn discard_domain_waits(&mut self, actor: DomainId) {
        self.waits.retain(|_, w| w.actor != actor);
    }
}
