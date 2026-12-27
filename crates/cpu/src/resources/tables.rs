//! Shared table descriptors separate backed capacity from published SIZE.
//!
//! A growth ticket owns one exact lease across all aliases. Backing reservation
//! creates an uninstalled plan; commit compares capacity under the descriptor lock
//! and preserves intervening entry writes. Publication requires every suffix entry
//! initialized. Suspension retains the lease; only successful finish or confirmed
//! termination releases it.
use c1_isa::Table;
use std::sync::{Arc, Mutex, MutexGuard};

/// Protected identity of an authoritative descriptor; cloning never copies entries.
#[derive(Clone, Debug)]
pub struct TableHandle(
    /// One authoritative allocation and lifecycle lock shared by every alias.
    pub(super) Arc<Mutex<TableState>>,
);

/// Descriptor state serialized with entry accesses, publication and retirement.
#[derive(Debug)]
pub(super) struct TableState {
    /// False after explicit retirement; retained handles then reject access.
    pub live: bool,
    /// Whether native table indices use all 64 bits rather than the low 32.
    pub wide: bool,
    /// Optional declared maximum entry count.
    pub maximum: Option<u64>,
    /// Owned backing; length is usable capacity, not necessarily visible SIZE.
    pub entries: Vec<u64>,
    /// Published prefix length accessible to ordinary table operations.
    pub size: usize,
    /// Exclusive grower state retained across suspension.
    growth: Option<Growth>,
}

/// Unpublished suffix and initialization evidence for one growth lease.
#[derive(Debug)]
struct Growth {
    /// Non-reused identity that distinguishes this lease from later growers.
    identity: Arc<()>,
    /// Published SIZE when the lease began.
    base: usize,
    /// Exact SIZE this lease may publish.
    target: usize,
    /// One bit per suffix entry, preventing publication across initialization gaps.
    initialized: Vec<bool>,
}

/// Opaque trusted-host receipt for one grower, not a guest capability.
#[derive(Clone, Debug)]
pub struct GrowthTicket {
    /// Descriptor on which this ticket's lease was acquired.
    table: TableHandle,
    /// Lease identity checked under the descriptor lock.
    identity: Arc<()>,
    /// Original published SIZE returned to the grow operation's caller.
    old: u64,
}

/// Owned reserved storage bound to one authoritative descriptor and growth lease.
/// It cannot be cloned, redirected, or reused after successful installation.
#[derive(Debug)]
pub struct TableBackingPlan {
    /// Exact table and lease authorized to consume this reservation.
    ticket: GrowthTicket,
    /// Backed entry count that must still match at installation.
    expected: u64,
    /// Reserved zeroed backing, taken once on successful commit.
    entries: Option<Vec<u64>>,
}

