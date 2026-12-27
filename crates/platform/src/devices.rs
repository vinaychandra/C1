//! Single-core interrupts, device banks and reset validation for a trusted C1 adapter.
//!
//! Start with [`Devices::new`], provision bank access with [`Devices::assign_bank`],
//! and validate reset input with [`Devices::check_boot`] before executing code.
//! Host controls here are not guest operations or a context-dispatch API.
//!
//! Interrupt delivery has separate gates: a source must be enabled, pending and
//! not servicing; global IE must be set; and no accepted episode (IA) may be active.
//! The adapter also validates the protected route. [`Devices::claim_if`] offers
//! the highest-priority candidate, rotating ties only after the adapter commits
//! that route. A rejected route consumes neither the request nor the tie position.
//! [`Devices::wait_ready`] ignores IE, IA and route validity, but not source masks.
//!
//! For example, enable source 0 by writing bit 0 at controller offset `0x10008`
//! through an assigned bank, then call [`Devices::pend`] for source 0. With IE
//! clear, WAIT is ready but claim is blocked. After an authorized
//! [`Devices::exchange_ie`] sets IE, accepting the route claims source 0, clears
//! its latch and sets servicing and IA. [`Devices::complete`] releases servicing,
//! not IA: the captured event remains readable. Only a committed ordinary
//! dispatch via [`Devices::commit_ordinary_dispatch`] clears the episode and sets
//! IE again. An asserted level can then be claimed again; deassert the device
//! before completion when another delivery is unwanted.

#[path = "devices/banks.rs"]
mod banks;
pub use banks::{
    AccessError, Bank, BankRights, CONTROL_BASE, DefaultResetCause, Stop, TIMER_FREQUENCY_HZ,
    WriteOutcome,
};

#[path = "devices/boot.rs"]
pub mod boot;

#[cfg(test)]
#[path = "devices/boot_tests.rs"]
mod boot_tests;

/// Defaults and programmability of an external interrupt pin.
#[derive(Clone, Copy, Debug)]
pub struct SourceWiring {
    /// Reset trigger mode: true latches assertion edges, false senses a level.
    pub edge: bool,
    /// Reset polarity: true treats a low electrical input as asserted.
    pub active_low: bool,
    /// Whether software may change the trigger mode while disabled and idle.
    pub mode_programmable: bool,
    /// Whether software may change polarity while disabled and idle.
    pub polarity_programmable: bool,
}

impl Default for SourceWiring {
    /// Use a programmable active-high level input.
    fn default() -> Self {
        Self {
            edge: false,
            active_low: false,
            mode_programmable: true,
            polarity_programmable: true,
        }
    }
}

impl SourceWiring {
    /// Fixed active-high level wiring driven only by the timer comparator.
    const TIMER: Self = Self {
        edge: false,
        active_low: false,
        mode_programmable: false,
        polarity_programmable: false,
    };
}

/// Electrical state, software latch and service state for one interrupt source.
#[derive(Debug)]
struct Source {
    /// Immutable reset defaults and configuration capabilities.
    wiring: SourceWiring,
    /// Current edge-versus-level trigger selection.
    edge: bool,
    /// Current assertion polarity.
    active_low: bool,
    /// Last sampled electrical level, before polarity conversion.
    high: bool,
    /// Priority with unimplemented low bits forced to zero; larger wins.
    priority: u8,
    /// Per-source delivery and WAIT eligibility mask.
    enabled: bool,
    /// Coalesced software request or captured assertion edge.
    latched: bool,
    /// A claim is outstanding until explicit completion.
    servicing: bool,
}

impl Source {
    /// Restore wiring defaults with delivery disabled, preserving the supplied pin level.
    fn new(wiring: SourceWiring, high: bool) -> Self {
        Self {
            wiring,
            edge: wiring.edge,
            active_low: wiring.active_low,
            high,
            priority: 0,
            enabled: false,
            latched: false,
            servicing: false,
        }
    }

    /// Interpret the sampled pin using the current polarity.
    fn asserted(&self) -> bool {
        self.high != self.active_low
    }

    /// Combine the latch with an asserted level, suppressing the latter during service.
    fn pending(&self) -> bool {
        self.latched || (!self.edge && !self.servicing && self.asserted())
    }

