//! Immutable owner approvals for real built-in device banks; no guest descriptors.
use super::*;
use crate::devices::{Bank, BankRights};
use std::ops::Range;

/// Owner-approved slice of a discovered bank, consumed only by successful assignment.
struct Approval {
    /// Stable discovery reference, not a live assignment ID.
    bank: u64,
    /// Exact context-domain lifetime receiving access.
    owner: DomainId,
    /// Approved half-open byte range within the physical bank.
    extent: Range<u64>,
    /// Approved read and write directions.
    rights: BankRights,
}

/// Protected bank discovery, pending approvals, and native assignment bookkeeping.
#[derive(Default)]
pub(super) struct Plans {
    /// Monotonic approval counter within the tagged 48-bit identity space.
    next: u64,
    /// Discovery reference to built-in physical bank.
    banks: BTreeMap<u64, Bank>,
    /// Unconsumed approvals keyed by opaque reference.
    approvals: BTreeMap<u64, Approval>,
    /// Assignment owner retained for withdrawal authority checks.
    assignments: BTreeMap<u64, DomainId>,
}

impl<'a> Machine<'a> {
    /// Trusted platform bank discovery. Repeated discovery preserves bank identity.
    pub fn provision_bank(&mut self, bank: Bank) -> u64 {
        let reference = 0x6001_0000_0000_0000 | (bank as u64 + 1);
        self.banks.banks.insert(reference, bank);
        reference
    }

    /// Trusted owner admission, not a guest capability: approves this exact bank,
    /// lifetime, extent and rights. It conveys no management authority or DMA rights.
    pub fn approve_bank_assignment(
        &mut self,
        bank: u64,
        owner: DomainId,
        extent: Range<u64>,
        rights: BankRights,
    ) -> Result<u64, Status> {
        let physical = *self.banks.banks.get(&bank).ok_or(Status::Unavailable)?;
        if !self.contexts.domain_live(owner)
            || extent.start >= extent.end
            || extent.end > self.devices.bank_extent(physical)
        {
            return Err(Status::Unavailable);
        }
        let next = self
            .banks
            .next
            .checked_add(1)
            .filter(|n| *n < (1 << 48))
            .ok_or(Status::Unavailable)?;
        let reference = 0x6002_0000_0000_0000 | next;
        self.banks.next = next;
        self.banks.approvals.insert(
            reference,
            Approval {
                bank,
                owner,
                extent,
                rights,
            },
        );
        Ok(reference)
    }

    /// Assign or withdraw a bank only after checking the issuing domain's current device power.
    pub(super) fn banks_request(
        &mut self,
        id: ContextId,
        form: u16,
        args: &[u64],
    ) -> Result<u64, Status> {
        let actor = self.residents.get(&id).ok_or(Status::Unavailable)?.domain;
        match (form, args) {
            (0x60, [bank, domain, approval]) => {
                let plan = self
                    .banks
                    .approvals
                    .get(approval)
                    .ok_or(Status::Unavailable)?;
                if *bank != plan.bank
                    || *domain != plan.owner.raw()
                    || !self.contexts.domain_live(plan.owner)
                    || !self
                        .contexts
                        .permits(actor, Power::Devices, Scope::Domain(plan.owner))
                {
                    return Err(Status::Unavailable);
                }
                let physical = *self.banks.banks.get(bank).ok_or(Status::Unavailable)?;
                let assignment = self
                    .devices
                    .assign_bank(physical, plan.owner.raw(), plan.extent.clone(), plan.rights)
                    .ok_or(Status::Unavailable)?;
                let owner = plan.owner;
                self.banks.approvals.remove(approval);
                self.banks.assignments.insert(assignment, owner);
                Ok(assignment)
            }
            (0x61, [assignment]) => {
                let owner = *self
                    .banks
                    .assignments
                    .get(assignment)
                    .ok_or(Status::Unavailable)?;
                if !self
                    .contexts
                    .permits(actor, Power::Devices, Scope::Domain(owner))
                {
                    return Err(Status::Unavailable);
                }
                if !self.devices.withdraw_assignment(*assignment) {
                    return Err(Status::Unavailable);
                }
                self.banks.assignments.remove(assignment);
                Ok(0)
            }
            _ => Err(Status::Unavailable),
        }
    }

    /// Retirement closes access even when cleanup cannot release bank ownership.
    pub(super) fn withdraw_banks(&mut self, domain: DomainId) {
        self.banks.approvals.retain(|_, plan| plan.owner != domain);
        self.devices.withdraw_owner(domain.raw());
        self.banks.assignments.retain(|_, owner| *owner != domain);
    }
}