impl GrowthTicket {
    /// Reserve zeroed backing after comparing the expected capacity, without publishing it.
    pub(super) fn reserve_backing(
        &self,
        expected: u64,
        capacity: usize,
    ) -> Result<TableBackingPlan, String> {
        let state = self.table.lock()?;
        self.checked(&state)?;
        if expected != state.entries.len() as u64
            || capacity < state.entries.len()
            || capacity > 1_000_000
            || state.maximum.is_some_and(|max| capacity as u64 > max)
        {
            return Err("invalid backed table capacity".into());
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(capacity)
            .map_err(|_| "table allocation failed")?;
        entries.resize(capacity, 0);
        Ok(TableBackingPlan {
            ticket: self.clone(),
            expected,
            entries: Some(entries),
        })
    }

    /// Install a matching unconsumed plan while retaining writes made since reservation.
    pub(super) fn commit_backing(&self, plan: &mut TableBackingPlan) -> Result<(), String> {
        let mut state = self.table.lock()?;
        self.checked(&state)?;
        if !Arc::ptr_eq(&self.identity, &plan.ticket.identity)
            || !Arc::ptr_eq(&self.table.0, &plan.ticket.table.0)
            || plan.expected != state.entries.len() as u64
        {
            return Err("stale or foreign table backing plan".into());
        }
        let reserved = plan.entries.as_mut().ok_or("consumed table backing plan")?;
        if reserved.len() < state.entries.len() {
            return Err("shrinking table backing".into());
        }
        // Preserve writes made since reservation, including unpublished initialization.
        reserved[..state.entries.len()].copy_from_slice(&state.entries);
        state.entries = plan.entries.take().unwrap();
        Ok(())
    }

    /// Return the published entry count captured when this lease began.
    pub fn old_size(&self) -> u64 {
        self.old
    }

    /// Require this ticket's identity to match the currently locked growth lease.
    fn checked<'a>(&self, state: &'a TableState) -> Result<&'a Growth, String> {
        state
            .growth
            .as_ref()
            .filter(|g| Arc::ptr_eq(&g.identity, &self.identity))
            .ok_or_else(|| "stale or foreign grower".into())
    }

    /// Extend owned backing under the live lease without changing published SIZE.
    pub(super) fn install_backing(&self, capacity: usize) -> Result<(), String> {
        let mut state = self.table.lock()?;
        self.checked(&state)?;
        if capacity < state.entries.len()
            || capacity > 1_000_000
            || state.maximum.is_some_and(|max| capacity as u64 > max)
        {
            return Err("invalid backed table capacity".into());
        }
        let additional = capacity - state.entries.len();
        state
            .entries
            .try_reserve_exact(additional)
            .map_err(|_| "table allocation failed")?;
        // The descriptor's usable capacity is Vec::len, never allocator capacity.
        // Extending this owned allocation preserves every authoritative entry.
        state.entries.resize(capacity, 0);
        Ok(())
    }

    /// A grower may fill only its unpublished suffix. Track each entry so out-of-order writes
    /// cannot hide a gap.
    pub(super) fn initialize(&self, raw: u64, value: u64) -> Result<(), String> {
        let mut state = self.table.lock()?;
        let index = if state.wide { raw } else { raw as u32 as u64 };
        let growth = self.checked(&state)?;
        if index < growth.base as u64
            || index >= growth.target as u64
            || index >= state.entries.len() as u64
            || state.size != growth.base
        {
            return Err("invalid growth suffix access".into());
        }
        let base = growth.base;
        state.entries[index as usize] = value;
        state.growth.as_mut().unwrap().initialized[index as usize - base] = true;
        Ok(())
    }

    /// Publish the exact target only when its complete suffix is backed and initialized.
    pub(super) fn publish(&self, raw: u64) -> Result<(), String> {
        let mut state = self.table.lock()?;
        let size = if state.wide { raw } else { raw as u32 as u64 };
        let growth = self.checked(&state)?;
        if size != growth.target as u64
            || size < state.size as u64
            || size > state.entries.len() as u64
            || growth.initialized.iter().any(|v| !v)
        {
            return Err("unbacked or incomplete growth publication".into());
        }
        // Mutex release publishes both initialized entries and SIZE together.
        state.size = size as usize;
        Ok(())
    }

    /// Trusted lifecycle notification: call only after the host has confirmed
    /// this grower cannot resume. A timeout, suspension, or missing heartbeat is
    /// not confirmation. This revokes the exact lease before permitting recovery.
    /// There is deliberately no Drop-based release or lock-stealing deadline.
    pub fn confirm_terminated(&self) -> Result<(), String> {
        let mut state = self.table.lock()?;
        let growth = self.checked(&state)?;
        let end = growth.target.min(state.entries.len());
        let start = state.size;
        state.entries[start..end].fill(0);
        state.growth = None;
        Ok(())
    }

    /// Release a matching lease after successful publication, preserving visible entries.
    pub(super) fn finish(&self) -> Result<(), String> {
        let mut state = self.table.lock()?;
        if state.size != self.checked(&state)?.target {
            return Err("growth not published".into());
        }
        state.growth = None;
        Ok(())
    }
}

impl TableHandle {
    /// Reserve the growth on the shared table, not on an importing handle. A suspended grower
    /// still owns it.
    pub(super) fn begin_growth(&self, delta: u64) -> Result<GrowthTicket, String> {
        let mut state = self.lock()?;
        if state.growth.is_some() {
            return Err("table grower still live or suspended".into());
        }
        let target = (state.size as u64)
            .checked_add(delta)
            .ok_or("table growth overflow")?;
        if target > 1_000_000
            || state.maximum.is_some_and(|max| target > max)
            || (!state.wide && target > u32::MAX as u64)
        {
            return Err("table growth exceeds maximum or budget".into());
        }
        let identity = Arc::new(());
        let old = state.size as u64;
        state.growth = Some(Growth {
            identity: identity.clone(),
            base: state.size,
            target: target as usize,
            initialized: vec![false; delta as usize],
        });
        Ok(GrowthTicket {
            table: self.clone(),
            identity,
            old,
        })
    }

