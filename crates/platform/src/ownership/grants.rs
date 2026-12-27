//! Borrowing windows, attenuated grants and domain retirement.
//!
//! Grants name original memory pages rather than frames. Delegation preserves
//! the original grant's lifetime, while slot release is explicit recipient
//! cleanup. Termination withdraws access before reclamation clears owned RAM.

use super::*;

/// Live authority over a nonempty run of original memory pages.
#[derive(Clone, Copy)]
pub(super) struct Grant {
    /// Root grant whose withdrawal invalidates every derivative.
    pub(super) original: GrantId,
    /// Domain allowed to delegate or map this handle.
    holder: DomainId,
    /// Original memory, unchanged by delegation or remapping.
    memory: MemoryId,
    /// Inclusive first page in the original memory.
    first: u64,
    /// Exclusive end page in the original memory.
    end: u64,
    /// Maximum rights available to derived grants and slots.
    rights: Rights,
}

impl Grant {
    /// Accept only a nonempty, nonoverflowing subrange with no added rights.
    fn permits(self, first: u64, count: u64, rights: Rights) -> bool {
        first >= self.first
            && count != 0
            && first.checked_add(count).is_some_and(|end| end <= self.end)
            && self.rights.contains(rights)
    }
}

/// One borrowed page mapping retained even after its grant is revoked.
#[derive(Clone, Copy)]
pub(super) struct Slot {
    /// Exact handle required by the recipient's guarded release.
    grant: GrantId,
    /// Root grant checked on every data access.
    pub(super) original: GrantId,
    /// Stable original memory identity, not a physical frame.
    pub(super) memory: MemoryId,
    /// Page index in the original memory.
    pub(super) page: u64,
    /// Per-page permission ceiling within the window binding.
    pub(super) rights: Rights,
}

/// Fixed-size address space populated by explicit borrowed-page mappings.
pub(super) struct Window {
    /// Domain allowed to bind, map and release slots.
    owner: DomainId,
    /// Address operand width for this window.
    pub(super) width: AddressWidth,
    /// Fixed logical extent, including empty slots.
    pub(super) pages: u64,
    /// Occupied local pages; revoked entries remain until explicitly released.
    pub(super) slots: BTreeMap<u64, Slot>,
}

impl Ownership {
    /// Create an empty fixed-size borrowing window without allocating RAM pages.
    pub fn create_window(
        &mut self,
        holder: DomainId,
        width: AddressWidth,
        pages: u64,
    ) -> Result<WindowId, Unavailable> {
        self.live(holder)?;
        if pages > width.max_pages() {
            return Err(Unavailable);
        }
        let id = WindowId(self.fresh()?);
        self.windows.insert(
            id,
            Window {
                owner: holder,
                width,
                pages,
                slots: BTreeMap::new(),
            },
        );
        Ok(id)
    }

    /// Require active ownership before reading or changing a window's metadata.
    fn window_owned(&self, actor: DomainId, id: WindowId) -> Result<&Window, Unavailable> {
        self.live(actor)?;
        self.windows
            .get(&id)
            .filter(|w| w.owner == actor)
            .ok_or(Unavailable)
    }

    /// Mint a holder-local view whose rights also constrain every mapped slot.
    pub fn bind_window(
        &mut self,
        actor: DomainId,
        window: WindowId,
        rights: Rights,
    ) -> Result<BindingId, Unavailable> {
        self.window_owned(actor, window)?;
        self.make_binding(actor, Target::Window(window), rights)
    }

