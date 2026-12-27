//! Scalar and atomic accesses validate before consuming operands or touching RAM.
//!
//! The owned path decodes a binding/offset, checks the logical extent and atomic
//! alignment, then checks binding rights and pages in ascending order. Thus a
//! four-byte store at byte 65534 in a two-page memory with page one unmapped
//! faults at byte 65536 and leaves both pages unchanged. External accesses delegate to
//! [`super::MemoryAccess`], retaining the same stack commit boundary.
use super::{Cpu, PhysicalSource};
use c1_isa::Fault;
impl Cpu<'_> {
    /// Decode memory index, byte offset and extended variant/reserved bits.
    pub(super) fn memory_operand(
        &self,
        w: u32,
        extended: bool,
    ) -> Result<(usize, u64, u64), Fault> {
        if extended {
            let offset = self.record(w, 0)?;
            let second = self.record(w, 8)?;
            Ok(((second & 0xffff_ffff) as usize, offset, second >> 32))
        } else {
            Ok((((w >> 16) & 255) as usize, (w & 65535) as u64, 0))
        }
    }
    /// Check address arithmetic, bounds, atomic alignment and permissions in that order.
    /// Returns an owned-RAM byte index only after the full transfer range is accessible.
    pub(super) fn memory_range(
        &self,
        m: usize,
        address: u64,
        offset: u64,
        width: usize,
        rights: u64,
        atomic: bool,
    ) -> Result<usize, Fault> {
        self.physical_before(PhysicalSource::ModuleHeader, 1, 8)?;
        let desc = self
            .image
            .memories
            .get(m)
            .ok_or_else(|| self.fault(0x60, 0, 0x10c59))?;
        let address = if desc.wide {
            address
        } else {
            address as u32 as u64
        };
        let info = m as u64 | (rights << 32) | ((width.trailing_zeros() as u64) << 41);
        let (start, overflow) = address.overflowing_add(offset);
        if overflow {
            return Err(self.fault(0x20, start, info | 1 << 39));
        }
        let last = start
            .checked_add(width as u64 - 1)
            .ok_or_else(|| self.fault(0x20, start, info | 2 << 39))?;
        if last >= self.memories[m].len() as u64 {
            return Err(self.fault(0x20, start, info));
        }
        if atomic && start % width as u64 != 0 {
            return Err(self.fault(0x23, start, info));
        }
        self.memory_permissions(m, start, last, rights, info)?;
        Ok(start as usize)
    }
    /// Reject insufficient binding-wide rights before consulting individual pages.
    pub(super) fn binding_permissions(
        &self,
        m: usize,
        start: u64,
        rights: u64,
        info: u64,
    ) -> Result<(), Fault> {
        if self
            .config
            .memory_policy
            .get(m)
            .is_some_and(|policy| policy.rights as u64 & rights != rights)
        {
            return Err(self.fault(0x21, start, info));
        }
        Ok(())
    }
    /// Walk touched 64 KiB pages in ascending order, reporting the first denied byte.
    /// Revocation, missing mapping and insufficient page rights remain distinct diagnostics.
    pub(super) fn memory_permissions(
        &self,
        m: usize,
        start: u64,
        last: u64,
        rights: u64,
        info: u64,
    ) -> Result<(), Fault> {
        self.binding_permissions(m, start, rights, info)?;
        if let Some(policy) = self.config.memory_policy.get(m) {
            for page in start / 65536..=last / 65536 {
                let byte = start.max(page * 65536);
                self.physical_before(PhysicalSource::PageWalk, 1, 8)?;
                match policy.pages.get(&page) {
                    Some(super::PageState::Revoked) => return Err(self.fault(0x24, byte, info)),
                    Some(super::PageState::Unmapped) => return Err(self.fault(0x22, byte, info)),
                    Some(super::PageState::Accessible {
                        rights: page_rights,
                    }) if *page_rights as u64 & rights != rights => {
                        return Err(self.fault(0x22, byte, info | 1 << 34));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
    /// Execute one naturally aligned load, store or width-masked read-modify-write.
    /// A successful transfer consumes operands; an unconfirmed local write stops before that.
    pub(super) fn atomic(
        &mut self,
        w: u32,
        memory: Option<&mut dyn super::MemoryAccess>,
    ) -> Result<(), Fault> {
        let ext = w >> 24 == 0xbf;
        let (m, offset, record_variant) = self.memory_operand(w, ext)?;
        let variant = if ext {
            record_variant
        } else {
            (w >> 24) as u64 - 0x80
        };
        if variant > 62 {
            return Err(self.fault(0, w as u64, 0));
        }
        let operation = variant / 7;
        let width = [1, 2, 4, 1, 2, 4, 8][(variant % 7) as usize];
        let count = if operation == 0 {
            1
        } else if operation == 8 {
            3
        } else {
            2
        };
        self.need(count)?;
        let len = self.stack.len();
        if self.external_memory {
            use super::MemoryRmw::*;
            let desc = self
                .image
                .memories
                .get(m)
                .ok_or_else(|| self.fault(0x60, 0, 0x10c59))?;
            let address = self.stack[len - count];
            let value = if count > 1 {
                self.stack[len - count + 1]
            } else {
                0
            };
            let rmw = match operation {
                0 | 1 => None,
                2 => Some(Add(value)),
                3 => Some(Sub(value)),
                4 => Some(And(value)),
                5 => Some(Or(value)),
                6 => Some(Xor(value)),
                7 => Some(Exchange(value)),
                8 => Some(CompareExchange {
                    expected: value,
                    replacement: self.stack[len - 1],
                }),
                _ => unreachable!(),
            };
            let old =
                memory
                    .ok_or_else(|| self.fault(0, w.into(), 0))?
                    .access(super::MemoryRequest {
                        pc: self.pc,
                        index: m,
                        address: if desc.wide {
                            address
                        } else {
                            address as u32 as u64
                        },
                        offset,
                        width,
                        store: (operation == 1).then_some(value),
                        atomic: true,
                        rmw,
                    })?;
            self.stack.truncate(len - count);
            if operation != 1 {
                self.stack.push(old);
            }
            return Ok(());
        }
        let start = self.memory_range(
            m,
            self.stack[len - count],
            offset,
            width,
            if operation == 0 {
                1
            } else if operation == 1 {
                2
            } else {
                3
            },
            true,
        )?;
        let flags = (if operation == 0 {
            1
        } else if operation == 1 {
            2
        } else {
            3
        }) | 1 << 7;
        self.physical_before(PhysicalSource::Ram, flags, width)?;
        let mut bytes = [0u8; 8];
        bytes[..width].copy_from_slice(&self.memories[m][start..start + width]);
        let old = u64::from_le_bytes(bytes);
        let value = if count > 1 {
            self.stack[len - count + 1]
        } else {
            0
        };
        let mask = u64::MAX >> (64 - width * 8);
        let new = match operation {
            0 => old,
            1 | 7 => value,
            2 => old.wrapping_add(value),
            3 => old.wrapping_sub(value),
            4 => old & value,
            5 => old | value,
            6 => old ^ value,
            8 => {
                if old == value & mask {
                    self.stack[len - 1]
                } else {
                    old
                }
            }
            _ => unreachable!(),
        };
        if operation != 0 {
            self.memories[m][start..start + width].copy_from_slice(&new.to_le_bytes()[..width]);
            self.physical_after_ram_write(flags, width)?;
        }
        self.stack.truncate(len - count);
        if operation != 1 {
            self.stack.push(old)
        }
        Ok(())
    }
    /// Execute a scalar transfer with the instruction's width and load extension rules.
    /// Range and permission failures preserve operands and leave local bytes untouched.
    pub(super) fn scalar(
        &mut self,
        w: u32,
        memory: Option<&mut dyn super::MemoryAccess>,
    ) -> Result<(), Fault> {
        let op = w >> 24;
        let ext = op >= 0x60;
        let variant = op - if ext { 0x60 } else { 0x40 };
        let (m, offset, reserved) = self.memory_operand(w, ext)?;
        if reserved != 0 {
            return Err(self.fault(0, w as u64, 0));
        }
        let widths = [
            4, 8, 4, 8, 1, 1, 2, 2, 1, 1, 2, 2, 4, 4, 4, 8, 4, 8, 1, 2, 1, 2, 4,
        ];
        let width = widths[variant as usize];
        let store = variant >= 14;
        self.need(if store { 2 } else { 1 })?;
        let len = self.stack.len();
        let address = self.stack[len - if store { 2 } else { 1 }];
        let external = if self.external_memory {
            let desc = self
                .image
                .memories
                .get(m)
                .ok_or_else(|| self.fault(0x60, 0, 0x10c59))?;
            let request = super::MemoryRequest {
                pc: self.pc,
                index: m,
                address: if desc.wide {
                    address
                } else {
                    address as u32 as u64
                },
                offset,
                width,
                store: store.then(|| self.stack[len - 1]),
                atomic: false,
                rmw: None,
            };
            Some(
                memory
                    .ok_or_else(|| self.fault(0, w.into(), 0))?
                    .access(request)?,
            )
        } else {
            None
        };
        let start = if external.is_some() {
            0
        } else {
            self.memory_range(m, address, offset, width, if store { 2 } else { 1 }, false)?
        };
        if external.is_none() {
            self.physical_before(PhysicalSource::Ram, if store { 2 } else { 1 }, width)?;
        }
        if store {
            let value = self.stack[len - 1].to_le_bytes();
            if external.is_none() {
                self.memories[m][start..start + width].copy_from_slice(&value[..width]);
                self.physical_after_ram_write(2, width)?;
            }
            self.stack.truncate(len - 2);
        } else {
            let mut bytes = [0u8; 8];
            if external.is_none() {
                bytes[..width].copy_from_slice(&self.memories[m][start..start + width]);
            }
            let mut value = external.unwrap_or_else(|| u64::from_le_bytes(bytes));
            if matches!(variant, 4 | 6 | 8 | 10 | 12) {
                let shift = 64 - width * 8;
                value = ((value << shift) as i64 >> shift) as u64;
            }
            if matches!(variant, 0 | 2 | 4..=7) {
                value = value as u32 as u64;
            }
            self.stack[len - 1] = value;
        }
        Ok(())
    }
}
