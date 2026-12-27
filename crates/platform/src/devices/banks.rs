//! Exclusive device-bank assignments and synchronous register access.
//!
//! [`Devices::assign_bank`] gives a lifetime owner a bounded, directional reference.
//! Reads and writes check that authority before register width, alignment or decoding.
//! Withdrawal sanitizes the last reference before ownership can change; uncertain
//! writes instead quarantine the bank until system reset. Timer ticks are explicit,
//! not wall-clock driven, and accepted control commands stop further guest issue.

use super::{Devices, PhysicalReason, Source};
use std::{collections::BTreeMap, ops::Range};

/// Physical base address of the fixed platform-control bank.
pub const CONTROL_BASE: u64 = 0x8000_0000_0000_0000;
/// Virtual timer frequency in ticks per second.
pub const TIMER_FREQUENCY_HZ: u64 = 10_000_000;
/// Bank allocation granularity in bytes (64 KiB).
const PAGE: u64 = 0x10000;

/// Built-in register bank selected by an authorized assignment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bank {
    /// Interrupt discovery, source configuration and completion registers.
    Controller,
    /// Virtual tick counter, deadline comparator and frequency registers.
    Timer,
    /// Shutdown, reset request and last-reset report registers.
    Control,
}

impl Bank {
    /// Required register access width in bytes.
    fn width(self) -> u8 {
        if self == Self::Controller { 4 } else { 8 }
    }
}

/// Directional access rights attached to one bank reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BankRights {
    /// Permit reads within the assigned byte extent.
    read: bool,
    /// Permit writes within the assigned byte extent.
    write: bool,
}

impl BankRights {
    /// Read-only authority; register-specific direction rules still apply.
    pub const READ: Self = Self {
        read: true,
        write: false,
    };
    /// Write-only authority; register-specific direction rules still apply.
    pub const WRITE: Self = Self {
        read: false,
        write: true,
    };
    /// Both access directions within the assignment extent.
    pub const READ_WRITE: Self = Self {
        read: true,
        write: true,
    };
}

/// Access rejection distinguished from an authorized physical failure or halted core.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessError {
    /// Assignment, owner, extent or directional rights do not authorize the access.
    Denied,
    /// Authority passed, but the physical register access failed.
    Physical(PhysicalReason),
    /// Host invariant: execution has stopped. Not a guest refusal with a successor.
    Stopped,
}

impl From<PhysicalReason> for AccessError {
    /// Preserve the physical reason after the authority checks have passed.
    fn from(reason: PhysicalReason) -> Self {
        Self::Physical(reason)
    }
}

/// Latched termination of guest issue, interpreted by the trusted host adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    /// Accepted shutdown command carrying the full software reason word.
    Shutdown(u64),
    /// Accepted system-reset command awaiting application by the host.
    SystemReset(u64),
    /// Containment after a fatal condition, carrying its reason code.
    Fatal(u8),
}

/// Whether a confirmed register write permits a guest successor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteOutcome {
    /// The write completed without stopping issue.
    Continue,
    /// A control command was accepted; no guest successor may execute.
    Stop(Stop),
}

/// Standard non-software causes. Platform-specific codes use `reset_system_platform`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum DefaultResetCause {
    /// Reset origin could not be determined.
    Unknown = 0,
    /// Initial power application.
    PowerOn = 1,
    /// External reset signal.
    External = 3,
    /// Watchdog expiry.
    Watchdog = 4,
    /// Recovery following fatal containment.
    FatalRecovery = 5,
    /// Reset initiated by a debugger.
    DebuggerRequested = 6,
    /// Supply voltage dropped below its operating threshold.
    Brownout = 7,
    /// Thermal protection triggered reset.
    Thermal = 8,
}

/// One revocable reference into a bank held by an exclusive lifetime owner.
#[derive(Debug)]
struct Assignment {
    /// Bank whose registers this reference addresses.
    bank: Bank,
    /// Non-reusable domain lifetime identity.
    owner: u64,
    /// Half-open authorized byte range, relative to the bank base.
    extent: Range<u64>,
    /// Allowed access directions within the extent.
    rights: BankRights,
    /// Armed bank-relative offset whose next successful write loses confirmation.
    write_timeout_offset: Option<u64>,
}

