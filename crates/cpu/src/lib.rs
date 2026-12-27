//! Instruction-accurate execution of admitted native C1 images.
//!
//! Start with [`Cpu::new`], call [`Cpu::step`] until [`Cpu::result`] is populated,
//! and inspect a returned [`Fault`] before deciding whether to retry. A step fetches
//! one four-byte word, validates its encoding and enabled features, checks operands,
//! then commits its effects. Ordinary instructions advance the byte PC by four;
//! calls and branches select a PC, while unfinished bulk operations keep it fixed.
//!
//! For example, a scalar store checks its complete byte range, alignment when
//! atomic, binding rights and every touched page before writing RAM or consuming
//! operands. An unmapped second page reports cause `0x22` without a partial store.
//! By contrast, [`PhysicalFailure::after_ram_write`] leaves written bytes in place
//! and permanently stops that CPU so an unconfirmed write cannot be replayed.
//!
//! [`Config`] provisions private stacks and owned memory. Platform integrations use
//! [`Cpu::with_external_memory`] and [`MemoryAccess`] for authoritative memory,
//! and [`SharedBindings`] for shared global/table storage. Already-fetched execution
//! requires the caller to establish fetch authority and immutable image association.
//! Public inspection is a development harness, not a protected guest interface;
//! image admission, scheduling and management services belong outside this crate.
use c1_isa::{Fault, Image};
mod bulk;
#[cfg(test)]
mod control_tests;
mod extension;
mod memory;
mod physical;
pub use physical::{PhysicalFailure, PhysicalSource};
mod resources;
pub use resources::{SharedBindings, TableBackingPlan};

/// Trusted platform data port. Implementations check the complete access before
/// committing effects and return architectural diagnostics at the supplied PC.
pub trait MemoryAccess {
    /// Advance an alias-aware copy and return `(bytes_advanced, complete)`.
    /// Protected continuation belongs to this CPU, never to operand memory;
    /// zero progress may retain private staging state without moving guest operands.
    fn bulk_copy(
        &mut self,
        request: BulkCopyRequest,
        _state: &mut Option<Box<dyn std::any::Any + Send>>,
    ) -> Result<(u64, bool), Fault> {
        Err(Fault {
            pc: request.pc,
            cause: 0,
            info0: 0,
            info1: 0,
        })
    }
    /// Release a discarded CPU's opaque copy state; the default owns no resources.
    fn abandon_bulk(&mut self, _state: Box<dyn std::any::Any + Send>) {}
    /// Check and commit one scalar or atomic transfer, returning the loaded or old value.
    fn access(&mut self, request: MemoryRequest) -> Result<u64, Fault>;
    /// Commit a page-contained native bulk quantum, or reject without effects.
    fn bulk_write(
        &mut self,
        pc: u64,
        index: usize,
        address: u64,
        _bytes: &[u8],
    ) -> Result<(), Fault> {
        Err(Fault {
            pc,
            cause: 0,
            info0: address,
            info1: index as u64,
        })
    }
    /// Current published extent, not the number of accessible backing pages.
    fn size_pages(&self, _index: usize) -> Option<u64> {
        None
    }
}
/// Remaining logical copy range passed to an alias-aware platform data port.
#[derive(Clone, Copy, Debug)]
pub struct BulkCopyRequest {
    /// Native byte PC to report if the quantum faults.
    pub pc: u64,
    /// Destination memory binding index.
    pub dst: usize,
    /// Source memory binding index.
    pub src: usize,
    /// First remaining destination byte offset.
    pub destination: u64,
    /// First remaining source byte offset.
    pub source: u64,
    /// Number of bytes still requested.
    pub len: u64,
}
/// Scalar or atomic transfer whose effects the port must validate before commit.
#[derive(Clone, Copy, Debug)]
pub struct MemoryRequest {
    /// Native byte PC associated with diagnostics.
    pub pc: u64,
    /// Instance memory binding index, not a physical address.
    pub index: usize,
    /// Stack address already narrowed for a memory32 binding.
    pub address: u64,
    /// Unsigned instruction offset, still requiring checked addition.
    pub offset: u64,
    /// Transfer width in bytes.
    pub width: usize,
    /// Low-order bits to store, or `None` for a load or read-modify-write.
    pub store: Option<u64>,
    /// Require natural alignment and atomic transfer semantics.
    pub atomic: bool,
    /// Optional operation on the old value, distinct from a plain store.
    pub rmw: Option<MemoryRmw>,
}
/// Atomic update applied at the request width; the access returns the old value.
#[derive(Clone, Copy, Debug)]
pub enum MemoryRmw {
    /// Add the operand with width-limited wrapping.
    Add(u64),
    /// Subtract the operand with width-limited wrapping.
    Sub(u64),
    /// Keep bits present in both the old value and operand.
    And(u64),
    /// Set bits present in either the old value or operand.
    Or(u64),
    /// Toggle bits selected by the operand.
    Xor(u64),
    /// Replace the old value unconditionally.
    Exchange(u64),
    /// Replace only when the width-masked comparison succeeds.
    CompareExchange {
        /// Value compared with the old bits at the transfer width.
        expected: u64,
        /// New bits used on a successful comparison.
        replacement: u64,
    },
}

