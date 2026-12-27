//! Global/table execution and trusted resource lifecycle adapters.
//!
//! Native accesses select either owned storage or attached [`SharedBindings`].
//! Shared table growth first acquires an exclusive lease, installs backing, then
//! initializes the unpublished suffix before publishing SIZE. Backing capacity
//! alone never makes an entry visible to an ordinary table access.
use super::Cpu;
use c1_isa::Fault;
mod shared;
mod tables;
pub use shared::SharedBindings;
pub use tables::TableBackingPlan;
impl Cpu<'_> {
    /// Trusted instantiation: native global/table operations use these objects.
    pub fn attach_shared_resources(&mut self, bindings: SharedBindings) -> Result<(), String> {
        if self.image.requires_owned_table {
            return Err("software table operations require private tables".into());
        }
        bindings.validate(self.image)?;
        self.shared = Some(bindings);
        Ok(())
    }
    /// Acquire exclusion across every alias. Suspension never releases it.
    pub fn begin_table_growth(
        &mut self,
        index: usize,
        delta: u64,
    ) -> Result<tables::GrowthTicket, String> {
        if !self.config.trusted_table_growth {
            return Err("untrusted table grower".into());
        }
        let shared = self
            .shared
            .as_mut()
            .ok_or("shared resources not attached")?;
        let ticket = shared.export_table(index)?.begin_growth(delta)?;
        shared.growers.insert(index, ticket.clone());
        Ok(ticket)
    }

    /// Allocate owned, continuous backing under the current grower's authority.
    /// No independently writable capacity field or caller-supplied raw extent.
    pub fn install_table_backing(&mut self, index: usize, capacity: usize) -> Result<(), String> {
        self.shared
            .as_ref()
            .and_then(|s| s.growers.get(&index))
            .ok_or("no grower authority")?
            .install_backing(capacity)
    }

    /// Reserve an exact owned extent without changing capacity or visible SIZE.
    pub fn reserve_table_backing(
        &self,
        index: usize,
        expected: u64,
        capacity: usize,
    ) -> Result<TableBackingPlan, String> {
        self.shared
            .as_ref()
            .and_then(|s| s.growers.get(&index))
            .ok_or("no grower authority")?
            .reserve_backing(expected, capacity)
    }

    /// Compare and install under the authoritative descriptor lock.
    pub fn commit_table_backing(
        &self,
        index: usize,
        plan: &mut TableBackingPlan,
    ) -> Result<(), String> {
        self.shared
            .as_ref()
            .and_then(|s| s.growers.get(&index))
            .ok_or("no grower authority")?
            .commit_backing(plan)
    }

    /// Trusted teardown after irreversible termination. Never cancel a suspended grower.
    pub fn abandon_table_growth(&mut self) {
        if let Some(shared) = &mut self.shared {
            for ticket in std::mem::take(&mut shared.growers).into_values() {
                // A stale ticket cannot affect a replacement or a retired table.
                let _ = ticket.confirm_terminated();
            }
        }
    }

    /// Release this CPU's growth lease only after the target SIZE was published.
    pub fn finish_table_growth(&mut self, index: usize) -> Result<(), String> {
        let shared = self
            .shared
            .as_mut()
            .ok_or("shared resources not attached")?;
        shared
            .growers
            .get(&index)
            .ok_or("no grower authority")?
            .finish()?;
        shared.growers.remove(&index);
        Ok(())
    }

    /// Resolve direct or protected indirect byte offsets and transfer a global value.
    /// Narrow writes preserve the other half of the defining eight-byte word.
    pub(super) fn global(&mut self, w: u32) -> Result<(), Fault> {
        let op = w >> 24;
        let ext = op >= 0x30;
        let raw = if ext {
            self.record(w, 0)?
        } else {
            (w & 0xffffff) as u64
        };
        let bit = if ext { 63 } else { 23 };
        let wide = raw >> bit != 0;
        let mut offset = raw & ((1u64 << bit) - 1);
        if let Some(shared) = &self.shared {
            let store = op & 1 != 0;
            if store {
                self.need(1)?;
            }
            let value = shared
                .global_access(
                    offset,
                    op & 2 != 0,
                    wide,
                    if store {
                        self.stack.last().copied()
                    } else {
                        None
                    },
                )
                .map_err(|_| self.fault(0x60, 0, 0x10659))?;
            if store {
                self.stack.pop();
            } else {
                self.stack.push(value);
            }
            return Ok(());
        }
        if op & 2 != 0 {
            if !offset.is_multiple_of(8) {
                return Err(self.fault(0x60, 0, 0x60659));
            }
            offset = *self
                .config
                .global_bindings
                .get(&offset)
                .ok_or_else(|| self.fault(0x60, 0, 0x10659))?;
        }
        let width = if wide { 8 } else { 4 };
        let transfer =
            (if op & 1 == 0 { 1 } else { 2 }) | ((if wide { 3 } else { 2 }) << 3) | 1 << 6 | 6 << 8;
        if !offset.is_multiple_of(width) {
            return Err(self.fault(0x60, 0, transfer | 6 << 16));
        }
        let index =
            usize::try_from(offset / 8).map_err(|_| self.fault(0x60, 0, transfer | 1 << 16))?;
        let old = *self
            .globals
            .get(index)
            .ok_or_else(|| self.fault(0x60, 0, transfer | 1 << 16))?;
        let shift = (offset % 8) * 8;
        let mask = if wide { u64::MAX } else { u32::MAX as u64 };
        if op & 1 == 0 {
            self.stack.push((old >> shift) & mask);
        } else {
            self.need(1)?;
            let value = *self.stack.last().unwrap();
            self.globals[index] = (old & !(mask << shift)) | ((value & mask) << shift);
            self.stack.pop();
        }
        Ok(())
    }
    /// Execute trusted suffix initialization or monotonic SIZE publication.
    /// Shared storage additionally requires the exact current grower's lease.
    pub(super) fn table_publish(&mut self, w: u32) -> Result<(), Fault> {
        if !self.config.trusted_table_growth {
            return Err(self.fault(0, w as u64, 0));
        }
        let op = w >> 24;
        let index = if op >= 0x5d {
            self.record(w, 0)?
        } else {
            (w & 0xffffff) as u64
        };
        if let Some(shared) = &self.shared {
            let publish = op == 0x3f || op == 0x5e;
            self.need(if publish { 1 } else { 2 })?;
            let n = self.stack.len();
            let raw = self.stack[n - if publish { 1 } else { 2 }];
            let index_usize = usize::try_from(index).map_err(|_| self.fault(0x60, 0, 0x10959))?;
            let ticket = shared
                .growers
                .get(&index_usize)
                .ok_or_else(|| self.fault(0x60, 0, 0x10959))?;
            if publish {
                ticket.publish(raw)
            } else {
                ticket.initialize(raw, self.stack[n - 1])
            }
            .map_err(|_| self.fault(0x40, raw, index))?;
            self.stack.truncate(n - if publish { 1 } else { 2 });
            return Ok(());
        }
        let table = self
            .tables
            .get(index as usize)
            .ok_or_else(|| self.fault(0x60, 0, 0x10959))?;
        let publish = op == 0x3f || op == 0x5e;
        self.need(if publish { 1 } else { 2 })?;
        let n = self.stack.len();
        let raw = self.stack[n - if publish { 1 } else { 2 }];
        let value = if self.image.tables[index as usize].wide {
            raw
        } else {
            raw as u32 as u64
        };
        if publish {
            if value < self.table_sizes[index as usize] as u64 || value > table.len() as u64 {
                return Err(self.fault(0x40, value, index));
            }
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            self.table_sizes[index as usize] = value as usize;
            self.stack.pop();
        } else {
            if value >= table.len() as u64 {
                return Err(self.fault(0x40, value, index));
            }
            self.tables[index as usize][value as usize] = self.stack[n - 1];
            self.stack.truncate(n - 2);
        }
        Ok(())
    }
    /// Access only published table entries, or read a table/memory's visible extent.
    /// Memory size is measured in 64 KiB pages; table size counts entries.
    pub(super) fn table_or_size(
        &mut self,
        w: u32,
        memory: Option<&mut dyn super::MemoryAccess>,
    ) -> Result<(), Fault> {
        let op = w >> 24;
        let ext = op >= 0x30;
        let index = if ext {
            self.record(w, 0)?
        } else {
            (w & 0xffffff) as u64
        };
        let op = if ext { op - 0x10 } else { op };
        if op == 0x2b {
            if index > u32::MAX as u64 {
                return Err(self.fault(0, w as u64, 0));
            }
            let pages = if self.external_memory {
                memory.and_then(|port| port.size_pages(index as usize))
            } else {
                self.memories
                    .get(index as usize)
                    .map(|m| (m.len() / 65536) as u64)
            };
            self.stack
                .push(pages.ok_or_else(|| self.fault(0x60, 0, 0x10c59))?);
            return Ok(());
        }
        if let Some(shared) = &self.shared {
            let index_usize = usize::try_from(index).map_err(|_| self.fault(0x60, 0, 0x10959))?;
            let handle = shared
                .export_table(index_usize)
                .map_err(|_| self.fault(0x60, 0, 0x10959))?;
            let mut table = handle.lock().map_err(|_| self.fault(0x60, 0, 0x10959))?;
            if op == 0x2a {
                self.stack.push(table.size as u64);
                return Ok(());
            }
            let set = op == 0x29;
            self.need(if set { 2 } else { 1 })?;
            let n = self.stack.len();
            let raw = self.stack[n - if set { 2 } else { 1 }];
            let element = if table.wide { raw } else { raw as u32 as u64 };
            if element >= table.size as u64 {
                return Err(self.fault(0x40, element, index));
            }
            if set {
                table.entries[element as usize] = self.stack[n - 1];
                self.stack.truncate(n - 2);
            } else {
                self.stack[n - 1] = table.entries[element as usize];
            }
            return Ok(());
        }
        let t = self
            .tables
            .get(index as usize)
            .ok_or_else(|| self.fault(0x60, 0, 0x10959))?;
        if op == 0x2a {
            self.stack.push(self.table_sizes[index as usize] as u64);
            return Ok(());
        }
        let set = op == 0x29;
        self.need(if set { 2 } else { 1 })?;
        let n = self.stack.len();
        let raw = self.stack[n - if set { 2 } else { 1 }];
        let element = if self.image.tables[index as usize].wide {
            raw
        } else {
            raw as u32 as u64
        };
        if element >= self.table_sizes[index as usize] as u64 {
            return Err(self.fault(0x40, element, index));
        }
        if set {
            self.tables[index as usize][element as usize] = self.stack[n - 1];
            self.stack.truncate(n - 2);
        } else {
            self.stack[n - 1] = t[element as usize];
        }
        Ok(())
    }
}