/// Assignment registry and platform-wide timer, reset and containment state.
#[derive(Debug)]
pub(super) struct Banks {
    /// Exclusive owner of each bank, retained when cleanup cannot establish safety.
    owners: [Option<u64>; 3],
    /// Banks quarantined by writes with lost confirmation.
    unresolved: [bool; 3],
    /// Live references indexed by monotonically allocated assignment IDs.
    assignments: BTreeMap<u64, Assignment>,
    /// Next reference ID; allocation refuses rather than wrapping.
    next_id: u64,
    /// Virtual time in ticks, wrapping modulo 2^64.
    counter: u64,
    /// Absolute tick deadline; `u64::MAX` disables timer assertion.
    compare: u64,
    /// Last system-reset cause code and full software reason word.
    last_reset: (u8, u64),
    /// Accepted stop or fatal containment, if guest issue is halted.
    stop: Option<Stop>,
}

impl Default for Banks {
    /// Start unowned banks at tick zero with a disabled timer and power-on report.
    fn default() -> Self {
        Self {
            owners: [None; 3],
            unresolved: [false; 3],
            assignments: BTreeMap::new(),
            next_id: 1,
            counter: 0,
            compare: u64::MAX,
            last_reset: (1, 0),
            stop: None,
        }
    }
}

impl Devices {
    /// Largest implemented source ID, including the dedicated timer source.
    pub fn max_source_id(&self) -> u32 {
        self.controller.max_id()
    }
    /// Interrupt source ID wired to the built-in timer comparator.
    pub fn timer_source(&self) -> u32 {
        self.timer_source
    }

    /// Size of the dedicated bank in bytes, including its reserved holes.
    pub fn bank_extent(&self, bank: Bank) -> u64 {
        match bank {
            Bank::Controller => controller_extent(self.max_source_id()),
            Bank::Timer | Bank::Control => PAGE,
        }
    }

    /// Provision an exclusive bank assignment from trusted platform state. Domain IDs must be
    /// lifetime identities, not reusable indices. Extent and access offsets are bank-relative.
    /// Cross-owner transfer requires successful withdrawal and bank sanitization first.
    pub fn assign_bank(
        &mut self,
        bank: Bank,
        owner: u64,
        extent: Range<u64>,
        rights: BankRights,
    ) -> Option<u64> {
        if self.stop().is_some()
            || self.banks.unresolved[bank as usize]
            || extent.start >= extent.end
            || extent.end > self.bank_extent(bank)
        {
            return None;
        }
        let current_owner = &mut self.banks.owners[bank as usize];
        if current_owner.is_some_and(|id| id != owner) {
            return None;
        }
        let id = self.banks.next_id;
        self.banks.next_id = id.checked_add(1)?;
        *current_owner = Some(owner);
        self.banks.assignments.insert(
            id,
            Assignment {
                bank,
                owner,
                extent,
                rights,
                write_timeout_offset: None,
            },
        );
        Some(id)
    }

    /// Close one reference. The last reference releases ownership only after synchronous
    /// cleanup; uncertain writes and active controller episodes cannot be declared clean.
    pub fn withdraw_assignment(&mut self, assignment: u64) -> bool {
        let Some(a) = self.banks.assignments.get(&assignment) else {
            return false;
        };
        let bank = a.bank;
        if self.stop().is_some()
            || self.banks.unresolved[bank as usize]
            || (bank == Bank::Controller
                && (self.ia() || self.controller.sources.iter().any(|s| s.servicing)))
        {
            return false;
        }
        self.banks.assignments.remove(&assignment);
        if !self.banks.assignments.values().any(|a| a.bank == bank) {
            match bank {
                Bank::Controller => {
                    for s in &mut self.controller.sources {
                        *s = Source::new(s.wiring, s.high);
                    }
                    self.controller.errors = 0;
                    self.controller.next.fill(0);
                }
                Bank::Timer => {
                    self.banks.compare = u64::MAX;
                    self.sample_timer();
                }
                // Reset reports are platform-wide; there is no private writable state.
                Bank::Control => {}
            }
            self.banks.owners[bank as usize] = None;
        }
        true
    }