/// Trusted harness provisioning, never a guest-accessible bound setter.
#[derive(Clone, Debug)]
pub struct Config {
    /// Enabled ISA feature bits; the image's required bits must be a subset.
    pub features: u64,
    /// Resident operand-stack capacity in bytes, aligned to eight.
    pub operand_bytes: usize,
    /// Resident private control-stack capacity in bytes, aligned to eight.
    pub control_bytes: usize,
    /// Local function indices for the instance's protected binding table.
    pub bindings: Vec<usize>,
    /// Optional per-binding restrictions for owned linear memory.
    pub memory_policy: Vec<MemoryPolicy>,
    /// Indirect global binding byte offsets mapped to defining value byte offsets.
    pub global_bindings: std::collections::BTreeMap<u64, u64>,
    /// Backed entry counts beyond each table's initially visible size.
    pub table_capacities: Vec<usize>,
    /// Admit sealed table initialization/publication paths, not arbitrary guest growth.
    pub trusted_table_growth: bool,
}
impl Default for Config {
    /// Enable default ISA features with 1 MiB of operands and 24 KiB of control backing.
    fn default() -> Self {
        Self {
            features: c1_isa::DEFAULT_FEATURES,
            operand_bytes: 1_048_576,
            control_bytes: 24576,
            bindings: vec![],
            memory_policy: vec![],
            global_bindings: Default::default(),
            table_capacities: vec![],
            trusted_table_growth: false,
        }
    }
}
/// Host-supplied access state for one 64 KiB owned-memory page.
#[derive(Clone, Debug)]
pub enum PageState {
    /// Backing exists, subject to the page's read/write mask.
    Accessible {
        /// Bit zero permits reads; bit one permits writes.
        rights: u8,
    },
    /// Missing mapping, reported as a page fault rather than a bounds failure.
    Unmapped,
    /// Revoked backing, reported separately from an unmapped page.
    Revoked,
}
/// Binding-wide rights and sparse page overrides for owned RAM.
#[derive(Clone, Debug)]
pub struct MemoryPolicy {
    /// Bit zero permits reads; bit one permits writes across the binding.
    pub rights: u8,
    /// Overrides indexed by 64 KiB page number; absent entries remain accessible.
    pub pages: std::collections::BTreeMap<u64, PageState>,
}
impl Default for MemoryPolicy {
    /// Allow reads and writes with no page-specific restrictions.
    fn default() -> Self {
        Self {
            rights: 3,
            pages: Default::default(),
        }
    }
}
/// One native execution context borrowing an admitted, immutable image.
/// Public mutable fields are trusted lab inspection state, not a guest ABI.
pub struct Cpu<'a> {
    /// One pending host-injected transfer failure, consumed at its matching boundary.
    physical_failure: std::cell::Cell<Option<PhysicalFailure>>,
    /// Sticky failure after an issued RAM write whose completion is unconfirmed.
    physical_stop: Option<Fault>,
    /// Port-owned copy progress inaccessible to guest operand memory.
    bulk_continuation: Option<Box<dyn std::any::Any + Send>>,
    /// Authoritative shared global/table bindings when attached.
    shared: Option<SharedBindings>,
    /// Route memory operations through the trusted port rather than local bytes.
    external_memory: bool,
    /// Trusted provisioning and binding policy for this instance.
    config: Config,
    /// Sealed code, records and layouts borrowed for the context's lifetime.
    image: &'a Image,
    /// Private return records: byte PC, slot FP and caller function index.
    frames: Vec<(u64, usize, usize)>,
    /// Published operand capacity in eight-byte slots.
    operand_limit: usize,
    /// Published control capacity in bytes; each ordinary call needs 24.
    control_limit: usize,
    /// Owned table backing, including entries not yet visible through SIZE.
    tables: Vec<Vec<u64>>,
    /// Published entry counts for the owned tables.
    table_sizes: Vec<usize>,
    /// Data segments whose effective length is zero for this instance.
    dropped_data: std::collections::BTreeSet<usize>,
    /// Export and arguments deferred until the optional start function returns.
    pending_export: Option<(usize, Vec<u64>)>,
    /// Exact function and optional binding pair approved by tail preflight.
    tail_target: Option<(usize, Option<(u64, u64)>)>,
    /// Current native byte address, normally aligned to four.
    pub pc: u64,
    /// Operand/local slots, each holding 64 raw bits.
    pub stack: Vec<u64>,
    /// Current frame base measured in operand slots, not bytes.
    pub fp: usize,
    /// Expected private call depth, checked against backing on return.
    pub depth: usize,
    /// Current function's index in the image.
    pub function: usize,
    /// Owned global words; shared bindings supersede these for native accesses.
    pub globals: Vec<u64>,
    /// Dense owned linear-memory bytes; empty for external-memory contexts.
    pub memories: Vec<Vec<u8>>,
    /// Root-return values; a completed CPU performs no further instructions.
    pub result: Option<Vec<u64>>,
}
impl<'a> Cpu<'a> {
    /// Development-only caller records: return PC, caller FP in bytes and caller function.
    pub fn debug_frames(&self) -> impl DoubleEndedIterator<Item = (u64, usize, usize)> + '_ {
        self.frames
            .iter()
            .map(|&(pc, fp, function)| (pc, fp * 8, function))
    }

    /// Change a private RAM page's permissions without remapping or replacing its bytes.
    pub fn debug_page(&mut self, bank: usize, page: u64, rights: u8) -> Result<(), &'static str> {
        let memory = self.memories.get(bank).ok_or("unknown private memory")?;
        if page >= (memory.len() / 65536) as u64 || !matches!(rights, 0 | 1 | 3) {
            return Err("invalid page or rights");
        }
        let policies = &mut self.config.memory_policy;
        if policies.len() <= bank {
            policies.resize_with(bank + 1, MemoryPolicy::default);
        }
        policies[bank]
            .pages
            .insert(page, PageState::Accessible { rights });
        Ok(())
    }

    /// Trusted resident teardown: release outstanding bulk scratch references.
    pub fn abandon_bulk(&mut self, memory: &mut dyn MemoryAccess) {
        if let Some(state) = self.bulk_continuation.take() {
            memory.abandon_bulk(state);
        }
    }
    /// Instantiate owned resources with default limits, scheduling start before the export.
    pub fn new(image: &'a Image, export: &str, args: &[u64]) -> Result<Self, String> {
        Self::with_config(image, export, args, Config::default())
    }
    /// Instantiate owned resources after checking features, bindings and entry capacity.
    pub fn with_config(
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
    ) -> Result<Self, String> {
        Self::construct(image, export, args, config, false)
    }
    /// External bindings own all bytes and initialization. No local memory copy
    /// is allocated; unsupported memory paths must not fall back to local RAM.
    pub fn with_external_memory(
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
    ) -> Result<Self, String> {
        if image.requires_owned_memory {
            return Err("image requires private, non-aliasing CPU memory".into());
        }
        if !config.memory_policy.is_empty() || image.memories.iter().any(|m| !m.data.is_empty()) {
            return Err("external memory requires host initialization and no local policy".into());
        }
        Self::construct(image, export, args, config, true)
    }
    /// Build resource backing and preflight both start and export without executing code.
    fn construct(
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
        external_memory: bool,
    ) -> Result<Self, String> {
        if config.features & !c1_isa::DEFAULT_FEATURES != 0
            || image.required & !config.features != 0
        {
            return Err("unsupported image features".into());
        }
        if !config.operand_bytes.is_multiple_of(8) || !config.control_bytes.is_multiple_of(8) {
            return Err("unaligned stack allocation".into());
        }
        if config.bindings.iter().any(|&i| i >= image.functions.len()) {
            return Err("invalid protected binding".into());
        }
        let function = *image.exports.get(export).ok_or("unknown export")?;
        let f = image.functions.get(function).ok_or("invalid function")?;
        if args.len() != f.sig.params.len() {
            return Err("argument count mismatch".into());
        }
        let mut memories = Vec::new();
        let mut total = 0usize;
        for m in &image.memories {
            if external_memory {
                continue;
            }
            let size = m
                .min
                .checked_mul(65536)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("memory extent overflow")?;
            total = total.checked_add(size).ok_or("memory extent overflow")?;
            if total > 256 * 1024 * 1024 {
                return Err("simulator memory budget exceeded".into());
            }
            let mut bytes = vec![0; size];
            for (off, data) in &m.data {
                let off = usize::try_from(*off).map_err(|_| "data offset overflow")?;
                let end = off.checked_add(data.len()).ok_or("data extent overflow")?;
                bytes
                    .get_mut(off..end)
                    .ok_or("data out of bounds")?
                    .copy_from_slice(data);
            }
            memories.push(bytes);
        }
        let mut tables = Vec::new();
        for t in &image.tables {
            let size = usize::try_from(t.min).map_err(|_| "table extent overflow")?;
            if size > 1_000_000 {
                return Err("simulator table budget exceeded".into());
            }
            let mut entries = vec![0; size];
            for (off, data) in &t.elements {
                let off = usize::try_from(*off).map_err(|_| "element offset overflow")?;
                let end = off
                    .checked_add(data.len())
                    .ok_or("element extent overflow")?;
                entries
                    .get_mut(off..end)
                    .ok_or("element out of bounds")?
                    .copy_from_slice(data);
            }
            tables.push(entries);
        }
        let table_sizes = tables.iter().map(Vec::len).collect();
        for (index, table) in tables.iter_mut().enumerate() {
            if let Some(&capacity) = config.table_capacities.get(index) {
                if capacity < table.len() || capacity > 1_000_000 {
                    return Err("invalid backed table capacity".into());
                }
                table.resize(capacity, 0);
            }
        }
        let pending_export = image.start.map(|_| (function, args.to_vec()));
        let function = image.start.unwrap_or(function);
        let f = image.functions.get(function).ok_or("invalid start")?;
        if image.start.is_some() && (!f.sig.params.is_empty() || !f.sig.results.is_empty()) {
            return Err("invalid start signature".into());
        }
        let cpu = Self {
            physical_failure: Default::default(),
            physical_stop: None,
            bulk_continuation: None,
            shared: None,
            external_memory,
            image,
            frames: vec![],
            tables,
            table_sizes,
            dropped_data: Default::default(),
            pending_export,
            tail_target: None,
            operand_limit: config.operand_bytes / 8,
            control_limit: config.control_bytes,
            config,
            pc: f.entry,
            stack: if image.start.is_some() {
                vec![]
            } else {
                args.to_vec()
            },
            fp: 0,
            depth: 0,
            function,
            globals: image.globals.clone(),
            memories,
            result: None,
        };
        cpu.preflight(function, 0, false)
            .map_err(|e| e.to_string())?;
        if let Some((target, _)) = &cpu.pending_export {
            cpu.preflight(*target, 0, false)
                .map_err(|e| e.to_string())?;
        }
        Ok(cpu)
    }
    /// Attach the current instruction's byte PC to architectural diagnostics.
    fn fault(&self, cause: u16, info0: u64, info1: u64) -> Fault {
        Fault {
            pc: self.pc,
            cause,
            info0,
            info1,
        }
    }
    /// Reject operand underflow without reading below the current frame base.
    fn need(&self, n: usize) -> Result<(), Fault> {
        if self.stack.len().saturating_sub(self.fp) < n {
            Err(self.fault(0x31, 0, 0))
        } else {
            Ok(())
        }
    }
    /// Read a PC-relative eight-byte operand after checking the whole record extent.
    /// `extra` selects a word within a multiword record; physical addresses stay suppressed.
    fn record(&self, w: u32, extra: u64) -> Result<u64, Fault> {
        let a = (self.pc & !7) as i128 + (((w << 8) as i32 >> 8) as i128) * 8 + extra as i128;
        let words = if matches!(w >> 24, 0x2e | 0x60..=0x76 | 0xbf) {
            2
        } else {
            1
        };
        let base = a - extra as i128;
        if base < 0 || base + words * 8 - 1 > u64::MAX as i128 {
            return Err(self.fault(0, w as u64, 0));
        }
        self.physical_before(PhysicalSource::OperandRecord, 1, 8)?;
        self.image
            .records
            .get(&(a as u64))
            .copied()
            .ok_or_else(|| self.fault(0x60, 0, 1 | 3 << 3 | 1 << 6 | 0x12 << 8 | 1 << 16))
    }
    /// Copy an overlap-safe slot range using distances below the stack top.
    fn move_slots(&mut self, d: usize, s: usize, n: usize) -> Result<(), Fault> {
        self.need(d.max(s))?;
        if n > d || n > s {
            return Err(self.fault(0x31, 0, 0));
        }
        let len = self.stack.len();
        self.stack.copy_within(len - s..len - s + n, len - d);
        Ok(())
    }
    /// Resolve a non-null handle/instance pair through protected local bindings.
    fn stack_target(&self) -> Result<usize, Fault> {
        self.need(2)?;
        let n = self.stack.len();
        let handle = self.stack[n - 2];
        if handle == 0 || self.stack[n - 1] != 1 {
            return Err(self.fault(0x41, 0, 0));
        }
        self.config
            .bindings
            .get((handle - 1) as usize)
            .copied()
            .ok_or_else(|| self.fault(0x41, 0, 0))
    }
    /// Report operand and control byte deficits together before changing call state.
    /// Tail checks reuse the frame and therefore require no additional control record.
    fn preflight(&self, target: usize, base: usize, ordinary: bool) -> Result<(), Fault> {
        let f = self
            .image
            .functions
            .get(target)
            .ok_or_else(|| self.fault(0x60, 0, 0x10859))?;
        let slots = f.sig.params.len() as u64 + f.locals as u64 + f.peak as u64;
        let operand =
            (slots * 8).saturating_sub((self.operand_limit.saturating_sub(base) as u64) * 8);
        let control = if ordinary {
            24u64.saturating_sub(self.control_limit.saturating_sub(self.frames.len() * 24) as u64)
        } else {
            0
        };
        if operand != 0 || control != 0 {
            Err(self.fault(0x30, operand, control))
        } else {
            Ok(())
        }
    }
    /// Fetch and execute one native word or one progressive bulk quantum.
    /// Completed contexts are idle; an unconfirmed physical write remains a sticky fault.
    pub fn step(&mut self) -> Result<(), Fault> {
        if let Some(fault) = &self.physical_stop {
            return Err(fault.clone());
        }
        if self.result.is_some() {
            return Ok(());
        }
        if !self.pc.is_multiple_of(4) {
            return Err(self.fault(0x60, 0, 5 | 2 << 3 | 1 << 6 | 1 << 8 | 6 << 16));
        }
        self.physical_before(PhysicalSource::Fetch, 5, 4)?;
        let w = *self
            .image
            .words
            .get((self.pc / 4) as usize)
            .ok_or_else(|| self.fault(0x60, 0, 0x10155))?;
        self.step_word(w)
    }
    /// Execute an already-fetched native word. Trusted platform adapters must
    /// establish fetch permission and immutable image association first.
    pub fn step_word(&mut self, w: u32) -> Result<(), Fault> {
        self.step_word_inner(w, None)
    }
    /// Execute with a trusted data port when constructed with external memory.
    /// Standalone CPUs retain their local-memory semantics and ignore the port.
    pub fn step_word_with_memory(
        &mut self,
        w: u32,
        memory: &mut dyn MemoryAccess,
    ) -> Result<(), Fault> {
        self.step_word_inner(w, Some(memory))
    }
    /// Validate before operand access, dispatch execution, then advance a fallthrough PC.
    /// Transfers and unfinished bulk operations manage their PC without fallthrough.
    fn step_word_inner(
        &mut self,
        w: u32,
        memory: Option<&mut dyn MemoryAccess>,
    ) -> Result<(), Fault> {
        if let Some(fault) = &self.physical_stop {
            return Err(fault.clone());
        }
        if self.result.is_some() {
            return Ok(());
        }
        if !self.pc.is_multiple_of(4) {
            return Err(self.fault(0x60, 0, 5 | 2 << 3 | 1 << 6 | 1 << 8 | 6 << 16));
        }
        if !c1_isa::validate_word(w, self.config.features) {
            return Err(self.fault(0, w as u64, 0));
        }
        let op = w >> 24;
        if self.external_memory && memory.is_none() {
            return Err(self.fault(0, w as u64, 0));
        }
        let imm = (w & 0xffffff) as u64;
        if self.pc.checked_add(4).is_none()
            && !matches!(
                op,
                0x10 | 0x13 | 0x16 | 0x17 | 0x2f | 0x5a..=0x5c | 0x1e | 0x1f | 0x2c
            )
        {
            return Err(self.fault(0, w as u64, 0));
        }
        match op {
            1 if imm == 0 => {}
            0xe0 if w == 0xe0140000 => {
                self.need(1)?;
                let n = self.stack.len();
                self.stack[n - 1] = match self.stack[n - 1] as u32 {
                    0 => 1u64 << 32,
                    1 => self.config.features,
                    3 => 40,
                    _ => 0,
                };
            }
            3 => {
                self.need(3)?;
                let n = self.stack.len();
                let v = if self.stack[n - 1] != 0 {
                    self.stack[n - 3]
                } else {
                    self.stack[n - 2]
                };
                self.stack.truncate(n - 3);
                self.stack.push(v);
            }
            8..=10 => {
                let n = c1_isa::numeric::arity(w).ok_or_else(|| self.fault(0, w as u64, 0))?;
                self.need(n)?;
                let len = self.stack.len();
                let a = self.stack[len - n];
                let b = if n == 2 { self.stack[len - 1] } else { 0 };
                let value = c1_isa::numeric::eval(w, a, b)
                    .map_err(|cause| self.fault(cause, w as u64, 0))?;
                self.stack.truncate(len - n);
                self.stack.push(value);
            }
            0x1e => return Err(self.fault(2, 0, 0)),
            0x1f => {
                self.need(2)?;
                let n = self.stack.len();
                return Err(self.fault(imm as u16, self.stack[n - 2], self.stack[n - 1]));
            }
            0x2c => return Err(self.fault(3, imm, 0)),
            6 => {
                let r = self.record(w, 0)?;
                self.stack.push(r);
            }
            2 | 7 => {
                let n = if op == 7 { self.record(w, 0)? } else { imm };
                if n == 0 {
                    return Err(self.fault(0, w as u64, 0));
                }
                self.need(n as usize)?;
                self.stack.truncate(self.stack.len() - n as usize);
            }
            0x3c | 0x3d => {
                let count = imm as usize + usize::from(op == 0x3c);
                let end = self
                    .stack
                    .len()
                    .checked_add(count)
                    .ok_or_else(|| self.fault(0x31, 0, 0))?;
                if end > self.operand_limit {
                    return Err(self.fault(0x31, 0, 0));
                }
                self.stack.resize(end, 0);
            }
            0x20..=0x22 | 0x30..=0x32 => {
                let imm = if op >= 0x30 { self.record(w, 0)? } else { imm };
                let op = op & 0x2f;
                let index = self
                    .fp
                    .checked_add(imm as usize)
                    .ok_or_else(|| self.fault(0x31, 0, 0))?;
                if index >= self.stack.len() {
                    return Err(self.fault(0x31, 0, 0));
                }
                if op == 0x20 {
                    self.physical_before(PhysicalSource::OperandStack, 1, 8)?;
                    self.stack.push(self.stack[index]);
                } else {
                    self.need(1)?;
                    let value = *self.stack.last().unwrap();
                    self.stack[index] = value;
                    if op == 0x21 {
                        self.stack.pop();
                    }
                }
            }
            0x2d => {
                let d = ((w >> 14) & 1023) as usize;
                let s = ((w >> 5) & 511) as usize;
                let n = (w & 31) as usize + 1;
                self.move_slots(d, s, n)?;
            }
            0x2e => {
                let first = self.record(w, 0)?;
                let second = self.record(w, 8)?;
                let mask = (1u64 << 34) - 1;
                self.move_slots(
                    (first & mask) as usize,
                    (second & mask) as usize,
                    ((first >> 34) & 31) as usize + 1,
                )?;
            }
            0x10..=0x13 => {
                let displacement = if op == 0x13 {
                    self.record(w, 0)? as i64 as i128
                } else {
                    ((w << 8) as i32 >> 8) as i128
                };
                let target = self.pc as i128 + displacement * 4;
                if !(0..=u64::MAX as i128).contains(&target) {
                    return Err(self.fault(0, w as u64, 0));
                }
                let take = if op == 0x11 || op == 0x12 {
                    self.need(1)?;
                    let v = self.stack.pop().unwrap();
                    (v == 0) == (op == 0x11)
                } else {
                    true
                };
                if take {
                    self.pc = target as u64;
                    return Ok(());
                }
            }
            4 | 5 => {
                let v = ((w << 8) as i32 >> 8) as i64 as u64;
                self.stack
                    .push(if w >> 24 == 4 { v as u32 as u64 } else { v });
            }
            0x23 | 0x33 => {
                let index = if op == 0x33 { self.record(w, 0)? } else { imm };
                self.config
                    .bindings
                    .get(index as usize)
                    .ok_or_else(|| self.fault(0x60, 0, 0x10759))?;
                self.stack.extend([index + 1, 1]);
            }
            0x18 | 0x1c | 0x1a => {
                let pair = if op == 0x1a { 2 } else { 0 };
                let target = if op == 0x1a {
                    self.stack_target()?
                } else {
                    (if op == 0x1c { self.record(w, 0)? } else { imm }) as usize
                };
                let f = self
                    .image
                    .functions
                    .get(target)
                    .ok_or_else(|| self.fault(0x60, 0, 0x10859))?;
                let p = f.sig.params.len();
                self.need(p + pair)?;
                let base = self.stack.len() - p - pair;
                self.preflight(target, base, true)?;
                self.frames.push((self.pc + 4, self.fp, self.function));
                self.tail_target = None;
                self.depth = self.frames.len();
                self.stack.truncate(base + p);
                self.fp = base;
                self.function = target;
                self.pc = f.entry;
                return Ok(());
            }
            0x57..=0x5c => {
                let pair = if op == 0x59 || op == 0x5c { 2 } else { 0 };
                let target = if pair != 0 {
                    self.stack_target()?
                } else {
                    (if op == 0x58 || op == 0x5b {
                        self.record(w, 0)?
                    } else {
                        imm
                    }) as usize
                };
                let f = self
                    .image
                    .functions
                    .get(target)
                    .ok_or_else(|| self.fault(0x60, 0, 0x10859))?;
                self.need(f.sig.params.len() + pair)?;
                let identity = (
                    target,
                    if pair == 2 {
                        let n = self.stack.len();
                        Some((self.stack[n - 2], self.stack[n - 1]))
                    } else {
                        None
                    },
                );
                if op <= 0x59 {
                    self.preflight(target, self.fp, false)?;
                    self.tail_target = Some(identity);
                } else {
                    if self.tail_target != Some(identity) {
                        return Err(self.fault(0, w as u64, 0));
                    }
                    self.tail_target = None;
                    self.stack.truncate(self.fp + f.sig.params.len());
                    self.function = target;
                    self.pc = f.entry;
                    return Ok(());
                }
            }
            0x16 | 0x17 | 0x2f => {
                // Missing backing at non-root depth must never confer root exit.
                if self.depth != self.frames.len() {
                    return Err(self.fault(0x31, 0, 0));
                }
                let count = if op == 0x2f { self.record(w, 0)? } else { imm };
                if count > u32::MAX as u64 {
                    return Err(self.fault(0, w as u64, 0));
                }
                let count = count as usize;
                self.need(count)?;
                if self.depth != 0 {
                    self.physical_before(PhysicalSource::CallStack, 1, 8)?;
                }
                let start = if op == 0x16 {
                    self.stack.len() - count
                } else {
                    self.fp
                };
                let values = self.stack[start..start + count].to_vec();
                self.stack.truncate(self.fp);
                self.stack.extend(values);
                if let Some((pc, fp, function)) = self.frames.pop() {
                    self.pc = pc;
                    self.fp = fp;
                    self.function = function;
                    self.depth = self.frames.len();
                } else if let Some((target, args)) = self.pending_export.take() {
                    self.preflight(target, 0, false)?;
                    self.function = target;
                    self.pc = self.image.functions[target].entry;
                    self.fp = 0;
                    self.stack = args;
                } else {
                    self.result = Some(self.stack.clone());
                }
                return Ok(());
            }
            0x24..=0x27 | 0x34..=0x37 => self.global(w)?,
            0x3e | 0x3f | 0x5d | 0x5e => self.table_publish(w)?,
            0x28..=0x2b | 0x38..=0x3b => self.table_or_size(w, memory)?,
            0x80..=0xbf => self.atomic(w, memory)?,
            0xc0 => std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst),
            0xc1..=0xc6 => {
                if !self.bulk(w, memory)? {
                    return Ok(());
                }
            }
            0x40..=0x56 | 0x60..=0x76 => self.scalar(w, memory)?,
            _ => return Err(self.fault(0, w as u64, 0)),
        }
        self.pc += 4;
        Ok(())
    }
}
