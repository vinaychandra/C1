//! Serialized protected ownership service for the C1 simulator. The host adapter
//! supplies the actual acting domain; a guest operand is never an actor. Host
//! provisioning is trusted. One call commits at a time; no bus, DMA, or hardware
//! coherence is modeled. No API returns a backing frame or mutable page reference.
//!
//! The adapter maps context domains and local memory indices to this service's
//! identities and keeps copy/wait tickets per worker. Handles belong to one
//! service lifetime; they must not cross a reset or enter a different service.
//! The standalone lifecycle hooks are not CPU dispatch or fault-delivery forms.

use std::collections::{BTreeMap, BTreeSet};

#[path = "ownership/access.rs"]
mod access;
#[path = "ownership/bulk.rs"]
mod bulk;
#[path = "ownership/grants.rs"]
mod grants;
#[path = "ownership/wait.rs"]
mod wait;

pub use access::Rmw;
pub use bulk::{CopyError, CopySide, CopyStart, CopyStep, MAX_COPY_SCRATCH};
use grants::{Grant, Window};
pub use wait::{WaitError, WaitOutcome, WaitStart, WaitWidth};

pub const PAGE_BYTES: usize = 1 << 16;
pub type DomainId = u64;

macro_rules! ids {
    ($($id:ident),+ $(,)?) => { $(
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
        pub struct $id(u64);
    )+ };
}
ids!(
    MemoryId,
    BindingId,
    WindowId,
    GrantId,
    MappingVersion,
    WaitId,
    CopyId
);

// Slot conversion carries identity only. Each service checks the named object,
// live holder and rights; a revoked grant ID can still guard WINDOW.RELEASE.
macro_rules! slot_ids {
    ($($id:ident),+) => { $(
        impl $id {
            pub fn raw(self) -> u64 { self.0 }
            pub(crate) fn from_slot(slot: u64) -> Self { Self(slot) }
        }
    )+ };
}
slot_ids!(MemoryId, WindowId, GrantId);

impl MappingVersion {
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// Generic checked-management refusal (not an architectural data fault).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Unavailable;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rights(u8);
impl Rights {
    pub const READ: Self = Self(1);
    pub const WRITE: Self = Self(2);
    pub const RW: Self = Self(3);

    pub fn from_bits(bits: u32) -> Option<Self> {
        (bits <= 3).then_some(Self(bits as u8))
    }

    pub(crate) fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressWidth {
    I32,
    I64,
}

impl AddressWidth {
    fn max_pages(self) -> u64 {
        match self {
            Self::I32 => 1 << 16,
            Self::I64 => 1 << 48,
        }
    }

    fn accepts(self, address: u64) -> bool {
        self == Self::I64 || u32::try_from(address).is_ok()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Width {
    B1,
    B2,
    B4,
    B8,
}

impl Width {
    fn bytes(self) -> usize {
        1 << self as usize
    }
}

/// Domain-local fault details. Local memory indices belong to the CPU adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessFault {
    pub cause: u16,
    pub address: u64,
    pub retryable: bool,
    flags: u64,
}

impl AccessFault {
    pub fn info1(self, local_index: u32) -> u64 {
        self.flags | u64::from(local_index)
    }
}

struct Memory {
    owner: DomainId,
    width: AddressWidth,
    limit: u64,
    surrender: bool,
    version: MappingVersion,
    // A missing frame inside the published extent is a surrendered hole.
    frames: Vec<Option<usize>>,
}

#[derive(Clone, Copy)]
struct Binding {
    holder: DomainId,
    target: Target,
    rights: Rights,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Target {
    Memory(MemoryId),
    Window(WindowId),
}

#[derive(Default)]
enum DomainState {
    #[default]
    Active,
    Suspended,
    Terminated,
    Reclaimed,
}

#[derive(Default)]
struct Domain {
    state: DomainState,
    retirement_scope: BTreeSet<DomainId>,
}

pub struct Ownership {
    next: u64,
    domains: BTreeMap<DomainId, Domain>,
    memories: BTreeMap<MemoryId, Memory>,
    bindings: BTreeMap<BindingId, Binding>,
    windows: BTreeMap<WindowId, Window>,
    grants: BTreeMap<GrantId, Grant>,
    waits: BTreeMap<WaitId, wait::Waiter>,
    copies: BTreeMap<CopyId, bulk::CopyState>,
    now: u128,
    frames: Vec<Box<[u8]>>,
    free: Vec<usize>,
}

impl Ownership {
    /// Initialize the host-configured model RAM budget, all free and zeroed.
    pub fn new(page_budget: usize) -> Self {
        Self {
            next: 1,
            domains: BTreeMap::new(),
            memories: BTreeMap::new(),
            bindings: BTreeMap::new(),
            windows: BTreeMap::new(),
            grants: BTreeMap::new(),
            waits: BTreeMap::new(),
            copies: BTreeMap::new(),
            now: 0,
            frames: (0..page_budget)
                .map(|_| vec![0; PAGE_BYTES].into_boxed_slice())
                .collect(),
            free: (0..page_budget).rev().collect(),
        }
    }

