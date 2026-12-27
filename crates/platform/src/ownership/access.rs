use super::*;

#[derive(Clone, Copy)]
pub(super) struct Resolved {
    pub(super) frame: usize,
    pub(super) offset: usize,
    pub(super) location: (MemoryId, u64),
    pub(super) borrowed: Option<(GrantId, WindowId, u64)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rmw {
    Add(u64),
    Sub(u64),
    And(u64),
    Or(u64),
    Xor(u64),
    Exchange(u64),
    CompareExchange { expected: u64, replacement: u64 },
}

pub(super) const BOUNDS: u16 = 0x20;
pub(super) const PROTECTION: u16 = 0x21;
pub(super) const PAGE: u16 = 0x22;
pub(super) const MISALIGNED: u16 = 0x23;
pub(super) const REVOKED: u16 = 0x24;

pub(super) fn fault(
    cause: u16,
    address: u64,
    rights: Rights,
    width: u8,
    reason: u64,
) -> AccessFault {
    let reason = reason << if cause == BOUNDS { 39 } else { 34 };
    AccessFault {
        cause,
        address,
        retryable: false,
        flags: (u64::from(rights.0) << 32) | (u64::from(width) << 41) | reason,
    }
}

impl Ownership {
    pub(super) fn extent(&self, b: Binding) -> (AddressWidth, u64) {
        match b.target {
            Target::Memory(id) => {
                let m = &self.memories[&id];
                (m.width, m.frames.len() as u64)
            }
            Target::Window(id) => {
                let w = &self.windows[&id];
                (w.width, w.pages)
            }
        }
    }

    pub(super) fn resolve(
        &self,
        b: Binding,
        address: u64,
        rights: Rights,
        width: u8,
    ) -> Result<Resolved, AccessFault> {
        let offset = address as usize & (PAGE_BYTES - 1);
        let local_page = address >> 16;
        let (memory, page, borrowed) = match b.target {
            Target::Memory(id) => (id, local_page, None),
            Target::Window(id) => {
                let slot = self.windows[&id]
                    .slots
                    .get(&local_page)
                    .ok_or_else(|| fault(PAGE, address, rights, width, 0))?;
                if !self.grants.contains_key(&slot.original) {
                    return Err(fault(REVOKED, address, rights, width, 0));
                }
                if !slot.rights.contains(rights) {
                    return Err(fault(PAGE, address, rights, width, 1));
                }
                (
                    slot.memory,
                    slot.page,
                    Some((slot.original, id, local_page)),
                )
            }
        };
        let frame = self.memories[&memory].frames[page as usize]
            .ok_or_else(|| fault(PAGE, address, rights, width, 0))?;
        Ok(Resolved {
            frame,
            offset,
            location: (memory, (page << 16) | offset as u64),
            borrowed,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "keep access intent separate from the binding's granted rights"
    )]
    pub(super) fn scalar(
        &self,
        actor: DomainId,
        binding: BindingId,
        address: u64,
        static_offset: u64,
        width: Width,
        atomic: bool,
        rights: Rights,
    ) -> Result<(Resolved, Option<Resolved>), AccessFault> {
        let w = width as u8;
        let n = width.bytes() as u64;
        let truncated = address.wrapping_add(static_offset);
        let b = self
            .binding(actor, binding)
            .map_err(|_| fault(PROTECTION, truncated, rights, w, 0))?;
        let (address_width, pages) = self.extent(b);
        let start = address
            .checked_add(static_offset)
            .ok_or_else(|| fault(BOUNDS, truncated, rights, w, 1))?;
        let last = start
            .checked_add(n - 1)
            .ok_or_else(|| fault(BOUNDS, start, rights, w, 2))?;
        if !address_width.accepts(address) || last >> 16 >= pages {
            return Err(fault(BOUNDS, start, rights, w, 0));
        }
        if atomic && !start.is_multiple_of(n) {
            return Err(fault(MISALIGNED, start, rights, w, 0));
        }
        Self::require(b, start, rights, w)?;
        let lower = self.resolve(b, start, rights, w)?;
        let upper = if start >> 16 != last >> 16 {
            Some(self.resolve(b, last & !0xffff, rights, w)?)
        } else {
            None
        };
        Ok((lower, upper))
    }

    pub(super) fn require(
        b: Binding,
        address: u64,
        rights: Rights,
        width: u8,
    ) -> Result<(), AccessFault> {
        b.rights
            .contains(rights)
            .then_some(())
            .ok_or_else(|| fault(PROTECTION, address, rights, width, 0))
    }

    pub fn load(
        &self,
        actor: DomainId,
        binding: BindingId,
        address: u64,
        offset: u64,
        width: Width,
        atomic: bool,
    ) -> Result<u64, AccessFault> {
        let (lo, hi) = self.scalar(actor, binding, address, offset, width, atomic, Rights::READ)?;
        Ok(self.read_parts(lo, hi, width))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "same address operands as load plus the stored value"
    )]
    pub fn store(
        &mut self,
        actor: DomainId,
        binding: BindingId,
        address: u64,
        offset: u64,
        width: Width,
        atomic: bool,
        value: u64,
    ) -> Result<(), AccessFault> {
        let (lo, hi) = self.scalar(
            actor,
            binding,
            address,
            offset,
            width,
            atomic,
            Rights::WRITE,
        )?;
        self.write_parts(lo, hi, width, value);
        Ok(())
    }

    pub(super) fn read_parts(&self, lo: Resolved, hi: Option<Resolved>, width: Width) -> u64 {
        let mut bytes = [0; 8];
        let n = width.bytes();
        let split = n.min(PAGE_BYTES - lo.offset);
        bytes[..split].copy_from_slice(&self.frames[lo.frame][lo.offset..lo.offset + split]);
        if let Some(hi) = hi {
            bytes[split..n].copy_from_slice(&self.frames[hi.frame][..n - split]);
        }
        u64::from_le_bytes(bytes)
    }

    fn write_parts(&mut self, lo: Resolved, hi: Option<Resolved>, width: Width, value: u64) {
        let bytes = value.to_le_bytes();
        let n = width.bytes();
        let split = n.min(PAGE_BYTES - lo.offset);
        self.frames[lo.frame][lo.offset..lo.offset + split].copy_from_slice(&bytes[..split]);
        if let Some(hi) = hi {
            self.frames[hi.frame][..n - split].copy_from_slice(&bytes[split..n]);
        }
    }

    pub fn atomic_rmw(
        &mut self,
        actor: DomainId,
        binding: BindingId,
        address: u64,
        offset: u64,
        width: Width,
        operation: Rmw,
    ) -> Result<u64, AccessFault> {
        let (lo, hi) = self.scalar(actor, binding, address, offset, width, true, Rights::RW)?;
        let old = self.read_parts(lo, hi, width);
        let mask = u64::MAX >> (64 - width.bytes() * 8);
        let value = match operation {
            Rmw::Add(value) => old.wrapping_add(value),
            Rmw::Sub(value) => old.wrapping_sub(value),
            Rmw::And(value) => old & value,
            Rmw::Or(value) => old | value,
            Rmw::Xor(value) => old ^ value,
            Rmw::Exchange(value) => value,
            Rmw::CompareExchange {
                expected,
                replacement,
            } => {
                if old != expected & mask {
                    return Ok(old);
                }
                replacement
            }
        };
        self.write_parts(lo, hi, width, value);
        Ok(old)
    }

    /// RAM calls already execute in one serialized order, including this one.
    pub fn atomic_fence(&self, actor: DomainId) -> Result<(), Unavailable> {
        self.live(actor)
    }
}
