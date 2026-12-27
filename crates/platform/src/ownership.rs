//! Track which domain may read or write each memory page.
//!
//! Start with [`Ownership::provision_domain`] and [`Ownership::create_memory`].
//! An owned memory has a [`MemoryId`]. The program accesses it through a
//! [`BindingId`] returned by [`Ownership::bind_memory`]. That distinction matters
//! when two domains can see the same bytes.
//!
//! For example, the owner can use [`Ownership::issue`] to lend a page. The
//! borrower maps the [`GrantId`] into a window with [`Ownership::map_window`].
//! Each access checks the original grant, so revoking it closes the borrowed view
//! without touching the owner's bytes. [`Ownership::wait`] matches addresses by
//! underlying memory and byte offset, even through different views.
//!
//! The host supplies the acting domain. Handles belong to this service instance
//! and do not survive reset. [`MappingVersion`] guards changes to page backing;
//! [`WaitId`] and [`CopyId`] let the machine resume work without exposing physical
//! addresses to the guest. The simulator orders operations one at a time.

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

/// Bytes in one C1 memory page (64 KiB).
pub const PAGE_BYTES: usize = 1 << 16;
/// Trusted domain identity within one ownership-service lifetime.
pub type DomainId = u64;

/// Generate opaque identities that cannot be confused across object classes.
macro_rules! ids {
    ($($id:ident),+ $(,)?) => { $(
        /// Opaque service-local identity; possession alone conveys no authority.
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
        pub struct $id(
            /// Monotonic identity allocated by this service, never a frame address.
            u64
        );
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
/// Add ABI-slot conversion without bypassing object and authority checks.
macro_rules! slot_ids {
    ($($id:ident),+) => { $(
        impl $id {
            /// Encode the identity in an ABI slot, without granting access.
            pub fn raw(self) -> u64 { self.0 }
            /// Decode an untrusted identity for subsequent service validation.
            pub(crate) fn from_slot(slot: u64) -> Self { Self(slot) }
        }
    )+ };
}
slot_ids!(MemoryId, WindowId, GrantId);

impl MappingVersion {
    /// Return the optimistic mapping guard carried by checked requests.
    pub fn raw(self) -> u64 {
        self.0
    }
}

/// Generic checked-management refusal (not an architectural data fault).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Unavailable;

/// Independent read/write permissions; aliases never combine their rights.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rights(
    /// Read in bit zero and write in bit one.
    u8,
);
impl Rights {
    /// Permit reads, including atomic wait comparisons.
    pub const READ: Self = Self(1);
    /// Permit writes, including notifications.
    pub const WRITE: Self = Self(2);
    /// Permit both reads and writes, as required for atomic RMW.
    pub const RW: Self = Self(3);

    /// Decode a two-bit permission mask, accepting zero and rejecting reserved bits.
    pub fn from_bits(bits: u32) -> Option<Self> {
        (bits <= 3).then_some(Self(bits as u8))
    }

    /// Test whether every requested permission is present in this mask.
    pub(crate) fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// Declared address size of a memory or fixed-size borrowing window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressWidth {
    /// 32-bit byte addresses, permitting up to 2^16 pages.
    I32,
    /// 64-bit byte addresses, permitting up to 2^48 pages.
    I64,
}

impl AddressWidth {
    /// Maximum page count whose bytes fit the declared address space.
    fn max_pages(self) -> u64 {
        match self {
            Self::I32 => 1 << 16,
            Self::I64 => 1 << 48,
        }
    }

    /// Reject operands with bits outside the declared address width.
    fn accepts(self, address: u64) -> bool {
        self == Self::I64 || u32::try_from(address).is_ok()
    }
}

/// Scalar transfer size; variant order also encodes architectural width flags.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Width {
    /// One byte.
    B1,
    /// Two bytes.
    B2,
    /// Four bytes.
    B4,
    /// Eight bytes.
    B8,
}

impl Width {
    /// Number of bytes read or written by this scalar access.
    fn bytes(self) -> usize {
        1 << self as usize
    }
}

/// Domain-local fault details. Local memory indices belong to the CPU adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccessFault {
    /// Architectural data-fault cause code.
    pub cause: u16,
    /// Faulting byte address in the caller's binding, not the original memory.
    pub address: u64,
    /// Whether the architectural operation may retry; ownership faults set false.
    pub retryable: bool,
    /// Packed intent, width and reason bits, excluding the local memory index.
    flags: u64,
}

impl AccessFault {
    /// Combine protected fault flags with the adapter's local memory index.
    pub fn info1(self, local_index: u32) -> u64 {
        self.flags | u64::from(local_index)
    }
}

