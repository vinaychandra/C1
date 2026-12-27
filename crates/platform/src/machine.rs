//! Select a context and advance its CPU to the next observable boundary.
//!
//! A *resident* is a context with its own [`Cpu`]. A switch leaves that CPU in
//! place, so its private return frames and unfinished copies survive suspension.
//! Use [`Machine::provision`] for private RAM or [`Machine::provision_mapped`]
//! for memory managed by [`Ownership`].
//!
//! [`Machine::step`] first checks for an interrupt. If it accepts one, it returns
//! [`Step::Interrupt`] without fetching a word. A pending wait can also keep the
//! worker from fetching. Otherwise the machine validates the next instruction
//! and runs it on the selected CPU.
//!
//! A successful `SWITCH` illustrates why the machine handles protected requests:
//! it selects a new context but saves the result and the next PC on the **old**
//! CPU. When that caller resumes, it sees the result just once.
//!
//! The host provisions and inspects the machine. Guests use checked requests.
//! Core zero owns the controller; [`Machine::step_remote`] models selected worker
//! operations on other cores by running them one at a time.

use crate::ownership::{self, BindingId, Ownership};
use crate::{
    contexts::*,
    devices::{AccessError, Devices, WriteOutcome},
};
use c1_cpu::{Config, Cpu, PhysicalFailure, PhysicalSource};
use c1_isa::Image;
use std::collections::{BTreeMap, BTreeSet};
#[path = "machine/banks.rs"]
mod banks;
#[path = "machine/creation.rs"]
mod creation;
#[path = "machine/domains.rs"]
mod domains;
#[path = "machine/grants.rs"]
mod grants;
#[path = "machine/images.rs"]
mod images;
#[path = "machine/lifecycle.rs"]
mod lifecycle;
#[path = "machine/management.rs"]
mod management;
#[path = "machine/stacks.rs"]
mod stacks;
#[path = "machine/tables.rs"]
mod tables;
pub use management::Allocation;
#[path = "machine/memory.rs"]
mod memory;
#[path = "machine/remote.rs"]
mod remote;
#[path = "machine/waits.rs"]
mod waits;

/// Private instance lifetime, not a CPU address, context reference or image ID.
#[derive(Clone, Copy)]
struct InstanceId(
    /// Opaque lifetime drawn from the machine's descending counter.
    u64,
);

/// A CPU and its immutable admission bindings, retained across protected dispatch.
struct Resident<'a> {
    /// Authoritative memory actor and image-indexed bindings; absent for private RAM.
    memory: Option<(ownership::DomainId, Vec<BindingId>)>,
    /// Live registers, private frames, and any progressive instruction state.
    cpu: Cpu<'a>,
    /// Distinguishes separate instantiations of the same image.
    instance: InstanceId,
    /// Admitted code and descriptors used for native fetch.
    image: &'a Image,
    /// Context authority domain, distinct from the ownership service's domain ID.
    domain: DomainId,
    /// Operand capacity in eight-byte slots, updated after stack extension.
    capacity: usize,
    /// Enabled instruction features used by predecode validation.
    features: u64,
    /// Admitted role used by idle and debugger checks.
    role: Role,
}
/// One serialized boundary observation for trusted drivers, not a guest status ABI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A native word or progressive instruction chunk completed without dispatch.
    Instruction {
        /// Resident that issued the word.
        context: ContextId,
        /// Byte PC before execution; a progressive chunk may leave it unchanged.
        pc: u64,
    },
    /// An IRQ was accepted before any word executed.
    Interrupt {
        /// Interrupted resident whose CPU remains intact.
        from: ContextId,
        /// Selected IRQ handler resident.
        to: ContextId,
        /// Controller source captured at acceptance.
        source: u32,
    },
    /// A native dispatch request or root return reached the context state machine.
    Transition(
        /// Protected dispatch result, including refusal or fatal containment.
        Transition,
    ),
    /// A CPU or adapter fault was handed to protected recovery dispatch.
    Fault {
        /// Resident whose instruction faulted.
        context: ContextId,
        /// Fault-time PC and native diagnostic fields.
        fault: c1_isa::Fault,
        /// Recovery handoff or containment result.
        transition: Transition,
    },
    /// The controller is stopped or execution has been fatally contained.
    Stopped,
    /// A runtime wait still prevents this resident from fetching.
    Waiting {
        /// Resident retaining the authoritative wait ticket.
        context: ContextId,
    },
    /// A trusted runtime wait or notify call produced a result without moving PC.
    WaitResult {
        /// Resident receiving the runtime result.
        context: ContextId,
        /// Wait code (0 notified, 1 mismatch, 2 timeout) or notify match count.
        result: u32,
    },
    /// An idle WAIT word completed without parking a host thread.
    Wait {
        /// Idle resident that advanced past WAIT.
        context: ContextId,
        /// Current wake eligibility, independent of the interrupt-enable mask.
        ready: bool,
    },
}
/// Physical read failure associated with one pending fault occurrence.
struct FailedRead {
    /// Original resident, even when acceptance is deferred.
    id: ContextId,
    /// Byte PC that must still match when repair is confirmed.
    pc: u64,
    /// Fetch or operand-record source; evidence cannot cross between them.
    source: PhysicalSource,
    /// Trusted repair confirmation, not merely a guest retry request.
    repaired: bool,
}