    /// Retire every reference of an owner, including boot-provisioned references.
    /// Failed cleanup still closes access and leaves bank ownership quarantined.
    pub(crate) fn withdraw_owner(&mut self, owner: u64) {
        let assignments: Vec<_> = self
            .banks
            .assignments
            .iter()
            .filter_map(|(&id, a)| (a.owner == owner).then_some(id))
            .collect();
        for id in assignments {
            if !self.withdraw_assignment(id) {
                self.revoke_assignment(id);
            }
        }
    }

    /// Invalidate the reference synchronously; ownership persists until system reset.
    pub fn revoke_assignment(&mut self, assignment: u64) -> bool {
        self.banks.assignments.remove(&assignment).is_some()
    }

    /// Host-only fault injection: lose confirmation of the next successful write to this
    /// assignment and offset. No effect on rejected requests or reads. Control-bank stop
    /// commands are outside this model; revocation or reset discards the injection with its
    /// assignment. Returns false if that assignment is already armed, the core has stopped,
    /// or the assignment does not authorize a naturally aligned non-control write at `offset`.
    pub fn inject_write_timeout_once(&mut self, assignment: u64, offset: u64) -> bool {
        let Some(a) = self.banks.assignments.get(&assignment) else {
            return false;
        };
        if a.write_timeout_offset.is_some()
            || a.bank == Bank::Control
            || self
                .authorize(a.owner, assignment, offset, a.bank.width(), true)
                .is_err()
        {
            return false;
        }
        self.banks
            .assignments
            .get_mut(&assignment)
            .unwrap()
            .write_timeout_offset = Some(offset);
        true
    }

    /// Check running state and authority before physical width and alignment constraints.
    fn authorize(
        &self,
        owner: u64,
        assignment: u64,
        offset: u64,
        bytes: u8,
        write: bool,
    ) -> Result<&Assignment, AccessError> {
        if self.stop().is_some() {
            return Err(AccessError::Stopped);
        }
        let a = self
            .banks
            .assignments
            .get(&assignment)
            .ok_or(AccessError::Denied)?;
        if a.owner != owner
            || !(if write { a.rights.write } else { a.rights.read })
            || !a.extent.contains(&offset)
            || offset
                .checked_add(u64::from(bytes))
                .is_none_or(|end| end > a.extent.end)
        {
            return Err(AccessError::Denied);
        }
        if bytes != a.bank.width() {
            return Err(PhysicalReason::UnsupportedWidth.into());
        }
        if !offset.is_multiple_of(u64::from(bytes)) {
            return Err(PhysicalReason::UnsupportedAlignment.into());
        }
        Ok(a)
    }

    /// Issue an authorized, synchronous bank read. Width is in bytes; reads are zero-extended.
    pub fn read(
        &self,
        owner: u64,
        assignment: u64,
        offset: u64,
        bytes: u8,
    ) -> Result<u64, AccessError> {
        match self
            .authorize(owner, assignment, offset, bytes, false)?
            .bank
        {
            Bank::Controller => Ok(u64::from(self.controller.read(offset)?)),
            Bank::Timer => match offset {
                0 => Ok(self.banks.counter),
                8 => Ok(self.banks.compare),
                16 => Ok(TIMER_FREQUENCY_HZ),
                _ => Err(PhysicalReason::Unmapped.into()),
            },
            Bank::Control => match offset {
                0 | 8 => Err(PhysicalReason::UnsupportedOperation.into()),
                16 => Ok(u64::from(self.banks.last_reset.0)),
                24 => Ok(self.banks.last_reset.1),
                _ => Err(PhysicalReason::Unmapped.into()),
            },
        }
    }