    /// Apply source masking and service exclusion without consulting core delivery gates.
    fn eligible(&self) -> bool {
        self.enabled && !self.servicing && self.pending()
    }

    /// Sample the pin and coalesce assertion edges, including edges during service.
    fn set_input(&mut self, high: bool) {
        let was_asserted = self.asserted();
        self.high = high;
        self.latched |= self.edge && !was_asserted && self.asserted();
    }

    /// Pack priority, trigger, polarity and programmability into the configuration word.
    fn config(&self) -> u32 {
        u32::from(self.priority)
            | (u32::from(self.edge) << 8)
            | (u32::from(self.active_low) << 9)
            | (u32::from(self.wiring.mode_programmable) << 10)
            | (u32::from(self.wiring.polarity_programmable) << 11)
    }

    /// Reject live trigger changes atomically; otherwise retain pending work and mask priority.
    fn configure(&mut self, value: u32, priority_bits: u8) -> bool {
        let edge = if self.wiring.mode_programmable {
            value & 0x100 != 0
        } else {
            self.edge
        };
        let low = if self.wiring.polarity_programmable {
            value & 0x200 != 0
        } else {
            self.active_low
        };
        if (edge, low) != (self.edge, self.active_low) {
            if self.enabled || self.servicing {
                return false;
            }
            self.latched = self.pending();
            self.edge = edge;
            self.active_low = low;
        }
        self.priority = (value as u8) & (u8::MAX << (8 - priority_bits));
        true
    }
}

/// Physical access fault reason, after authorization. A timeout may follow a register effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PhysicalReason {
    /// No implemented register exists at the authorized offset.
    Unmapped = 0x01,
    /// Write confirmation was lost, so an effect cannot be ruled out.
    Timeout = 0x04,
    /// Access size does not match the bank's register width.
    UnsupportedWidth = 0x05,
    /// Access is not naturally aligned to its register width.
    UnsupportedAlignment = 0x06,
    /// The register does not support the requested read or write direction.
    UnsupportedOperation = 0x07,
}

/// Bank-relative byte offset of the first 16-byte source register group.
const SOURCE_BASE: u64 = 0x10000;

/// Source arbitration and register state, independent of core IE and IA.
#[derive(Debug)]
struct Controller {
    /// Dense source-ID table, including the timer source.
    sources: Vec<Source>,
    /// Number of implemented high priority bits, from one through eight.
    priority_bits: u8,
    /// Separate cursors prevent higher-priority traffic from biasing lower-priority ties.
    next: [usize; 256],
    /// Sticky invalid-ID, duplicate-completion and forbidden-configuration bits.
    errors: u32,
}

impl Controller {
    /// Largest valid source ID in the nonempty source table.
    fn max_id(&self) -> u32 {
        (self.sources.len() - 1) as u32
    }

    /// Select highest priority, breaking ties from that priority's rotation cursor.
    fn candidate(&self) -> Option<usize> {
        let n = self.sources.len();
        self.sources
            .iter()
            .enumerate()
            .filter(|(_, s)| s.eligible())
            .max_by_key(|&(id, s)| {
                let start = self.next[s.priority as usize];
                let distance = if id >= start {
                    id - start
                } else {
                    n - (start - id)
                };
                (s.priority, std::cmp::Reverse(distance))
            })
            .map(|(id, _)| id)
    }

    /// Consume the chosen latch, begin service and rotate only its priority class.
    fn commit(&mut self, id: usize) {
        let n = self.sources.len();
        let s = &mut self.sources[id];
        s.latched = false;
        s.servicing = true;
        self.next[s.priority as usize] = (id + 1) % n;
    }

    /// Release service or record a sticky error; captured core events are untouched.
    fn complete(&mut self, id: u32) -> bool {
        let Some(s) = self.sources.get_mut(id as usize) else {
            self.errors |= 1;
            return false;
        };
        if !s.servicing {
            self.errors |= 2;
            return false;
        }
        s.servicing = false;
        true
    }