    fn fresh(&mut self) -> Result<u64, Unavailable> {
        let id = self.next;
        self.next = id.checked_add(1).ok_or(Unavailable)?;
        Ok(id)
    }

    /// Host-only provisioning, not a checked guest DOMAIN.CREATE form.
    pub fn provision_domain(&mut self) -> Result<DomainId, Unavailable> {
        let id = self.fresh()?;
        self.domains.insert(id, Domain::default());
        Ok(id)
    }

    fn live(&self, actor: DomainId) -> Result<(), Unavailable> {
        matches!(
            self.domains.get(&actor).map(|d| &d.state),
            Some(DomainState::Active)
        )
        .then_some(())
        .ok_or(Unavailable)
    }

    fn resumable(&self, domain: DomainId) -> Result<(), Unavailable> {
        matches!(
            self.domains.get(&domain).map(|d| &d.state),
            Some(DomainState::Active | DomainState::Suspended)
        )
        .then_some(())
        .ok_or(Unavailable)
    }

    /// Publish an ordinary memory only after its initial backing is available.
    pub fn create_memory(
        &mut self,
        owner: DomainId,
        width: AddressWidth,
        pages: u64,
        max: u64,
        surrender: bool,
    ) -> Result<MemoryId, Unavailable> {
        self.live(owner)?;
        if pages > max || max > width.max_pages() || pages > self.free.len() as u64 {
            return Err(Unavailable);
        }
        let id = MemoryId(self.fresh()?);
        let frames = (0..pages).map(|_| self.free.pop()).collect();
        self.memories.insert(
            id,
            Memory {
                owner,
                width,
                limit: max,
                surrender,
                frames,
                version: MappingVersion(id.0),
            },
        );
        Ok(id)
    }

    fn memory_owned(&self, actor: DomainId, id: MemoryId) -> Result<&Memory, Unavailable> {
        self.live(actor)?;
        self.memories
            .get(&id)
            .filter(|m| m.owner == actor)
            .ok_or(Unavailable)
    }

    /// Mint another view of the same owner memory, with independent rights.
    pub fn bind_memory(
        &mut self,
        actor: DomainId,
        memory: MemoryId,
        rights: Rights,
    ) -> Result<BindingId, Unavailable> {
        self.memory_owned(actor, memory)?;
        self.make_binding(actor, Target::Memory(memory), rights)
    }

    fn make_binding(
        &mut self,
        actor: DomainId,
        target: Target,
        rights: Rights,
    ) -> Result<BindingId, Unavailable> {
        let id = BindingId(self.fresh()?);
        self.bindings.insert(
            id,
            Binding {
                holder: actor,
                target,
                rights,
            },
        );
        Ok(id)
    }

    fn binding(&self, actor: DomainId, binding: BindingId) -> Result<Binding, Unavailable> {
        self.live(actor)?;
        self.bindings
            .get(&binding)
            .copied()
            .filter(|b| b.holder == actor)
            .ok_or(Unavailable)
    }

    pub fn size(&self, actor: DomainId, binding: BindingId) -> Result<u64, Unavailable> {
        let b = self.binding(actor, binding)?;
        Ok(self.extent(b).1)
    }

    pub(crate) fn binding_shape(
        &self,
        actor: DomainId,
        binding: BindingId,
    ) -> Result<(AddressWidth, u64, u64), Unavailable> {
        let b = self.binding(actor, binding)?;
        let (width, pages) = self.extent(b);
        let max = match b.target {
            Target::Memory(id) => self.memories[&id].limit,
            Target::Window(_) => pages,
        };
        Ok((width, pages, max))
    }

