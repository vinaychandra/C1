//! Interruptible copies with full source staging and page-contained commits.
//!
//! [`Ownership::begin_copy`] checks logical ranges and reserves scratch;
//! [`Ownership::step_copy`] rechecks mappings on each access. Staging the entire
//! source before writing preserves copy semantics even through hidden aliases.

use super::*;
use access::{BOUNDS, PROTECTION, fault};

/// Maximum bytes staged or written by one copy step or native bulk write.
const QUANTUM: usize = 256;
/// Architectural width encoding for variable-length memory operations.
const VARIABLE: u8 = 7;
/// Host scratch ceiling for all concurrent model copies (not a C1 ABI limit).
pub const MAX_COPY_SCRATCH: usize = 16 * 1024 * 1024;

/// Operand responsible for a bulk-copy access fault.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopySide {
    /// Read side, staged before any destination write.
    Source,
    /// Write side, committed in increasing logical-address order.
    Destination,
}

impl CopySide {
    /// Permission required by this operand, independent of its alias topology.
    fn rights(self) -> Rights {
        match self {
            Self::Source => Rights::READ,
            Self::Destination => Rights::WRITE,
        }
    }

    /// Attach operand identity and the exact written prefix to an access fault.
    fn fault(self, fault: AccessFault, committed: usize) -> CopyError {
        CopyError::Access {
            side: self,
            fault,
            committed: committed as u64,
        }
    }
}

/// Copy failure, separating architectural access faults from model refusal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyError {
    /// Fault at one operand; already committed destination bytes remain visible.
    Access {
        /// Operand whose access failed.
        side: CopySide,
        /// Binding-local address and architectural cause.
        fault: AccessFault,
        /// Number of destination bytes committed before failure.
        committed: u64,
    },
    /// Invalid continuation, inactive actor or exhausted model resources.
    Unavailable,
}

/// Result of range preflight and scratch reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyStart {
    /// Empty copy completed without accessing backing or checking page rights.
    Complete,
    /// Ticket for an operation that must be stepped or abandoned.
    Pending(CopyId),
}

/// Progress after one bounded copy quantum.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyStep {
    /// Source bytes were staged; no destination bytes have been written yet.
    Staging,
    /// A destination prefix was written and further steps remain.
    Writing {
        /// Total destination bytes committed so far.
        committed: u64,
    },
    /// All destination bytes were written and the ticket was consumed.
    Complete,
}

/// Preflighted logical operand, deliberately retaining no physical frame.
#[derive(Clone, Copy)]
struct Range {
    /// Holder-validated view captured at copy creation.
    binding: Binding,
    /// First byte address within that view.
    start: u64,
}

/// Protected continuation spanning source staging and destination publication.
pub(super) struct CopyState {
    /// Domain permitted to step or abandon this ticket.
    actor: DomainId,
    /// Logical source, resolved again for each staging step.
    src: Range,
    /// Logical destination, resolved again for each writing step.
    dst: Range,
    /// Total byte count and reserved scratch budget.
    len: usize,
    /// Source prefix captured so far; complete before writing starts.
    staged: Vec<u8>,
    /// Destination prefix already committed, in bytes.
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
    /// Nonempty input must fit both the current page and the 256-byte quantum.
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

    /// Validate holder and logical range without touching page backing or rights.
    /// Empty ranges may start exactly at the logical end.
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

    /// Detect retained source or destination references that prevent page reuse.
    pub(super) fn copy_uses_page(&self, target: Target, page: u64) -> bool {
        self.copies.values().any(|c| {
            [c.src, c.dst].into_iter().any(|r| {
                r.binding.target == target
                    && (r.start >> 16..=(r.start + (c.len - 1) as u64) >> 16).contains(&page)
            })
        })
    }

    /// Drop a terminated domain's continuations without undoing committed bytes.
    pub(super) fn discard_domain_copies(&mut self, actor: DomainId) {
        self.copies.retain(|_, c| c.actor != actor);
    }
}