    /// Decode a bank-relative byte offset into a source ID and register-group offset.
    fn source_register(&self, offset: u64) -> Result<(usize, u64), PhysicalReason> {
        let rel = offset
            .checked_sub(SOURCE_BASE)
            .ok_or(PhysicalReason::Unmapped)?;
        let id = usize::try_from(rel / 16).map_err(|_| PhysicalReason::Unmapped)?;
        if id >= self.sources.len() {
            return Err(PhysicalReason::Unmapped);
        }
        Ok((id, rel % 16))
    }

    /// Read discovery, errors or source status without consuming pending work.
    fn read(&self, offset: u64) -> Result<u32, PhysicalReason> {
        match offset {
            0 => Ok(self.max_id()),
            4 => Ok(u32::from(self.priority_bits)),
            8 => Err(PhysicalReason::UnsupportedOperation),
            12 => Ok(self.errors),
            _ => {
                let (id, reg) = self.source_register(offset)?;
                let s = &self.sources[id];
                match reg {
                    0 => Ok(s.config()),
                    4 => Ok(u32::from(s.enabled)
                        | (u32::from(s.pending()) << 1)
                        | (u32::from(s.servicing) << 2)),
                    8 | 12 => Err(PhysicalReason::UnsupportedOperation),
                    _ => Err(PhysicalReason::Unmapped),
                }
            }
        }
    }

    /// Apply completion, write-one error clearing, configuration or source set/clear masks.
    fn write(&mut self, offset: u64, value: u32) -> Result<(), PhysicalReason> {
        match offset {
            0 | 4 => return Err(PhysicalReason::UnsupportedOperation),
            8 => {
                self.complete(value);
            }
            12 => self.errors &= !value,
            _ => {
                let (id, reg) = self.source_register(offset)?;
                let s = &mut self.sources[id];
                match reg {
                    0 => {
                        if !s.configure(value, self.priority_bits) {
                            self.errors |= 4;
                        }
                    }
                    4 => return Err(PhysicalReason::UnsupportedOperation),
                    8 | 12 => {
                        let set = reg == 8;
                        if value & 1 != 0 {
                            s.enabled = set;
                        }
                        if value & 2 != 0 {
                            s.latched = set;
                        }
                    }
                    _ => return Err(PhysicalReason::Unmapped),
                }
            }
        }
        Ok(())
    }
}

/// Captured IRQ event, independent of further requests, completion or reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IrqEvent(/** Source ID captured at accepted delivery. */ u32);

impl IrqEvent {
    /// Architectural IRQ cause word, with only the interrupt bit set.
    pub const fn cause(self) -> u64 {
        1 << 63
    }
    /// Captured source ID, zero-extended to an architectural word.
    pub const fn info0(self) -> u64 {
        self.0 as u64
    }
    /// Reserved second event-information word, always zero.
    pub const fn info1(self) -> u64 {
        0
    }
    /// Source ID to use for explicit controller completion.
    pub const fn source(self) -> u32 {
        self.0
    }
}

/// Trusted single-core platform adapter. Do not expose host controls as guest operations.
#[derive(Debug)]
pub struct Devices {
    /// Source-level masks, pending state and arbitration.
    controller: Controller,
    /// Source ID exclusively driven by the built-in timer.
    timer_source: u32,
    /// Global interrupt delivery enable, independent of source enables.
    ie: bool,
    /// Accepted event retained until committed ordinary dispatch; its presence is IA.
    episode: Option<IrqEvent>,
    /// Authorized bank assignments, timer registers and reset/stop state.
    banks: banks::Banks,
}

impl Devices {
    /// Create disabled sources with three priority bits and a fixed timer pin.
    /// Return `None` for an invalid timer ID or failure to reserve the source table.
    pub fn new(source_count: u32, timer_source: u32) -> Option<Self> {
        if timer_source >= source_count {
            return None;
        }
        let mut sources = Vec::new();
        sources.try_reserve_exact(source_count as usize).ok()?;
        sources.resize_with(source_count as usize, || {
            Source::new(SourceWiring::default(), false)
        });
        Self::from_sources(sources, timer_source, 3)
    }

    /// One wiring description per source. The timer pin is always fixed active-high level.
    pub fn with_wiring(
        wiring: &[SourceWiring],
        timer_source: u32,
        priority_bits: u8,
    ) -> Option<Self> {
        if !(1..=8).contains(&priority_bits)
            || u32::try_from(wiring.len().checked_sub(1)?).is_err()
            || timer_source as usize >= wiring.len()
        {
            return None;
        }
        let sources = wiring.iter().map(|&w| Source::new(w, false)).collect();
        Self::from_sources(sources, timer_source, priority_bits)
    }