    /// Trusted runtime growth helper: ordinary allocation failure or a positive
    /// window growth returns all ones in the binding's declared address width.
    pub fn grow(
        &mut self,
        actor: DomainId,
        binding: BindingId,
        delta: u64,
    ) -> Result<u64, Unavailable> {
        let b = self.binding(actor, binding)?;
        let (width, old) = self.extent(b);
        if delta == 0 {
            return Ok(old);
        }
        if let Target::Memory(memory) = b.target
            && width.accepts(delta)
            && let Some(new) = old.checked_add(delta)
            && self.publish_growth(actor, memory, old, new).is_ok()
        {
            return Ok(old);
        }
        Ok(match width {
            AddressWidth::I32 => u32::MAX.into(),
            AddressWidth::I64 => u64::MAX,
        })
    }

    fn clear(&mut self, frame: usize) {
        self.frames[frame].fill(0);
        self.free.push(frame);
    }

    pub fn surrender(
        &mut self,
        owner: DomainId,
        id: MemoryId,
        page: u64,
    ) -> Result<(), Unavailable> {
        let m = self.memory_owned(owner, id)?;
        let page = usize::try_from(page).map_err(|_| Unavailable)?;
        if !m.surrender || m.frames.get(page).and_then(|f| *f).is_none() {
            return Err(Unavailable);
        }
        if self.has_live_grant(id, page as u64)
            || self.has_owner_wait(id, page as u64)
            || self.copy_uses_page(Target::Memory(id), page as u64)
        {
            return Err(Unavailable);
        }
        let version = MappingVersion(self.fresh()?);
        let m = self.memories.get_mut(&id).unwrap();
        let frame = m.frames[page].take().unwrap();
        m.version = version;
        self.clear(frame);
        Ok(())
    }

    pub fn reacquire(
        &mut self,
        owner: DomainId,
        id: MemoryId,
        page: u64,
    ) -> Result<(), Unavailable> {
        let m = self.memory_owned(owner, id)?;
        let page = usize::try_from(page).map_err(|_| Unavailable)?;
        if !m.surrender || m.frames.get(page) != Some(&None) {
            return Err(Unavailable);
        }
        let frame = *self.free.last().ok_or(Unavailable)?;
        let version = MappingVersion(self.fresh()?);
        self.free.pop();
        let m = self.memories.get_mut(&id).unwrap();
        m.frames[page] = Some(frame);
        m.version = version;
        Ok(())
    }

    /// Checked append with an optimistic count guard. Returns the old count.
    pub fn publish_growth(
        &mut self,
        owner: DomainId,
        id: MemoryId,
        expected: u64,
        new: u64,
    ) -> Result<u64, Unavailable> {
        let m = self.memory_owned(owner, id)?;
        if expected != m.frames.len() as u64
            || new < expected
            || new > m.limit
            || new - expected > self.free.len() as u64
        {
            return Err(Unavailable);
        }
        if expected != new {
            let version = MappingVersion(self.fresh()?);
            let suffix = (expected..new).map(|_| self.free.pop());
            let m = self.memories.get_mut(&id).unwrap();
            m.frames.extend(suffix);
            m.version = version;
        }
        Ok(expected)
    }

    pub fn mapping_version(
        &self,
        owner: DomainId,
        memory: MemoryId,
    ) -> Result<MappingVersion, Unavailable> {
        Ok(self.memory_owned(owner, memory)?.version)
    }

    /// Relocate one backed page using protected free RAM, with no externally
    /// supplied frame or bytes. The stable original object/offset is unchanged.
    pub fn publish_remap(
        &mut self,
        owner: DomainId,
        memory: MemoryId,
        expected: MappingVersion,
        page: u64,
    ) -> Result<MappingVersion, Unavailable> {
        let m = self.memory_owned(owner, memory)?;
        let page = usize::try_from(page).map_err(|_| Unavailable)?;
        if m.version != expected {
            return Err(Unavailable);
        }
        let old = m.frames.get(page).copied().flatten().ok_or(Unavailable)?;
        let new = *self.free.last().ok_or(Unavailable)?;
        let version = MappingVersion(self.fresh()?);
        self.free.pop();
        let (low, high) = self.frames.split_at_mut(old.max(new));
        if old < new {
            high[0].copy_from_slice(&low[old]);
        } else {
            low[new].copy_from_slice(&high[0]);
        }
        let m = self.memories.get_mut(&memory).unwrap();
        m.frames[page] = Some(new);
        m.version = version;
        self.clear(old);
        Ok(version)
    }
}

#[cfg(test)]
#[path = "ownership/copy_tests.rs"]
mod copy_tests;
#[cfg(test)]
#[path = "ownership/tests.rs"]
mod tests;