/// Physical-fault detail bits identifying a restartable operand-record bus error.
const RECORD_BUS_ERROR: u64 = 1 | (3 << 3) | (1 << 6) | (0x12 << 8) | (3 << 16);

/// Retains entire Cpu objects (including private frames/bulk progress) by lifetime
/// identity; switching never reconstructs registers from a readable snapshot.
pub struct Machine<'a> {
    /// Protected dispatch and authority state; direct mutation is trusted setup only.
    pub contexts: Contexts,
    /// Core-zero controller and banks; inject external events between step calls.
    pub devices: Devices,
    /// Authoritative backing, grants, and wait outcomes for mapped residents.
    ownership: Ownership,
    /// Registered permission meanings and one-use memory backing plans.
    management: management::Management,
    /// Fully initialized CPUs awaiting approved context creation.
    creation: creation::Plans<'a>,
    /// Discovered banks, owner approvals, and live assignment identities.
    banks: banks::Plans,
    /// Approved launches and roots created by native domain requests.
    domains: domains::Plans<'a>,
    /// Image admission, versioned bindings, and outstanding resolution leases.
    images: images::Plans,
    /// Append-only stack plans and occurrence-bound repair evidence.
    stacks: stacks::Plans,
    /// Table growth references and reserved backing awaiting publication.
    tables: tables::Plans,
    /// Pending wait ticket and local memory index for each blocked resident.
    waits: BTreeMap<ContextId, (ownership::WaitId, u32)>,
    /// Immutable bridge between context and ownership domain identity spaces.
    memory_domains: BTreeMap<DomainId, ownership::DomainId>,
    /// Trusted send policy keyed by sender and raw recipient reference.
    grant_routes: BTreeMap<(DomainId, u64), (DomainId, ownership::Rights)>,
    /// Resident CPUs, retained even after termination until explicit release.
    residents: BTreeMap<ContextId, Resident<'a>>,
    /// Descending, never-reused instance identity for the next admitted CPU.
    next_instance: u64,
    /// Persistent host-injected fetch failures keyed by resident and byte PC.
    fetch_failures: BTreeSet<(ContextId, u64)>,
    /// Read failures and trusted repair confirmations keyed by fault occurrence.
    repairs: BTreeMap<u64, FailedRead>,
}
impl<'a> Machine<'a> {
    /// Build an adapter with no authoritative page budget; private CPUs remain available.
    pub fn new(contexts: Contexts, devices: Devices) -> Self {
        Self::with_memory(contexts, devices, 0)
    }
    /// Build an adapter with a bounded authoritative memory pool measured in pages.
    pub fn with_memory(contexts: Contexts, devices: Devices, page_budget: usize) -> Self {
        Self {
            ownership: Ownership::new(page_budget),
            management: management::Management::default(),
            creation: creation::Plans::default(),
            banks: banks::Plans::default(),
            domains: domains::Plans::default(),
            images: images::Plans::default(),
            stacks: stacks::Plans::default(),
            tables: tables::Plans::default(),
            waits: BTreeMap::new(),
            memory_domains: BTreeMap::new(),
            grant_routes: BTreeMap::new(),
            contexts,
            devices,
            residents: BTreeMap::new(),
            next_instance: u64::MAX,
            fetch_failures: BTreeSet::new(),
            repairs: BTreeMap::new(),
        }
    }
    /// Trusted admission: caller supplies sealed image and approved tokens.
    pub fn provision(
        &mut self,
        domain: DomainId,
        spec: ContextSpec,
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
    ) -> Result<ContextId, String> {
        self.provision_inner(domain, spec, image, export, args, config, None)
    }
    /// Host-only admission of all local memory bindings. Domain association is
    /// immutable and checked here; no guest operand supplies the acting domain.
    #[expect(
        clippy::too_many_arguments,
        reason = "extends the existing provisioning API with bindings"
    )]
    pub fn provision_mapped(
        &mut self,
        domain: DomainId,
        spec: ContextSpec,
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
        bindings: &[BindingId],
    ) -> Result<ContextId, String> {
        let actor = *self.memory_domains.get(&domain).ok_or("no memory domain")?;
        if bindings.len() != image.memories.len() {
            return Err("memory binding count mismatch".into());
        }
        for (binding, desc) in bindings.iter().zip(&image.memories) {
            let (width, pages, limit) = self
                .ownership
                .binding_shape(actor, *binding)
                .map_err(|_| "foreign or unavailable binding")?;
            if (width == ownership::AddressWidth::I64) != desc.wide
                || pages < desc.min
                || desc.max.is_some_and(|max| limit > max)
            {
                return Err("memory binding shape mismatch".into());
            }
        }
        self.provision_inner(
            domain,
            spec,
            image,
            export,
            args,
            config,
            Some((actor, bindings.to_vec())),
        )
    }
    /// Host-only bridge between distinct Contexts and Ownership identity spaces.
    pub fn memory_domain(&mut self, domain: DomainId) -> Result<ownership::DomainId, String> {
        if !self.contexts.domain_live(domain) {
            return Err("unavailable context domain".into());
        }
        if let Some(id) = self.memory_domains.get(&domain) {
            return Ok(*id);
        }
        let id = self
            .ownership
            .provision_domain()
            .map_err(|_| "memory domain allocation failed")?;
        self.memory_domains.insert(domain, id);
        Ok(id)
    }
    /// Trusted host management only; never expose this reference to guest code.
    pub fn ownership_mut(&mut self) -> &mut Ownership {
        &mut self.ownership
    }

    /// Construct the CPU before publishing its context, then retain its admission metadata.
    #[expect(
        clippy::too_many_arguments,
        reason = "shared provisioning implementation"
    )]
    fn provision_inner(
        &mut self,
        domain: DomainId,
        spec: ContextSpec,
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
        memory: Option<(ownership::DomainId, Vec<BindingId>)>,
    ) -> Result<ContextId, String> {
        if image.required & !spec.features != 0 {
            return Err("context feature manifest mismatch".into());
        }
        let capacity = config.operand_bytes / 8;
        let features = config.features;
        let role = spec.role;
        let cpu = if memory.is_some() {
            Cpu::with_external_memory(image, export, args, config)?
        } else {
            Cpu::with_config(image, export, args, config)?
        };
        // Each Cpu owns a fresh instantiation, even for repeated uses of one image.
        let instance = InstanceId(self.next_instance);
        let next = self
            .next_instance
            .checked_sub(1)
            .ok_or("instance IDs exhausted")?;
        let id = self
            .contexts
            .provision_context(domain, spec)
            .map_err(|s| format!("{s:?}"))?;
        self.next_instance = next;
        self.residents.insert(
            id,
            Resident {
                memory,
                cpu,
                instance,
                image,
                domain,
                capacity,
                features,
                role,
            },
        );
        Ok(id)
    }
    /// Inspect a retained CPU without granting mutable access to its private continuation.
    pub fn cpu(&self, id: ContextId) -> Option<&Cpu<'a>> {
        self.residents.get(&id).map(|r| &r.cpu)
    }
    /// Only private workers have debugger-writable data. Never lend out a resident CPU.
    fn debug_cpu_mut(&mut self, id: ContextId) -> Option<&mut Cpu<'a>> {
        if self.contexts.current(0) != Some(id) || self.waits.contains_key(&id) {
            return None;
        }
        let r = self.residents.get_mut(&id)?;
        (r.role == Role::Worker && r.memory.is_none() && !self.tables.attached.contains(&id))
            .then_some(&mut r.cpu)
    }
    /// Edit operand values only for the active private worker with no wait or shared tables.
    pub fn debug_stack(&mut self, id: ContextId) -> Option<&mut [u64]> {
        Some(&mut self.debug_cpu_mut(id)?.stack)
    }
    /// Edit globals under the same active-private-worker restriction as stack editing.
    pub fn debug_globals(&mut self, id: ContextId) -> Option<&mut [u64]> {
        Some(&mut self.debug_cpu_mut(id)?.globals)
    }
    /// Edit a private memory bank's bytes; mapped and shared-table residents are excluded.
    pub fn debug_memory(&mut self, id: ContextId, bank: usize) -> Option<&mut [u8]> {
        Some(self.debug_cpu_mut(id)?.memories.get_mut(bank)?)
    }
    /// Set debug page rights on an active private worker, never on authoritative backing.
    pub fn debug_page(
        &mut self,
        id: ContextId,
        bank: usize,
        page: u64,
        rights: u8,
    ) -> Result<(), &'static str> {
        self.debug_cpu_mut(id)
            .ok_or("Worker is not active")?
            .debug_page(bank, page, rights)
    }
    /// Resolve a raw reference only against retained context lifetimes.
    fn resident_id(&self, raw: u64) -> Option<ContextId> {
        self.residents.keys().copied().find(|id| id.raw() == raw)
    }
    /// Trusted deterministic instruction-bus failure injection, before issue.
    /// Remains failed until host repair; cannot synthesize a completed instruction.
    pub fn inject_fetch_failure(&mut self, id: ContextId, pc: u64) -> Result<(), String> {
        let r = self.residents.get(&id).ok_or("unknown resident")?;
        if !pc.is_multiple_of(4)
            || usize::try_from(pc / 4)
                .ok()
                .and_then(|n| r.image.words.get(n))
                .is_none()
        {
            return Err("not an admitted fetch".into());
        }
        self.fetch_failures.insert((id, pc));
        Ok(())
    }
    /// Fail the next actual extended operand read, not its instruction fetch.
    pub fn inject_next_record_failure(&mut self, id: ContextId) -> Result<(), String> {
        self.residents
            .get_mut(&id)
            .ok_or("unknown resident")?
            .cpu
            .inject_physical_failure(PhysicalFailure::before(PhysicalSource::OperandRecord, 3))
            .map_err(str::to_owned)
    }

    /// Clear an injected fetch failure for the exact currently accepted occurrence.
    pub fn confirm_fetch_repair(&mut self, event: u64) -> Result<(), String> {
        self.confirm_read(event, PhysicalSource::Fetch)
    }

    /// Confirm a transient record-read repair only if the sealed encoding remains readable.
    pub fn confirm_record_repair(&mut self, event: u64) -> Result<(), String> {
        self.confirm_read(event, PhysicalSource::OperandRecord)
    }

    /// Match both the failed read and its accepted occurrence; repairing a fetch does not repair
    /// an operand read.
    fn confirm_read(&mut self, event: u64, source: PhysicalSource) -> Result<(), String> {
        if self.contexts.event_read(0, EventField::Occurrence) != EventRead::success(event) {
            return Err("not current accepted occurrence".into());
        }
        let read = self
            .repairs
            .get_mut(&event)
            .filter(|r| r.source == source)
            .ok_or("no matching read failure")?;
        let r = &self.residents[&read.id];
        if r.cpu.pc != read.pc || self.contexts.pending_occurrence(read.id) != Some(event) {
            return Err("stale read failure".into());
        }
        if source == PhysicalSource::Fetch {
            self.fetch_failures.remove(&(read.id, read.pc));
        } else {
            // A transient bus failure can clear; a missing or malformed record cannot.
            let word = r.image.words[(read.pc / 4) as usize];
            if !c1_isa::validate_encoding(word, read.pc, r.features, &r.image.records) {
                return Err("record is not readable".into());
            }
        }
        read.repaired = true;
        Ok(())
    }

    /// Raise a restartable physical read fault and bind future repair evidence to its occurrence.
    fn failed_read(&mut self, id: ContextId, source: PhysicalSource, info1: u64) -> Step {
        let pc = self.residents[&id].cpu.pc;
        let fault = c1_isa::Fault {
            pc,
            cause: 0x60,
            info0: 0,
            info1,
        };
        let transition = self
            .contexts
            .raise_fault(0, Fault::physical(0, info1, true));
        if let Some(event) = self.contexts.pending_occurrence(id) {
            self.repairs.insert(
                event,
                FailedRead {
                    id,
                    pc,
                    source,
                    repaired: false,
                },
            );
        }
        self.sync();
        Step::Fault {
            context: id,
            fault,
            transition,
        }
    }
    /// Report a native fault before dispatch; only a matching entry-stack deficit is retryable here.
    fn fault(&mut self, id: ContextId, cause: u16, info0: u64, info1: u64) -> Step {
        let fault = c1_isa::Fault {
            pc: self.residents[&id].cpu.pc,
            cause,
            info0,
            info1,
        };
        // Capture before switching to recovery. Only linear-memory events retain
        // this association; an instance identity does not confer retry permission.
        let instance = self.residents[&id].instance;
        let retryable =
            cause == 0x30 && self.residents[&id].cpu.entry_stack_deficit() == Some((info0, info1));
        let report = Fault::implementation(cause, info0, info1, Some(instance.0), retryable);
        let transition = self.contexts.raise_fault(0, report);
        self.sync();
        Step::Fault {
            context: id,
            fault,
            transition,
        }
    }
    /// Mirror the protected dispatch decision before the controller can deliver another
    /// interrupt.
    fn sync(&mut self) {
        if let Some(reason) = self.contexts.fatal_reason(0) {
            self.devices.fatal(reason);
            return;
        }
        if let Some((ie, ia)) = self.contexts.masks(0) {
            if self.devices.ia() && !ia {
                self.devices.commit_ordinary_dispatch();
            }
            self.devices.exchange_ie(true, u64::from(ie));
        }
    }
    /// Write results to the issuing CPU even when dispatch has already selected a different
    /// resident.
    fn commit(&mut self, id: ContextId, consume: usize, values: &[u64]) {
        let c = &mut self.residents.get_mut(&id).unwrap().cpu;
        c.stack.truncate(c.stack.len() - consume);
        c.stack.extend_from_slice(values);
        c.pc += 4;
    }
    /// Accept a pending IRQ before delivering a wait outcome or issuing the next native chunk.
    pub fn step(&mut self) -> Result<Step, String> {
        self.sync();
        if self.devices.stop().is_some() {
            return Ok(Step::Stopped);
        }
        let contexts = &mut self.contexts;
        let mut transfer = None;
        self.devices.claim_if(|event| {
            let t = contexts.request_irq(0, event.source());
            if let Transition::Transferred { from, to } = t {
                transfer = Some((from, to, event.source()));
                true
            } else {
                false
            }
        });
        if let Some((from, to, source)) = transfer {
            if !self.residents.contains_key(&to) {
                self.contexts.contain(0, FatalReason::HandlerLoad);
                self.sync();
                return Ok(Step::Stopped);
            }
            return Ok(Step::Interrupt { from, to, source });
        }
        let id = self.contexts.current(0).ok_or("no running context")?;
        if let Some(step) = self.wait_boundary(id) {
            return Ok(step);
        }
        let Some(r) = self.residents.get(&id) else {
            self.contexts.contain(0, FatalReason::HandlerLoad);
            self.sync();
            return Ok(Step::Stopped);
        };
        let pc = r.cpu.pc;
        if self.fetch_failures.contains(&(id, pc)) {
            let info1 = 5 | (2 << 3) | (1 << 6) | (1 << 8) | (3 << 16);
            return Ok(self.failed_read(id, PhysicalSource::Fetch, info1));
        }
        if !pc.is_multiple_of(4)
            || usize::try_from(pc / 4)
                .ok()
                .and_then(|n| r.image.words.get(n))
                .is_none()
        {
            return Ok(self.fault(id, 0x60, 0, 0x10155));
        }
        let word = r.image.words[(pc / 4) as usize];
        if !c1_isa::validate_word(word, r.features) {
            return Ok(self.fault(id, 0, word.into(), 0));
        }
        if word >> 24 != 0xe0 || word == 0xe0140000 {
            let resident = self.residents.get_mut(&id).unwrap();
            let result = if let Some((actor, bindings)) = &resident.memory {
                resident.cpu.step_word_with_memory(
                    word,
                    &mut memory::Port {
                        ownership: &mut self.ownership,
                        actor: *actor,
                        bindings,
                    },
                )
            } else {
                resident.cpu.step_word(word)
            };
            match result {
                Ok(()) => {
                    if self.residents[&id].cpu.result.is_some() {
                        let t = self.contexts.exit(0);
                        self.sync();
                        return Ok(Step::Transition(t));
                    }
                    return Ok(Step::Instruction { context: id, pc });
                }
                Err(f) if f.cause == 0x60 && f.info1 == RECORD_BUS_ERROR => {
                    return Ok(self.failed_read(id, PhysicalSource::OperandRecord, f.info1));
                }
                Err(f) => return Ok(self.fault(id, f.cause, f.info0, f.info1)),
            }
        }
        self.system(id, word)
    }
    /// Check the complete stack effect before issuing a request that may publish state or
    /// transfer control.
    fn system(&mut self, id: ContextId, word: u32) -> Result<Step, String> {
        let selector = (word >> 16) & 255;
        let low = word as u16;
        let (inputs, outputs) = match selector {
            0 => (0, 0),
            1 | 3 => (1, 1),
            0x32 => (0, 2),
            0x33 => {
                if low & 4 != 0 {
                    (3, 1)
                } else {
                    (2, 2)
                }
            }
            0x31 if low == 1 => (0, 0),
            0x31 if low <= 4 => (0, 1),
            0x30 if low == 1 => (1, 2),
            0x30 if low == 0x10 => (2, 2),
            0x30 if matches!(low, 0x11 | 0x60) => (3, 2),
            0x30 if matches!(low, 0x04 | 0x13 | 0x21 | 0x44 | 0x50 | 0x61) => (1, 1),
            0x30 if matches!(low, 0x20 | 0x40 | 0x41) => (5, 2),
            0x30 if low == 0x42 => (6, 1),
            0x30 if low == 0x30 => (4, 1),
            0x30 if matches!(low, 2 | 0x12 | 0x23 | 0x31 | 0x33 | 0x34 | 0x43) => (3, 1),
            0x30 if matches!(low, 3 | 0x22 | 0x32 | 0x51) => (2, 1),
            _ => return Ok(self.fault(id, 0, word.into(), 0)),
        };
        let r = &self.residents[&id];
        let c = &r.cpu;
        if c.stack.len().saturating_sub(c.fp) < inputs {
            return Ok(self.fault(id, 0x31, 0, 0));
        }
        if c.stack.len() - inputs + outputs > r.capacity {
            return Ok(self.fault(
                id,
                0x30,
                ((c.stack.len() - inputs + outputs - r.capacity) * 8) as u64,
                0,
            ));
        }
        if c.pc.checked_add(4).is_none() {
            return Ok(self.fault(id, 0, word.into(), 0));
        }
        let args = c.stack[c.stack.len() - inputs..].to_vec();
        let pc = c.pc;
        match selector {
            0 => {
                if self.residents[&id].role != Role::Idle(0) {
                    return Ok(self.fault(id, 0, word.into(), 0));
                }
                let ready = self.devices.wait_ready();
                self.commit(id, 0, &[]);
                return Ok(Step::Wait { context: id, ready });
            }
            0x30 if matches!(low, 2 | 3 | 0x30 | 0x32..=0x34) => {
                let denied = self.management_request(id, low, &args).is_err();
                self.commit(id, inputs, &[u64::from(denied)]);
            }
            0x30 if matches!(low, 0x04 | 0x21) => {
                let status = self.lifecycle_request(low, args[0]);
                if self.contexts.current(0) == Some(id) && self.contexts.fatal_reason(0).is_none() {
                    self.commit(id, inputs, &[status as u64]);
                }
                self.sync();
            }
            0x30 if !matches!(low, 0x50 | 0x51) => {
                let result = match low {
                    1 | 0x23 => self.domains_request(id, low, &args),
                    0x10..=0x13 => self.images_request(id, low, &args),
                    0x20 => self.create_request(&args).map(|id| id.raw()),
                    0x22 => self.stacks_request(id, low, &args),
                    0x31 => self.tables_request(id, low, &args),
                    0x40..=0x44 => self
                        .grant_request(id, low, &args)
                        .map_err(|_| Status::Unavailable),
                    0x60 | 0x61 => self.banks_request(id, low, &args),
                    _ => return Ok(self.fault(id, 0, word.into(), 0)),
                };
                let values = match result {
                    Ok(handle) => [handle, Status::Success as u64],
                    Err(_) => [0, Status::Unavailable as u64],
                };
                self.commit(id, inputs, &values[2 - outputs..]);
            }
            0x30 if low == 0x50 => {
                let status = self
                    .resident_id(args[0])
                    .map_or(Status::Unavailable, |worker| {
                        self.contexts.accept_fault(0, worker)
                    });
                self.commit(id, inputs, &[status as u64]);
            }
            0x30 if low == 0x51 => {
                let repair = if self.repairs.get(&args[0]).is_some_and(|read| read.repaired)
                    || self.stack_repaired(args[0])
                {
                    Repair::Complete
                } else {
                    Repair::Pending
                };
                let status = match args[1] {
                    0 => {
                        self.contexts
                            .resolve_fault(0, args[0], Resolution::Retire, Repair::Pending)
                    }
                    1 => self
                        .contexts
                        .resolve_fault(0, args[0], Resolution::Retry, repair),
                    _ => Status::Unavailable,
                };
                if status == Status::Success {
                    self.repairs.remove(&args[0]);
                    self.clear_stack_repair(args[0]);
                }
                if self.contexts.fatal_reason(0).is_none() {
                    self.commit(id, inputs, &[status as u64]);
                }
                self.sync();
            }
            1 => match self.contexts.exchange_ie(0, args[0]) {
                Ok(old) => {
                    self.devices.exchange_ie(true, args[0]);
                    self.commit(id, 1, &[old as u64]);
                }
                Err(_) => return Ok(self.fault(id, 0, word.into(), 0)),
            },
            0x32 => {
                let e = self
                    .contexts
                    .event_read(0, EventField::try_from(low).unwrap());
                self.commit(id, 0, &[e.value, e.status as u64]);
            }
            3 | 0x31 => {
                let t = if selector == 3 {
                    self.resident_id(args[0])
                        .map(|target| self.contexts.switch(0, target))
                        .unwrap_or(Transition::Stayed(Status::Unavailable))
                } else {
                    match low {
                        0 => self.contexts.yield_now(0),
                        1 => self.contexts.exit(0),
                        2 => self.contexts.irq_return(0),
                        3 => self.contexts.irq_schedule(0),
                        4 => self.contexts.irq_retry(0),
                        _ => unreachable!(),
                    }
                };
                let status = match t {
                    Transition::Stayed(s) => s,
                    _ => Status::Success,
                };
                if !(matches!(t, Transition::Fatal(_)) || selector == 0x31 && low == 1) {
                    self.commit(id, inputs, &[status as u64]);
                }
                self.sync();
                return Ok(Step::Transition(t));
            }
            0x33 => {
                let owner = self.residents[&id].domain.raw();
                let bytes = 1 << (low & 3);
                let result = if low & 4 != 0 {
                    self.devices
                        .write(owner, args[0], args[1], bytes, args[2])
                        .map(|w| match w {
                            WriteOutcome::Continue => Some(vec![0]),
                            WriteOutcome::Stop(_) => None,
                        })
                } else {
                    self.devices
                        .read(owner, args[0], args[1], bytes)
                        .map(|v| Some(vec![v, 0]))
                };
                match result {
                    Ok(Some(values)) => self.commit(id, inputs, &values),
                    Ok(None) | Err(AccessError::Stopped) => return Ok(Step::Stopped),
                    Err(AccessError::Denied) => {
                        let values = if low & 4 != 0 { vec![1] } else { vec![0, 1] };
                        self.commit(id, inputs, &values);
                    }
                    Err(AccessError::Physical(reason)) => {
                        return Ok(self.fault(
                            id,
                            0x60,
                            0,
                            (if low & 4 != 0 { 2 } else { 1 })
                                | (u64::from(low & 3) << 3)
                                | (0x11 << 8)
                                | ((reason as u64) << 16),
                        ));
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(Step::Instruction { context: id, pc })
    }
}