    /// Install fixed timer wiring and cold bank state after source-layout validation.
    fn from_sources(
        mut sources: Vec<Source>,
        timer_source: u32,
        priority_bits: u8,
    ) -> Option<Self> {
        sources[timer_source as usize] = Source::new(SourceWiring::TIMER, false);
        Some(Self {
            controller: Controller {
                sources,
                priority_bits,
                next: [0; 256],
                errors: 0,
            },
            timer_source,
            ie: false,
            episode: None,
            banks: banks::Banks::default(),
        })
    }

    /// Latch an external request (e.g. an IPI). Invalid IDs are inert.
    pub fn pend(&mut self, source: u32) -> bool {
        let Some(s) = self.controller.sources.get_mut(source as usize) else {
            return false;
        };
        s.latched = true;
        true
    }

    /// Sample an external electrical input; the timer pin cannot be driven by callers.
    pub fn set_input(&mut self, source: u32, high: bool) -> bool {
        if source == self.timer_source {
            return false;
        }
        let Some(s) = self.controller.sources.get_mut(source as usize) else {
            return false;
        };
        s.set_input(high);
        true
    }

    /// Complete a source-ID request; invalid requests set sticky controller errors.
    pub fn complete(&mut self, source: u32) -> bool {
        self.stop().is_none() && self.controller.complete(source)
    }

    /// Current global delivery enable; source masks are independent.
    pub fn ie(&self) -> bool {
        self.ie
    }
    /// Whether an accepted IRQ episode still owns the captured event.
    pub fn ia(&self) -> bool {
        self.episode.is_some()
    }

    /// Replace IE with `value != 0` and return its old bit, only if authorized and running.
    pub fn exchange_ie(&mut self, authorized: bool, value: u64) -> Option<u64> {
        (authorized && self.stop().is_none())
            .then(|| u64::from(std::mem::replace(&mut self.ie, value != 0)))
    }

    /// WAIT eligibility ignores IE, IA and route validity; this model never parks a host thread.
    pub fn wait_ready(&self) -> bool {
        self.controller.sources.iter().any(Source::eligible)
    }

    /// Call only at a delivery boundary, after checking the protected route and retiring older work.
    pub fn claim(&mut self, route_valid: bool) -> Option<IrqEvent> {
        self.claim_if(|_| route_valid)
    }

    /// Offer the highest eligible source to a trusted context adapter. The callback must commit
    /// the protected IRQ transfer before returning true. Refusal leaves arbitration and IA intact.
    pub fn claim_if(&mut self, accept: impl FnOnce(IrqEvent) -> bool) -> Option<IrqEvent> {
        if !self.ie || self.ia() || self.stop().is_some() {
            return None;
        }
        let id = self.controller.candidate()?;
        let event = IrqEvent(id as u32);
        if !accept(event) {
            return None;
        }
        self.controller.commit(id);
        self.episode = Some(event);
        Some(event)
    }

    /// Non-consuming event read. The adapter verifies the current context is the episode handler.
    pub fn irq_event(&self, authorized_handler: bool) -> Option<IrqEvent> {
        if authorized_handler && self.stop().is_none() {
            self.episode
        } else {
            None
        }
    }

    /// Call only after committing a checked ordinary handoff, never on refusal or internal retry.
    /// The adapter must call `claim` again before fetching the selected worker's first word.
    pub fn commit_ordinary_dispatch(&mut self) {
        if self.stop().is_some() {
            return;
        }
        self.episode = None;
        self.ie = true;
    }
}

#[cfg(test)]
#[path = "devices/bank_tests.rs"]
mod bank_tests;

/// Interrupt episode lifetime, arbitration fairness and coalescing regressions.
#[cfg(test)]
mod irq_tests {
    use super::*;