    /// Issue an original grant over a nonempty, fully backed owner page run.
    /// The recipient may be suspended; page numbers are relative to the original memory.
    pub fn issue(
        &mut self,
        owner: DomainId,
        memory: MemoryId,
        first: u64,
        count: u64,
        recipient: DomainId,
        rights: Rights,
    ) -> Result<GrantId, Unavailable> {
        self.resumable(recipient)?;
        let m = self.memory_owned(owner, memory)?;
        let end = first.checked_add(count).ok_or(Unavailable)?;
        if count == 0
            || end > m.frames.len() as u64
            || m.frames[first as usize..end as usize]
                .iter()
                .any(Option::is_none)
        {
            return Err(Unavailable);
        }
        let id = GrantId(self.fresh()?);
        self.grants.insert(
            id,
            Grant {
                original: id,
                holder: recipient,
                memory,
                first,
                end,
                rights,
            },
        );
        Ok(id)
    }

    /// Resolve a live grant handle only for its active holder.
    fn held_grant(&self, actor: DomainId, id: GrantId) -> Result<Grant, Unavailable> {
        self.live(actor)?;
        self.grants
            .get(&id)
            .copied()
            .filter(|g| g.holder == actor)
            .ok_or(Unavailable)
    }

    /// Attenuate a held grant without changing its original lifetime or page coordinates.
    /// Neither the page range nor rights may grow, and the recipient must be resumable.
    pub fn delegate(
        &mut self,
        holder: DomainId,
        grant: GrantId,
        first: u64,
        count: u64,
        recipient: DomainId,
        rights: Rights,
    ) -> Result<GrantId, Unavailable> {
        self.resumable(recipient)?;
        let g = self.held_grant(holder, grant)?;
        if !g.permits(first, count, rights) {
            return Err(Unavailable);
        }
        let id = GrantId(self.fresh()?);
        self.grants.insert(
            id,
            Grant {
                holder: recipient,
                first,
                end: first + count,
                rights,
                ..g
            },
        );
        Ok(id)
    }