    /// Allocate and initialize a descriptor within declared and simulator table limits.
    pub(super) fn new(layout: &Table) -> Result<Self, String> {
        let size = usize::try_from(layout.min).map_err(|_| "table extent overflow")?;
        if size > 1_000_000
            || layout.max.is_some_and(|m| m < layout.min)
            || (!layout.wide && layout.min > u32::MAX as u64)
        {
            return Err("invalid shared table extent".into());
        }
        let mut entries = vec![0; size];
        for (offset, values) in &layout.elements {
            let start = usize::try_from(*offset).map_err(|_| "table offset overflow")?;
            let end = start
                .checked_add(values.len())
                .ok_or("table extent overflow")?;
            entries
                .get_mut(start..end)
                .ok_or("table initializer out of bounds")?
                .copy_from_slice(values);
        }
        Ok(Self(Arc::new(Mutex::new(TableState {
            live: true,
            wide: layout.wide,
            maximum: layout.max,
            entries,
            size,
            growth: None,
        }))))
    }

    /// Acquire authoritative state only while the descriptor remains live.
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, TableState>, String> {
        let state = self.0.lock().map_err(|_| "poisoned table")?;
        if !state.live {
            return Err("stale table handle".into());
        }
        Ok(state)
    }

    /// Check index width, minimum SIZE and maximum compatibility for an importing image.
    pub(super) fn compatible(&self, layout: &Table) -> Result<(), String> {
        let state = self.lock()?;
        if state.wide != layout.wide
            || (state.size as u64) < layout.min
            || layout
                .max
                .is_some_and(|max| state.maximum.is_none_or(|actual| actual > max))
        {
            return Err("incompatible shared table layout".into());
        }
        Ok(())
    }
}

/// Reservations must serialize without publishing capacity as visible entries.
#[cfg(test)]
mod backing_tests {
    use super::*;

    /// Competing plans have one winner, and termination prevents either lease from using stale plans.
    #[test]
    fn reserved_plans_serialize_and_reject_terminated_grower() {
        let table = TableHandle::new(&Table {
            min: 1,
            max: Some(6),
            ..Default::default()
        })
        .unwrap();
        let grower = table.begin_growth(2).unwrap();
        assert!(grower.reserve_backing(1, 7).is_err());
        assert!(grower.reserve_backing(1, 0).is_err());
        let a = grower.reserve_backing(1, 3).unwrap();
        let b = grower.reserve_backing(1, 4).unwrap();
        let results = std::thread::scope(|scope| {
            let run = |mut plan| grower.commit_backing(&mut plan).is_ok();
            let one = scope.spawn(move || run(a));
            let two = scope.spawn(move || run(b));
            [one.join().unwrap(), two.join().unwrap()]
        });
        assert_eq!(results.into_iter().filter(|ok| *ok).count(), 1);
        let capacity = table.lock().unwrap().entries.len();
        let mut stale = grower.reserve_backing(capacity as u64, 5).unwrap();
        grower.confirm_terminated().unwrap();
        let successor = table.begin_growth(2).unwrap();
        assert!(grower.commit_backing(&mut stale).is_err());
        assert!(successor.commit_backing(&mut stale).is_err());
        assert_eq!(table.lock().unwrap().entries.len(), capacity);
        assert_eq!(table.lock().unwrap().size, 1);
    }

    /// Installing capacity preserves intervening writes but cannot publish an incomplete suffix.
    #[test]
    fn reserved_backing_compares_capacity_without_publishing_size() {
        let table = TableHandle::new(&Table {
            min: 2,
            max: Some(6),
            elements: vec![(0, vec![11, 22])],
            ..Default::default()
        })
        .unwrap();
        let grower = table.begin_growth(2).unwrap();
        let mut plan = grower.reserve_backing(2, 4).unwrap();
        let mut stale = grower.reserve_backing(2, 5).unwrap();
        table.lock().unwrap().entries[0] = 99;
        grower.commit_backing(&mut plan).unwrap();
        assert!(grower.commit_backing(&mut stale).is_err());
        assert!(grower.commit_backing(&mut plan).is_err());
        let state = table.lock().unwrap();
        assert_eq!(state.size, 2);
        assert_eq!(state.entries, [99, 22, 0, 0]);
        drop(state);
        grower.initialize(2, 33).unwrap();
        assert!(grower.publish(4).is_err());
        grower.initialize(3, 44).unwrap();
        grower.publish(4).unwrap();
        assert_eq!(table.lock().unwrap().size, 4);
    }
}
