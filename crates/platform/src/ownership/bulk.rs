use super::*;
use access::{BOUNDS, PROTECTION, fault};

const QUANTUM: usize = 256;
const VARIABLE: u8 = 7;
/// Host scratch ceiling for all concurrent model copies (not a C1 ABI limit).
pub const MAX_COPY_SCRATCH: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopySide {
    Source,
    Destination,
}

impl CopySide {
    fn rights(self) -> Rights {
        match self {
            Self::Source => Rights::READ,
            Self::Destination => Rights::WRITE,
        }
    }

    fn fault(self, fault: AccessFault, committed: usize) -> CopyError {
        CopyError::Access {
            side: self,
            fault,
            committed: committed as u64,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyError {
    Access {
        side: CopySide,
        fault: AccessFault,
        committed: u64,
    },
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyStart {
    Complete,
    Pending(CopyId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyStep {
    Staging,
    Writing { committed: u64 },
    Complete,
}

#[derive(Clone, Copy)]
struct Range {
    binding: Binding,
    start: u64,
}

pub(super) struct CopyState {
    actor: DomainId,
    src: Range,
    dst: Range,
    len: usize,
    staged: Vec<u8>,
    written: usize,
}

impl CopyState {
    /// Stop at either page boundary so a chunk never crosses into a different mapping or grant.
    fn quantum(&self, progress: usize) -> usize {
        let src = self.src.start + progress as u64;
        let dst = self.dst.start + progress as u64;
        let page_remaining = |at: u64| PAGE_BYTES - (at as usize & (PAGE_BYTES - 1));
        (self.len - progress)
            .min(QUANTUM)
            .min(page_remaining(src))
            .min(page_remaining(dst))
    }
}

impl Ownership {
    /// Commit a single page-contained native fill/init quantum.
    pub fn write_bulk(
        &mut self,
        actor: DomainId,
        binding: BindingId,
        address: u64,
        bytes: &[u8],
    ) -> Result<(), AccessFault> {
        let range = self
            .copy_range(
                actor,
                binding,
                address,
                bytes.len() as u64,
                CopySide::Destination,
            )
            .map_err(|e| match e {
                CopyError::Access { fault, .. } => fault,
                _ => unreachable!(),
            })?;
        if bytes.is_empty() {
            return Ok(());
        }
        assert!(
            bytes.len() <= QUANTUM && bytes.len() <= PAGE_BYTES - address as usize % PAGE_BYTES
        );
        Self::require(range.binding, address, Rights::WRITE, VARIABLE)?;
        let r = self.resolve(range.binding, address, Rights::WRITE, VARIABLE)?;
        self.frames[r.frame][r.offset..r.offset + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    fn copy_range(
        &self,
        actor: DomainId,
        id: BindingId,
        start: u64,
        len: u64,
        side: CopySide,
    ) -> Result<Range, CopyError> {
        let rights = side.rights();
        let binding = self
            .binding(actor, id)
            .map_err(|_| side.fault(fault(PROTECTION, start, rights, VARIABLE, 0), 0))?;
        let (width, pages) = self.extent(binding);
        let reason = if len > 0 && start.checked_add(len - 1).is_none() {
            2
        } else {
            0
        };
        if reason != 0
            || !width.accepts(start)
            || u128::from(start) + u128::from(len) > u128::from(pages) << 16
        {
            return Err(side.fault(fault(BOUNDS, start, rights, VARIABLE, reason), 0));
        }
        Ok(Range { binding, start })
    }

    /// Preflight logical ranges before any data access. Model COPY stages
    /// the source in protected scratch before the first destination write.
    /// Over-budget copies are unsupported by this model, not silently truncated.
    pub fn begin_copy(
        &mut self,
        actor: DomainId,
        dst: BindingId,
        dst_address: u64,
        src: BindingId,
        src_address: u64,
        len: u64,
    ) -> Result<CopyStart, CopyError> {
        let source = CopySide::Source;
        let destination = CopySide::Destination;
        let src = self.copy_range(actor, src, src_address, len, source)?;
        let dst = self.copy_range(actor, dst, dst_address, len, destination)?;
        if len == 0 {
            return Ok(CopyStart::Complete);
        }
        Self::require(src.binding, src.start, Rights::READ, VARIABLE)
            .map_err(|e| source.fault(e, 0))?;
        Self::require(dst.binding, dst.start, Rights::WRITE, VARIABLE)
            .map_err(|e| destination.fault(e, 0))?;
        let len = usize::try_from(len).map_err(|_| CopyError::Unavailable)?;
        let reserved: usize = self.copies.values().map(|copy| copy.len).sum();
        if len > MAX_COPY_SCRATCH - reserved {
            return Err(CopyError::Unavailable);
        }
        let mut staged = Vec::new();
        staged
            .try_reserve_exact(len)
            .map_err(|_| CopyError::Unavailable)?;
        let id = CopyId(self.fresh().map_err(|_| CopyError::Unavailable)?);
        self.copies.insert(
            id,
            CopyState {
                actor,
                src,
                dst,
                len,
                staged,
                written: 0,
            },
        );
        Ok(CopyStart::Pending(id))
    }

    /// One interruptible staging or writing quantum. Re-resolve every actual
    /// page access; no frame reference spans calls, revocation, or reuse.
    /// A fault consumes the continuation and reports exactly the written prefix.
    pub fn step_copy(&mut self, actor: DomainId, copy: CopyId) -> Result<CopyStep, CopyError> {
        self.live(actor).map_err(|_| CopyError::Unavailable)?;
        if self.copies.get(&copy).is_none_or(|c| c.actor != actor) {
            return Err(CopyError::Unavailable);
        }
        let mut c = self.copies.remove(&copy).unwrap();
        let progress = if c.staged.len() != c.len {
            let start = c.staged.len();
            let n = c.quantum(start);
            let at = c.src.start + start as u64;
            let r = self
                .resolve(c.src.binding, at, Rights::READ, VARIABLE)
                .map_err(|e| CopySide::Source.fault(e, 0))?;
            c.staged
                .extend_from_slice(&self.frames[r.frame][r.offset..r.offset + n]);
            CopyStep::Staging
        } else {
            let start = c.written;
            let n = c.quantum(start);
            let at = c.dst.start + start as u64;
            let r = self
                .resolve(c.dst.binding, at, Rights::WRITE, VARIABLE)
                .map_err(|e| CopySide::Destination.fault(e, start))?;
            self.frames[r.frame][r.offset..r.offset + n]
                .copy_from_slice(&c.staged[start..start + n]);
            c.written += n;
            if c.written == c.len {
                return Ok(CopyStep::Complete);
            }
            CopyStep::Writing {
                committed: c.written as u64,
            }
        };
        self.copies.insert(copy, c);
        Ok(progress)
    }

    /// Retire this operation's references without undoing committed writes.
    pub fn abandon_copy(&mut self, actor: DomainId, copy: CopyId) -> Result<u64, Unavailable> {
        self.live(actor)?;
        if self.copies.get(&copy).is_none_or(|c| c.actor != actor) {
            return Err(Unavailable);
        }
        Ok(self.copies.remove(&copy).unwrap().written as u64)
    }

    pub(super) fn copy_uses_page(&self, target: Target, page: u64) -> bool {
        self.copies.values().any(|c| {
            [c.src, c.dst].into_iter().any(|r| {
                r.binding.target == target
                    && (r.start >> 16..=(r.start + (c.len - 1) as u64) >> 16).contains(&page)
            })
        })
    }

    pub(super) fn discard_domain_copies(&mut self, actor: DomainId) {
        self.copies.retain(|_, c| c.actor != actor);
    }
}
