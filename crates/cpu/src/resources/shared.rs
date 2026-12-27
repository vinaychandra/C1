//! Trusted host resource bindings. Handles are identities, never guest addresses.
//!
//! Global re-exports retain the defining allocation and lifetime directly, so an
//! intermediary can disappear without breaking an import. Explicit retirement
//! invalidates access; reuse installs a fresh identity under the same storage lock.
//! Table aliases likewise share one descriptor, including its growth exclusion.
use super::tables::{GrowthTicket, TableHandle};
use c1_isa::Image;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Defining global allocation whose contents and lifetime change under one lock.
#[derive(Debug)]
struct Globals {
    /// Identity of the current allocation lifetime, compared by pointer equality.
    lifetime: Arc<()>,
    /// Whether this lifetime still authorizes access.
    live: bool,
    /// Eight-byte global cells, including independently addressable narrow halves.
    words: Vec<u64>,
}

/// Flattened reference to one defining storage allocation and byte offset.
#[derive(Clone, Debug)]
pub struct GlobalHandle {
    /// Shared defining allocation, never an intermediary binding chain.
    storage: Arc<Mutex<Globals>>,
    /// Lifetime captured at export; old aliases cannot follow reuse.
    lifetime: Arc<()>,
    /// Byte offset of the defining cell or narrow half-cell.
    offset: u64,
}

/// Opt-in authoritative resources. Clones retain storage, not snapshots.
/// Dropping a defining instance does not invalidate its exported bindings.
#[derive(Debug)]
pub struct SharedBindings {
    /// This instance's defining global allocation.
    globals: Arc<Mutex<Globals>>,
    /// Definer identity required to access, retire or reuse that allocation.
    lifetime: Arc<()>,
    /// Aligned binding-slot byte offsets mapped to flattened defining handles.
    imports: BTreeMap<u64, GlobalHandle>,
    /// Authoritative descriptors selected by instance table index.
    tables: Vec<TableHandle>,
    /// Growth leases held by this binding set, deliberately omitted when cloned.
    pub(super) growers: BTreeMap<usize, GrowthTicket>,
}

impl Clone for SharedBindings {
    /// Alias global/table storage without inheriting any active growth authority.
    fn clone(&self) -> Self {
        // An alias may compete for a lease, but never inherits its authority.
        Self {
            globals: self.globals.clone(),
            lifetime: self.lifetime.clone(),
            imports: self.imports.clone(),
            tables: self.tables.clone(),
            growers: BTreeMap::new(),
        }
    }
}

impl SharedBindings {
    /// Initialize defining storage and tables from an image, with no imported bindings.
    pub fn from_image(image: &Image) -> Result<Self, String> {
        let lifetime = Arc::new(());
        Ok(Self {
            globals: Arc::new(Mutex::new(Globals {
                lifetime: lifetime.clone(),
                live: true,
                words: image.globals.clone(),
            })),
            lifetime,
            imports: BTreeMap::new(),
            growers: BTreeMap::new(),
            tables: image
                .tables
                .iter()
                .map(TableHandle::new)
                .collect::<Result<_, _>>()?,
        })
    }

    /// Re-export the defining cell and its lifetime, not the value or a link through the
    /// intermediary.
    pub fn export_global(&self, offset: u64, indirect: bool) -> Result<GlobalHandle, String> {
        let handle = if indirect {
            if !offset.is_multiple_of(8) {
                return Err("unaligned global binding".into());
            }
            self.imports
                .get(&offset)
                .ok_or("missing global binding")?
                .clone()
        } else {
            GlobalHandle {
                storage: self.globals.clone(),
                lifetime: self.lifetime.clone(),
                offset,
            }
        };
        handle.access(false, None)?;
        Ok(handle)
    }

    /// Install a live defining handle at an eight-byte-aligned import binding offset.
    pub fn bind_global(&mut self, slot: u64, handle: GlobalHandle) -> Result<(), String> {
        if !slot.is_multiple_of(8) {
            return Err("unaligned global binding".into());
        }
        handle.access(false, None)?;
        self.imports.insert(slot, handle);
        Ok(())
    }

    /// Explicit trusted revocation, distinct from dropping the defining instance.
    pub fn retire_globals(&self) -> Result<(), String> {
        let mut state = self.globals.lock().map_err(|_| "poisoned globals")?;
        if !Arc::ptr_eq(&state.lifetime, &self.lifetime) {
            return Err("stale global lifetime".into());
        }
        state.live = false;
        state.words.fill(0);
        Ok(())
    }

    /// Reinitialize retired backing without reallocating it. Only the current
    /// retired definer can do this, and the new layout must have the same size.
    /// Imports are not inherited; tables are newly constructed from the image.
    /// Old bindings retain their private identity and can never access or retire
    /// the new lifetime, even while they keep this allocation alive.
    pub fn reuse_globals(&self, image: &Image) -> Result<Self, String> {
        let tables = image
            .tables
            .iter()
            .map(TableHandle::new)
            .collect::<Result<_, _>>()?;
        let mut state = self.globals.lock().map_err(|_| "poisoned globals")?;
        if state.live || !Arc::ptr_eq(&state.lifetime, &self.lifetime) {
            return Err("global reuse requires the current retired lifetime".into());
        }
        if state.words.len() != image.globals.len() {
            return Err("incompatible reused global layout".into());
        }
        // Arc identity has no wrapping counter. Stale aliases retain the old
        // token, preventing identity reuse for as long as they exist.
        let lifetime = Arc::new(());
        state.words.copy_from_slice(&image.globals);
        state.lifetime = lifetime.clone();
        state.live = true;
        Ok(Self {
            globals: self.globals.clone(),
            lifetime,
            imports: BTreeMap::new(),
            tables,
            growers: BTreeMap::new(),
        })
    }