    /// Completion releases a source, while only committed dispatch releases the captured event.
    #[test]
    fn back_to_back_claims_keep_the_current_event_until_committed_dispatch() {
        let mut d = Devices::new(3, 2).unwrap();
        d.controller.write(0x10008, 1).unwrap();
        d.controller.write(0x10018, 1).unwrap();
        assert!(d.pend(0));
        assert_eq!(d.claim(true), None); // IE clear
        assert_eq!(d.exchange_ie(false, 1), None);
        assert_eq!(d.exchange_ie(true, 9), Some(0));
        assert_eq!(d.claim(false), None); // no valid protected route
        let first = d.claim(true).unwrap();
        assert_eq!(
            (first.cause(), first.info0(), first.info1()),
            (1 << 63, 0, 0)
        );
        assert!(d.pend(1));
        assert!(d.complete(0));
        assert_eq!(d.claim(true), None); // refusal / internal recovery does not commit dispatch
        assert_eq!(d.irq_event(true), Some(first));
        assert_eq!(d.irq_event(false), None);
        d.commit_ordinary_dispatch();
        assert_eq!(d.irq_event(true), None);
        assert_eq!(d.claim(true).unwrap().info0(), 1);
        d.commit_ordinary_dispatch();
        assert!(d.pend(1));
        assert_eq!(d.claim(true), None); // dispatch did not complete source 1
        assert!(d.complete(1));
        assert_eq!(d.claim(true).unwrap().info0(), 1);
    }

    /// A rejected protected route leaves the same source first in line for retry.
    #[test]
    fn rejected_route_acceptance_preserves_pending_and_tie_rotation() {
        let mut d = Devices::new(3, 2).unwrap();
        for offset in [0x10008, 0x10018] {
            d.controller.write(offset, 3).unwrap();
        }
        d.commit_ordinary_dispatch();
        assert_eq!(
            d.claim_if(|event| {
                assert_eq!(event.source(), 0);
                false
            }),
            None
        );
        assert!(!d.ia());
        assert_eq!(d.controller.read(0x10004), Ok(3));
        assert_eq!(d.claim_if(|_| true).unwrap().source(), 0);
    }

    /// High-priority interruptions do not reset fairness among lower-priority peers.
    #[test]
    fn priorities_rotate_independently_of_higher_priority_traffic() {
        let mut d = Devices::new(4, 3).unwrap();
        for id in 0..3 {
            d.controller.write(0x10008 + 16 * id, 3).unwrap();
        }
        d.controller.write(0x10020, 0xff).unwrap();
        assert_eq!(d.controller.read(0x10020).unwrap() & 255, 0xe0);
        d.commit_ordinary_dispatch();
        for id in [2, 0, 2, 1, 0] {
            let event = d.claim(true).unwrap();
            assert_eq!(event.info0(), id as u64);
            assert!(d.complete(id));
            d.commit_ordinary_dispatch();
            if id == 0 && d.controller.read(0x10014).unwrap() & 2 != 0 {
                assert!(d.pend(2));
                assert!(d.pend(0));
            }
        }
    }

    /// Service-time edges survive as one request, and invalid writes leave sticky diagnostics.
    #[test]
    fn edges_coalesce_during_service_and_invalid_completion_is_sticky() {
        let mut d = Devices::new(2, 1).unwrap();
        d.controller.write(0x10000, 0x100).unwrap();
        d.controller.write(0x10008, 1).unwrap();
        assert!(d.set_input(0, true));
        assert!(d.wait_ready()); // IE-independent and non-consuming
        d.commit_ordinary_dispatch();
        assert_eq!(d.claim(true).unwrap().info0(), 0);
        for high in [false, true, false, true] {
            assert!(d.set_input(0, high));
        }
        assert_eq!(d.controller.read(0x10004), Ok(7));
        d.controller.write(0x10000, 0xe0).unwrap(); // illegal trigger change rejects whole write
        assert_eq!(d.controller.read(0x10000).unwrap() & 0x3ff, 0x100);
        assert!(!d.complete(9));
        assert!(d.complete(0));
        assert!(!d.complete(0));
        assert_eq!(d.controller.read(12), Ok(7));
        d.controller.write(12, 5).unwrap();
        assert_eq!(d.controller.read(12), Ok(2));
        d.commit_ordinary_dispatch();
        assert_eq!(d.claim(true).unwrap().info0(), 0);
        assert!(d.complete(0));
        assert!(!d.wait_ready());
    }
}
