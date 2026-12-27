//! Native grant requests resolve the actor from the resident, never from guest operands.
//! Send policy limits new issue and delegation; ownership validates mappings and revocation.
use super::{ContextId, DomainId, Machine};
use crate::ownership::{GrantId, MemoryId, Rights, Unavailable, WindowId};

/// Reject noncanonical or undefined rights bits before consulting ownership state.
fn rights(slot: u64) -> Result<Rights, Unavailable> {
    u32::try_from(slot)
        .ok()
        .and_then(Rights::from_bits)
        .ok_or(Unavailable)
}

impl Machine<'_> {
    /// Trusted policy for future sends, not a grant or a retroactive revocation.
    pub fn allow_grants(
        &mut self,
        sender: DomainId,
        recipient: DomainId,
        ceiling: Rights,
    ) -> Result<(), Unavailable> {
        if !self.contexts.domain_live(sender) || !self.contexts.domain_live(recipient) {
            return Err(Unavailable);
        }
        self.grant_routes
            .insert((sender, recipient.raw()), (recipient, ceiling));
        Ok(())
    }

    /// Resolve the actor from the resident and check current recipient policy before minting a handle.
    pub(super) fn grant_request(
        &mut self,
        id: ContextId,
        form: u16,
        args: &[u64],
    ) -> Result<u64, Unavailable> {
        let domain = self.residents[&id].domain;
        let actor = *self.memory_domains.get(&domain).ok_or(Unavailable)?;
        match (form, args) {
            (0x40 | 0x41, &[object, first, count, recipient, bits]) => {
                let requested = rights(bits)?;
                let &(peer, ceiling) = self
                    .grant_routes
                    .get(&(domain, recipient))
                    .ok_or(Unavailable)?;
                if !self.contexts.domain_live(peer) || !ceiling.contains(requested) {
                    return Err(Unavailable);
                }
                let target = *self.memory_domains.get(&peer).ok_or(Unavailable)?;
                let grant = if form == 0x40 {
                    self.ownership.issue(
                        actor,
                        MemoryId::from_slot(object),
                        first,
                        count,
                        target,
                        requested,
                    )?
                } else {
                    self.ownership.delegate(
                        actor,
                        GrantId::from_slot(object),
                        first,
                        count,
                        target,
                        requested,
                    )?
                };
                return Ok(grant.raw());
            }
            (0x42, &[window, slot, grant, first, count, bits]) => self.ownership.map_window(
                actor,
                WindowId::from_slot(window),
                slot,
                GrantId::from_slot(grant),
                first,
                count,
                rights(bits)?,
            )?,
            (0x43, &[window, slot, expected]) => self.ownership.release_slot(
                actor,
                WindowId::from_slot(window),
                slot,
                GrantId::from_slot(expected),
            )?,
            (0x44, &[grant]) => self.ownership.revoke(actor, GrantId::from_slot(grant))?,
            _ => unreachable!("request shape checked by Machine::system"),
        }
        Ok(0)
    }
}