    /// Read defining storage, useful for host inspection without a shadow copy.
    pub fn read_global(&self, offset: u64, wide: bool) -> Result<u64, String> {
        GlobalHandle {
            storage: self.globals.clone(),
            lifetime: self.lifetime.clone(),
            offset,
        }
        .access(wide, None)
    }

    /// Resolve a direct or imported cell and access it under its defining lifetime check.
    pub(super) fn global_access(
        &self,
        offset: u64,
        indirect: bool,
        wide: bool,
        value: Option<u64>,
    ) -> Result<u64, String> {
        self.export_global(offset, indirect)?.access(wide, value)
    }

    /// Export a live descriptor alias without copying entries or growth state.
    pub fn export_table(&self, index: usize) -> Result<TableHandle, String> {
        let handle = self.tables.get(index).ok_or("missing table binding")?;
        drop(handle.lock()?);
        Ok(handle.clone())
    }

    /// Replace an existing binding slot with a live shared descriptor.
    pub fn bind_table(&mut self, index: usize, handle: TableHandle) -> Result<(), String> {
        drop(handle.lock()?);
        *self.tables.get_mut(index).ok_or("missing table binding")? = handle;
        Ok(())
    }

    /// Read the published entry count rather than the allocated backing extent.
    pub fn table_size(&self, index: usize) -> Result<u64, String> {
        Ok(self.export_table(index)?.lock()?.size as u64)
    }

    /// Inspect a live published entry without exposing an uninitialized growth suffix.
    pub fn read_table(&self, index: usize, element: usize) -> Result<u64, String> {
        let handle = self.export_table(index)?;
        let state = handle.lock()?;
        if element >= state.size {
            return Err("table element out of bounds".into());
        }
        Ok(state.entries[element])
    }

    /// Invalidate the shared descriptor so every alias rejects subsequent access.
    pub fn retire_table(&self, index: usize) -> Result<(), String> {
        self.export_table(index)?.lock()?.live = false;
        Ok(())
    }

    /// Check live global layout and table import compatibility before CPU attachment.
    pub(super) fn validate(&self, image: &Image) -> Result<(), String> {
        if self.tables.len() != image.tables.len() {
            return Err("incompatible table count".into());
        }
        for (handle, layout) in self.tables.iter().zip(&image.tables) {
            handle.compatible(layout)?;
        }
        let globals = self.globals.lock().map_err(|_| "poisoned globals")?;
        if !globals.live
            || !Arc::ptr_eq(&globals.lifetime, &self.lifetime)
            || globals.words.len() != image.globals.len()
        {
            return Err("incompatible shared global layout".into());
        }
        Ok(())
    }
}

impl GlobalHandle {
    /// Check the lifetime under the same lock as the access so reuse cannot redirect an old
    /// handle.
    fn access(&self, wide: bool, value: Option<u64>) -> Result<u64, String> {
        let mut state = self.storage.lock().map_err(|_| "poisoned globals")?;
        if !state.live || !Arc::ptr_eq(&state.lifetime, &self.lifetime) {
            return Err("stale global handle".into());
        }
        if !self.offset.is_multiple_of(if wide { 8 } else { 4 }) {
            return Err("unaligned global cell".into());
        }
        let index = usize::try_from(self.offset / 8).map_err(|_| "global offset overflow")?;
        let cell = state
            .words
            .get_mut(index)
            .ok_or("global cell out of bounds")?;
        let shift = (self.offset % 8) * 8;
        let mask = if wide { u64::MAX } else { u32::MAX as u64 };
        let old = (*cell >> shift) & mask;
        if let Some(value) = value {
            *cell = (*cell & !(mask << shift)) | ((value & mask) << shift);
        }
        Ok(old)
    }
}

/// Lifetime reuse checks distinguish an allocation address from access authority.
#[cfg(test)]
mod tests {
    use super::*;

    /// Reused bytes stay inaccessible through stale aliases even at the same allocation address.
    #[test]
    fn retired_globals_reuse_the_same_cleared_allocation() {
        let image = Image {
            globals: vec![u64::MAX; 2],
            ..Default::default()
        };
        let owner = SharedBindings::from_image(&image).unwrap();
        let stale = owner.export_global(0, false).unwrap();
        let pointer = owner.globals.lock().unwrap().words.as_ptr();
        owner.retire_globals().unwrap();
        assert_eq!(owner.globals.lock().unwrap().words, [0, 0]);
        let replacement = owner
            .reuse_globals(&Image {
                globals: vec![7, 0],
                ..Default::default()
            })
            .unwrap();
        assert!(Arc::ptr_eq(&owner.globals, &replacement.globals));
        assert_eq!(replacement.globals.lock().unwrap().words.as_ptr(), pointer);
        assert_eq!(replacement.read_global(0, true).unwrap(), 7);
        assert_eq!(replacement.read_global(8, true).unwrap(), 0);
        assert!(stale.access(true, Some(99)).is_err());
        assert!(owner.retire_globals().is_err());
        assert!(owner.reuse_globals(&image).is_err());
        assert_eq!(replacement.read_global(0, true).unwrap(), 7);
    }
}