/// Owner memory with a stable identity and replaceable page backing.
struct Memory {
    /// Domain authorized to publish or surrender backing.
    owner: DomainId,
    /// Address operand width shared by all owner bindings.
    width: AddressWidth,
    /// Maximum published extent in pages.
    limit: u64,
    /// Whether individual pages may be surrendered and reacquired.
    surrender: bool,
    /// Optimistic guard changed by backing or extent publication.
    version: MappingVersion,
    /// Frame indices by logical page; `None` is a surrendered hole.
    frames: Vec<Option<usize>>,
}

/// Domain-held view with permissions independent of other views.
#[derive(Clone, Copy)]
struct Binding {
    /// Only this active domain may use the binding.
    holder: DomainId,
    /// Stable logical object viewed by this binding.
    target: Target,
    /// Outer permission ceiling, checked before page-level rights.
    rights: Rights,
}

/// Logical object named by a binding or outstanding copy reference.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Target {
    /// Direct view of an owned memory.
    Memory(MemoryId),
    /// Borrowed view through independently mapped slots.
    Window(WindowId),
}

/// Lifecycle gate separating scheduling, access withdrawal and RAM reclamation.
#[derive(Default)]
enum DomainState {
    /// May perform checked operations and data accesses.
    #[default]
    Active,
    /// Retains resources but cannot act until resumed.
    Suspended,
    /// Access has been withdrawn; owned backing awaits reclamation.
    Terminated,
    /// Owned backing has been cleared and returned to the free pool.
    Reclaimed,
}

/// Lifecycle state and host-provisioned retirement authority for one domain.
#[derive(Default)]
struct Domain {
    /// Current access and resource-retirement phase.
    state: DomainState,
    /// Exact domain identities this manager may terminate or reclaim.
    retirement_scope: BTreeSet<DomainId>,
}

/// Serialized authority, logical mappings and protected RAM for one model lifetime.
/// Callers supply a trusted actor; guest-supplied handles are checked against it.
pub struct Ownership {
    /// Next identity shared by all object classes and mapping versions.
    next: u64,
    /// Provisioned domains, including retired identities.
    domains: BTreeMap<DomainId, Domain>,
    /// Owned memories and their current backing.
    memories: BTreeMap<MemoryId, Memory>,
    /// Holder-scoped access views.
    bindings: BTreeMap<BindingId, Binding>,
    /// Fixed logical extents containing borrowed page slots.
    windows: BTreeMap<WindowId, Window>,
    /// Live original and attenuated grants.
    grants: BTreeMap<GrantId, Grant>,
    /// Pending and ready wait tickets awaiting consumption or teardown.
    waits: BTreeMap<WaitId, wait::Waiter>,
    /// Interruptible copies retaining logical references and protected scratch.
    copies: BTreeMap<CopyId, bulk::CopyState>,
    /// Monotonic coordinator time in the same units as wait timeouts.
    now: u128,
    /// Fixed host-provisioned RAM pool, inaccessible through public references.
    frames: Vec<Box<[u8]>>,
    /// Cleared frame indices available for allocation.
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

    /// Allocate a never-reused identity, refusing exhaustion without wrapping.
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

    /// Require an active actor, excluding suspended and retired domains.
    fn live(&self, actor: DomainId) -> Result<(), Unavailable> {
        matches!(
            self.domains.get(&actor).map(|d| &d.state),
            Some(DomainState::Active)
        )
        .then_some(())
        .ok_or(Unavailable)
    }

    /// Accept active or suspended domains, but never revive retired identities.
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

    /// Validate active ownership before exposing protected memory metadata.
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

    /// Install a view after the caller has validated ownership of its target.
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

    /// Resolve a binding only for its active holder.
    fn binding(&self, actor: DomainId, binding: BindingId) -> Result<Binding, Unavailable> {
        self.live(actor)?;
        self.bindings
            .get(&binding)
            .copied()
            .filter(|b| b.holder == actor)
            .ok_or(Unavailable)
    }

    /// Return the logical extent in pages, including unmapped or surrendered pages.
    pub fn size(&self, actor: DomainId, binding: BindingId) -> Result<u64, Unavailable> {
        let b = self.binding(actor, binding)?;
        Ok(self.extent(b).1)
    }

    /// Return address width, current pages and maximum pages for the CPU adapter.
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

    /// Scrub a retired frame before making it available to another allocation.
    fn clear(&mut self, frame: usize) {
        self.frames[frame].fill(0);
        self.free.push(frame);
    }

    /// Replace one owned page with a hole and clear its backing for reuse.
    /// Live grants, pending owner waits and copies referencing the page refuse surrender.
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

    /// Fill a surrendered hole with zeroed RAM without changing the logical extent.
    /// Refusal leaves both backing and mapping version unchanged.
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

    /// Read the owner's current optimistic guard for mapping publication.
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
