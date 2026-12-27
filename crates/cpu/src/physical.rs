//! Host-only deterministic backing failures. No guest opcode can arm a failure.
//! This models native simulator transfer boundaries, not an interconnect.
//! Metadata lives in Rust collections: the header and page-policy boundaries
//! represent 8-byte reads, not serialized MCP layouts or a multilevel radix
//! walker. External memory/device ports keep their own failure machinery.
use super::Cpu;
use c1_isa::Fault;

/// Simulator transfer boundaries at which a host can inject a one-shot failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PhysicalSource {
    /// Fetch through Cpu::step; already-fetched platform words bypass this.
    Fetch = 1,
    /// Operand slot read by LOCAL.GET / LOCAL.GET.X (not all stack traffic).
    OperandStack = 2,
    /// First eight-byte read of a nested return record.
    CallStack = 3,
    /// Instance memory metadata selection on a local scalar/atomic access.
    ModuleHeader = 4,
    /// Per-page policy entry read, only when a MemoryPolicy is installed.
    PageWalk = 14,
    /// Local scalar/atomic data transfer (not bulk or an external MemoryAccess).
    Ram = 15,
    /// PC-relative literal or other extended operand, after address checks.
    OperandRecord = 0x12,
}

/// A pending failure recipe, either pre-issue or an unconfirmed local RAM write.
#[derive(Clone, Copy, Debug)]
pub struct PhysicalFailure {
    /// Transfer class that consumes this recipe.
    source: PhysicalSource,
    /// Architectural physical-failure reason code, validated when armed.
    reason: u8,
    /// Report after RAM changes and permanently prevent replay.
    after_issue: bool,
}
impl PhysicalFailure {
    /// Reject the next matching transfer before issue. Earlier instructions
    /// remain retired; retry has no effects from this transfer to replay.
    pub fn before(source: PhysicalSource, reason: u8) -> Self {
        Self {
            source,
            reason,
            after_issue: false,
        }
    }
    /// Local RAM write reaches backing, but completion is unconfirmed.
    /// Deliberately unavailable for metadata, stack or external device ports.
    pub fn after_ram_write(reason: u8) -> Self {
        Self {
            source: PhysicalSource::Ram,
            reason,
            after_issue: true,
        }
    }
}

impl Cpu<'_> {
    /// Trusted development harness only. One pending failure; never overwrite it.
    /// Reserved architectural reason codes are rejected.
    pub fn inject_physical_failure(
        &mut self,
        failure: PhysicalFailure,
    ) -> Result<(), &'static str> {
        if self.physical_stop.is_some() {
            return Err("CPU stopped after unconfirmed physical write");
        }
        if (0x0b..0x80).contains(&failure.reason) {
            return Err("reserved physical failure reason");
        }
        if self.physical_failure.get().is_some() {
            return Err("physical failure already armed");
        }
        self.physical_failure.set(Some(failure));
        Ok(())
    }

    /// Consume a matching pre-issue failure and report suppressed-address diagnostics.
    /// Nonmatching transfers leave the armed failure available for a later boundary.
    pub(super) fn physical_before(
        &self,
        source: PhysicalSource,
        flags: u64,
        width: usize,
    ) -> Result<(), Fault> {
        if let Some(failure) = self
            .physical_failure
            .get()
            .filter(|f| f.source == source && !f.after_issue)
        {
            self.physical_failure.set(None);
            return Err(self.fault(
                0x60,
                0,
                flags
                    | (width.trailing_zeros() as u64) << 3
                    | 1 << 6
                    | (source as u64) << 8
                    | (failure.reason as u64) << 16,
            ));
        }
        Ok(())
    }

    /// Latch an unconfirmed-write fault after bytes change but before stack/PC commit.
    /// Every subsequent step returns that same fault rather than repeating the write.
    pub(super) fn physical_after_ram_write(
        &mut self,
        flags: u64,
        width: usize,
    ) -> Result<(), Fault> {
        if let Some(failure) = self.physical_failure.get().filter(|f| f.after_issue) {
            self.physical_failure.set(None);
            let fault = self.fault(
                0x60,
                0,
                flags
                    | (width.trailing_zeros() as u64) << 3
                    | (PhysicalSource::Ram as u64) << 8
                    | (failure.reason as u64) << 16,
            );
            // Neither ordinary stepping nor an already-fetched word may replay
            // the committed transfer. Only destruction releases this CPU.
            self.physical_stop = Some(fault.clone());
            return Err(fault);
        }
        Ok(())
    }
}