    /// Populate empty window slots from a held grant in one checked publication.
    /// Both ranges are measured in pages; existing slots are never overwritten.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirror the six WINDOW.MAP operands plus the trusted actor"
    )]
    pub fn map_window(
        &mut self,
        holder: DomainId,
        window: WindowId,
        slot: u64,
        grant: GrantId,
        first: u64,
        count: u64,
        rights: Rights,
    ) -> Result<(), Unavailable> {
        let w = self.window_owned(holder, window)?;
        let g = self.held_grant(holder, grant)?;
        let end = slot.checked_add(count).ok_or(Unavailable)?;
        if end > w.pages
            || !g.permits(first, count, rights)
            || w.slots.range(slot..end).next().is_some()
        {
            return Err(Unavailable);
        }
        let w = self.windows.get_mut(&window).unwrap();
        for (slot, page) in (slot..end).zip(first..) {
            w.slots.insert(
                slot,
                Slot {
                    grant,
                    original: g.original,
                    memory: g.memory,
                    page,
                    rights,
                },
            );
        }
        Ok(())
    }

    /// The recipient must retire old logical references before reusing a slot.
    /// No owner action is needed, and the grant's other mappings are untouched.
    pub fn release_slot(
        &mut self,
        holder: DomainId,
        window: WindowId,
        slot: u64,
        expected: GrantId,
    ) -> Result<(), Unavailable> {
        let w = self.window_owned(holder, window)?;
        if w.slots.get(&slot).is_none_or(|s| s.grant != expected)
            || self.has_slot_wait(window, slot)
            || self.copy_uses_page(Target::Window(window), slot)
        {
            return Err(Unavailable);
        }
        self.windows.get_mut(&window).unwrap().slots.remove(&slot);
        Ok(())
    }

    /// Withdraw an owner's original grant and every derivative, leaving slots occupied.
    /// Pending borrowed waits become revocation faults unless already resolved.
    pub fn revoke(&mut self, owner: DomainId, original: GrantId) -> Result<(), Unavailable> {
        let g = self
            .grants
            .get(&original)
            .filter(|g| g.original == original)
            .ok_or(Unavailable)?;
        self.memory_owned(owner, g.memory)?;
        self.withdraw(original);
        Ok(())
    }

    /// Cut off a grant family and resolve its still-pending waiters atomically.
    fn withdraw(&mut self, original: GrantId) {
        // Slots retain their expected ID, not a frame. Removing the original
        // makes every derived slot inaccessible even before recipient cleanup.
        self.grants.retain(|_, g| g.original != original);
        self.cancel_grant_waits(original);
    }

    /// Detect original grant coverage that prevents surrender of an owned page.
    pub(super) fn has_live_grant(&self, memory: MemoryId, page: u64) -> bool {
        self.grants.iter().any(|(id, g)| {
            *id == g.original && g.memory == memory && (g.first..g.end).contains(&page)
        })
    }

    /// Host-only installation of exact lifetime-scoped lifecycle authority.
    pub fn provision_retirement_scope(
        &mut self,
        manager: DomainId,
        target: DomainId,
    ) -> Result<(), Unavailable> {
        self.resumable(manager)?;
        self.resumable(target)?;
        self.domains
            .get_mut(&manager)
            .unwrap()
            .retirement_scope
            .insert(target);
        Ok(())
    }

    /// Host-only scheduling hook for this domain-level model, not context SWITCH.
    pub fn set_suspended(&mut self, domain: DomainId, suspended: bool) -> Result<(), Unavailable> {
        self.resumable(domain)?;
        self.domains.get_mut(&domain).unwrap().state = if suspended {
            DomainState::Suspended
        } else {
            DomainState::Active
        };
        Ok(())
    }

    /// Require an active manager with exact host-provisioned retirement authority.
    fn require_retirement_scope(
        &self,
        manager: DomainId,
        target: DomainId,
    ) -> Result<(), Unavailable> {
        self.live(manager)?;
        self.domains[&manager]
            .retirement_scope
            .contains(&target)
            .then_some(())
            .ok_or(Unavailable)
    }

    /// Irreversibly withdraw a managed domain's access without yet freeing its RAM.
    pub fn terminate(&mut self, manager: DomainId, target: DomainId) -> Result<(), Unavailable> {
        self.require_retirement_scope(manager, target)?;
        self.withdraw_domain(target)
    }

    /// Serialized Machine adapter only: current Contexts authority was checked
    /// immediately before this call. Never install a persistent management grant.
    pub(crate) fn withdraw_domain(&mut self, target: DomainId) -> Result<(), Unavailable> {
        self.resumable(target)?;
        let originals: Vec<_> = self
            .grants
            .iter()
            .filter_map(|(&id, g)| {
                (g.original == id && self.memories[&g.memory].owner == target).then_some(id)
            })
            .collect();
        self.domains.get_mut(&target).unwrap().state = DomainState::Terminated;
        self.discard_domain_waits(target);
        self.discard_domain_copies(target);
        for original in originals {
            self.withdraw(original);
        }
        // Originals issued to the deceased holder must still authorize surviving
        // derivatives. Derived handles held only by the deceased can be removed.
        self.grants
            .retain(|&id, g| g.holder != target || id == g.original);
        self.bindings.retain(|_, b| b.holder != target);
        self.windows.retain(|_, w| w.owner != target);
        Ok(())
    }

    /// Forced reclaim cannot terminate, inspect, or remap another domain.
    pub fn reclaim(&mut self, manager: DomainId, target: DomainId) -> Result<(), Unavailable> {
        self.require_retirement_scope(manager, target)?;
        if !matches!(self.domains[&target].state, DomainState::Terminated) {
            return Err(Unavailable);
        }
        let owned: Vec<_> = self
            .memories
            .iter()
            .filter_map(|(&id, m)| (m.owner == target).then_some(id))
            .collect();
        for id in owned {
            for frame in self
                .memories
                .remove(&id)
                .unwrap()
                .frames
                .into_iter()
                .flatten()
            {
                self.clear(frame);
            }
        }
        self.domains.get_mut(&target).unwrap().state = DomainState::Reclaimed;
        Ok(())
    }
}