    /// Issue an authorized, synchronous bank write. A confirmed stop has no guest successor.
    pub fn write(
        &mut self,
        owner: u64,
        assignment: u64,
        offset: u64,
        bytes: u8,
        value: u64,
    ) -> Result<WriteOutcome, AccessError> {
        let a = self.authorize(owner, assignment, offset, bytes, true)?;
        let lose_confirmation = a.write_timeout_offset == Some(offset);
        let bank = a.bank;
        match bank {
            Bank::Controller => self.controller.write(offset, value as u32)?,
            Bank::Timer => match offset {
                0 | 16 => return Err(PhysicalReason::UnsupportedOperation.into()),
                8 => {
                    self.banks.compare = value;
                    self.sample_timer();
                }
                _ => return Err(PhysicalReason::Unmapped.into()),
            },
            Bank::Control => {
                let stop = match offset {
                    0 => Stop::Shutdown(value),
                    8 => Stop::SystemReset(value),
                    16 | 24 => return Err(PhysicalReason::UnsupportedOperation.into()),
                    _ => return Err(PhysicalReason::Unmapped.into()),
                };
                self.banks.stop = Some(stop);
                return Ok(WriteOutcome::Stop(stop));
            }
        }
        if lose_confirmation {
            self.banks.unresolved[bank as usize] = true;
            self.banks
                .assignments
                .get_mut(&assignment)
                .unwrap()
                .write_timeout_offset = None;
            return Err(PhysicalReason::Timeout.into());
        }
        Ok(WriteOutcome::Continue)
    }

    /// Drive the timer's level pin from the current counter and enabled deadline.
    fn sample_timer(&mut self) {
        let asserted = self.banks.compare != u64::MAX && self.banks.counter >= self.banks.compare;
        self.controller.sources[self.timer_source as usize].set_input(asserted);
    }

    /// Advance virtual time without execution, wrapping modulo 2^64. Insert a boundary at a
    /// deadline if the adapter needs to observe delivery/wake before the end of a tick batch.
    pub fn advance_ticks(&mut self, ticks: u64) {
        self.banks.counter = self.banks.counter.wrapping_add(ticks);
        self.sample_timer();
    }

    /// Inspect the latched stop without clearing or applying it.
    pub fn stop(&self) -> Option<Stop> {
        self.banks.stop
    }

    /// Latch core containment without completing a source or replacing an accepted stop command.
    pub fn fatal(&mut self, reason: u8) {
        if self.banks.stop.is_none() {
            self.ie = false;
            self.banks.stop = Some(Stop::Fatal(reason));
        }
    }

    /// Warm device reset. Preserve timer time, comparator, reset report and bank owners.
    /// Provider must quiesce old CPU work and validate/publish new boot state before executing.
    pub fn reset_core(&mut self) {
        if matches!(self.stop(), Some(Stop::Shutdown(_) | Stop::SystemReset(_))) {
            return;
        }
        self.reset_core_state();
    }

    /// Clear IRQ episodes, source configuration and references, retaining bank ownership.
    fn reset_core_state(&mut self) {
        for s in &mut self.controller.sources {
            *s = Source::new(s.wiring, s.high);
        }
        self.controller.errors = 0;
        self.controller.next.fill(0);
        self.ie = false;
        self.episode = None;
        self.banks.assignments.clear();
        self.banks.stop = None;
    }

    /// Reset time, bank ownership and core state, recording a standard cause with reason zero.
    pub fn reset_system(&mut self, cause: DefaultResetCause) {
        self.reset_system_state(cause as u8, 0);
    }

    /// Apply a platform-specific reset code in `128..=255`; reject reserved codes unchanged.
    pub fn reset_system_platform(&mut self, cause: u8) -> bool {
        if cause < 128 {
            return false;
        }
        self.reset_system_state(cause, 0);
        true
    }

    /// Apply a previously confirmed software reset, including its full-width reason.
    pub fn apply_requested_reset(&mut self) -> bool {
        let Some(Stop::SystemReset(reason)) = self.stop() else {
            return false;
        };
        self.reset_system_state(2, reason);
        true
    }

    /// Clear quarantines and timer state before resetting the core and publishing the report.
    fn reset_system_state(&mut self, cause: u8, reason: u64) {
        // All built-in registers are synchronous; no posted writes or DMA to drain here.
        self.banks.counter = 0;
        self.banks.compare = u64::MAX;
        self.banks.last_reset = (cause, reason);
        self.banks.owners.fill(None);
        self.banks.unresolved.fill(false);
        self.sample_timer();
        self.reset_core_state();
    }
}

/// Byte extent of the discovery page plus whole pages covering all 16-byte source groups.
pub(super) fn controller_extent(max_id: u32) -> u64 {
    PAGE * (1 + (u64::from(max_id) + 1).div_ceil(4096))
}

/// Ownership-transfer regressions for clean, active and uncertain bank state.
#[cfg(test)]
mod cleanup_tests {
    use super::*;

    /// The next owner inherits a disabled comparator, never the former owner's deadline.
    #[test]
    fn clean_withdrawal_sanitizes_timer_before_new_owner() {
        let mut devices = Devices::new(2, 0).unwrap();
        let old = devices
            .assign_bank(Bank::Timer, 1, 0..24, BankRights::READ_WRITE)
            .unwrap();
        devices.write(1, old, 8, 8, 42).unwrap();
        assert!(devices.withdraw_assignment(old));
        let new = devices
            .assign_bank(Bank::Timer, 2, 0..24, BankRights::READ_WRITE)
            .unwrap();
        assert_ne!(old, new);
        assert_eq!(devices.read(1, old, 8, 8), Err(AccessError::Denied));
        assert_eq!(devices.read(2, new, 8, 8), Ok(u64::MAX));
    }

    /// Both source service and the captured episode must end before controller ownership moves.
    #[test]
    fn controller_cleanup_refuses_service_then_clears_old_configuration() {
        let mut devices = Devices::new(2, 0).unwrap();
        let old = devices
            .assign_bank(Bank::Controller, 1, 0..0x20000, BankRights::READ_WRITE)
            .unwrap();
        devices.write(1, old, 0x10018, 4, 3).unwrap();
        devices.exchange_ie(true, 1);
        assert_eq!(devices.claim(true).unwrap().source(), 1);
        assert!(!devices.withdraw_assignment(old));
        assert!(devices.complete(1));
        assert!(!devices.withdraw_assignment(old)); // accepted episode still active
        devices.commit_ordinary_dispatch();
        assert!(devices.withdraw_assignment(old));
        let new = devices
            .assign_bank(Bank::Controller, 2, 0..0x20000, BankRights::READ_WRITE)
            .unwrap();
        assert_eq!(devices.read(2, new, 0x10014, 4), Ok(0));
        assert!(!devices.wait_ready());
    }

    /// Closing one reference cannot release a bank still referenced by the same owner.
    #[test]
    fn sibling_assignment_keeps_bank_exclusive_until_last_withdrawal() {
        let mut devices = Devices::new(2, 0).unwrap();
        let first = devices
            .assign_bank(Bank::Control, 1, 16..32, BankRights::READ)
            .unwrap();
        let second = devices
            .assign_bank(Bank::Control, 1, 16..32, BankRights::READ)
            .unwrap();
        assert!(devices.withdraw_assignment(first));
        assert!(
            devices
                .assign_bank(Bank::Control, 2, 16..32, BankRights::READ)
                .is_none()
        );
        assert_eq!(devices.read(1, second, 16, 8), Ok(1));
        assert!(devices.withdraw_assignment(second));
        assert!(
            devices
                .assign_bank(Bank::Control, 2, 16..32, BankRights::READ)
                .is_some()
        );
    }

    /// Revocation closes access but cannot certify cleanup after lost write confirmation.
    #[test]
    fn unconfirmed_write_quarantines_bank_even_after_forced_revocation() {
        let mut devices = Devices::new(2, 0).unwrap();
        let old = devices
            .assign_bank(Bank::Timer, 1, 0..24, BankRights::READ_WRITE)
            .unwrap();
        assert!(devices.inject_write_timeout_once(old, 8));
        assert_eq!(
            devices.write(1, old, 8, 8, 42),
            Err(AccessError::Physical(PhysicalReason::Timeout))
        );
        assert!(!devices.withdraw_assignment(old));
        assert!(devices.revoke_assignment(old));
        assert!(
            devices
                .assign_bank(Bank::Timer, 2, 0..24, BankRights::READ_WRITE)
                .is_none()
        );
        assert!(
            devices
                .assign_bank(Bank::Timer, 1, 0..24, BankRights::READ_WRITE)
                .is_none()
        );
    }
}
