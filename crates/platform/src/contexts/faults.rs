//! Pending fault occurrences, handler-local diagnostics, and checked disposition.
//!
//! [`Contexts::raise_fault`] records a trusted CPU report and routes it to recovery
//! or leaves it pending. [`Contexts::accept_fault`] claims deferred work;
//! [`Contexts::resolve_fault`] consumes the exact occurrence without dispatching.
//! A retry needs both immutable restart classification and trusted repair evidence.

use super::*;

/// A CPU/resource-subsystem report, not guest-provided restart authorization.
#[derive(Clone, Debug)]
pub struct Fault {
    /// Synchronous architectural cause code supplied by the trusted adapter.
    cause: u16,
    /// Cause-specific diagnostic word, redacted for physical faults.
    info0: u64,
    /// Cause-specific diagnostic flags or payload.
    info1: u64,
    /// Original linear instance identity, present only for applicable causes.
    instance: Option<u64>,
    /// Immutable classification permitting retry after completed repair.
    retryable: bool,
}
impl Fault {
    /// Capture a nonretryable language outcome; the CPU must validate the cause first.
    pub fn language(cause: u16, info0: u64, info1: u64) -> Self {
        Self {
            cause,
            info0: if cause == 0x60 { 0 } else { info0 },
            info1,
            instance: None,
            retryable: false,
        }
    }
    /// Capture a trusted implementation fault, restricting safe restart to supported causes.
    /// Linear instance identity is retained only for linear-memory cause codes.
    pub fn implementation(
        cause: u16,
        info0: u64,
        info1: u64,
        instance: Option<u64>,
        safe_restart: bool,
    ) -> Self {
        // No language outcome, revocation, or malformed stack can become restartable.
        let retryable = safe_restart && matches!(cause, 0x22 | 0x30 | 0x60);
        Self {
            cause,
            info0: if cause == 0x60 { 0 } else { info0 },
            info1,
            instance: instance.filter(|_| matches!(cause, 0x20..=0x24)),
            retryable,
        }
    }
    /// Redact the physical address and normalize INFO_1 bit 6 to trusted restart evidence.
    pub fn physical(_address: u64, info1: u64, safe_restart: bool) -> Self {
        Self::implementation(
            0x60,
            0,
            (info1 & !(1 << 6)) | (u64::from(safe_restart) << 6),
            None,
            safe_restart,
        )
    }
}
/// Encoded selector for non-consuming, current-handler event inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventField {
    /// Synchronous cause code or the asynchronous IRQ marker.
    Cause,
    /// First diagnostic word, or the captured IRQ source.
    Info0,
    /// Second diagnostic word; zero for IRQ events.
    Info1,
    /// Exact synchronous occurrence identity used for disposition.
    Occurrence,
    /// Original faulting context lifetime, unavailable for IRQ events.
    Worker,
    /// Original linear instance identity when the cause supports one.
    Instance,
}
impl TryFrom<u16> for EventField {
    /// Unknown selector; the CPU adapter maps this to illegal instruction.
    type Error = ();
    /// Decode selectors zero through five without accessing an event or operand.
    fn try_from(value: u16) -> Result<Self, ()> {
        Ok(match value {
            0 => Self::Cause,
            1 => Self::Info0,
            2 => Self::Info1,
            3 => Self::Occurrence,
            4 => Self::Worker,
            5 => Self::Instance,
            _ => return Err(()),
        })
    }
}
/// Diagnostic value paired with status so valid zero differs from absent data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventRead {
    /// Selected scalar, or zero when unavailable.
    pub value: u64,
    /// Whether the selected field was available to this handler.
    pub status: Status,
}
impl EventRead {
    /// Preserve a valid diagnostic value, including zero.
    pub fn success(value: u64) -> Self {
        Self {
            value,
            status: Status::Success,
        }
    }
    /// Return an absent field without leaking a previous event's value.
    pub fn unavailable() -> Self {
        Self {
            value: 0,
            status: Status::Unavailable,
        }
    }
}
/// Recovery disposition requested for one accepted synchronous occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Irreversibly terminate the faulting context.
    Retire,
    /// Unblock the preserved operation after classification and repair checks.
    Retry,
}
/// Trusted completed-repair evidence, never a guest boolean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repair {
    /// Repair is incomplete, so retry must refuse.
    Pending,
    /// The trusted resource adapter completed the required repair.
    Complete,
}
/// One synchronous occurrence with optional exclusive recovery ownership.
pub(super) struct PendingFault {
    /// Original context blocked by this occurrence.
    pub worker: ContextId,
    /// Recovery handler that accepted the event, if any.
    pub handler: Option<ContextId>,
    /// Immutable diagnostics and restart classification.
    fault: Fault,
}

impl Contexts {
    /// Associate trusted bus repair evidence even if delivery to recovery is deferred.
    pub(crate) fn pending_occurrence(&self, worker: ContextId) -> Option<u64> {
        self.contexts.get(&worker)?.pending
    }

    /// Read only the current handler's event without consuming or claiming anything.
    /// IRQ handlers expose cause and info words, not synchronous occurrence identities.
    pub fn event_read(&self, core: usize, field: EventField) -> EventRead {
        if self.actor(core).is_none() {
            return EventRead::unavailable();
        }
        let h = self.current(core).unwrap();
        if let Some(e) = &self.cores[core].episode
            && e.handler == h
        {
            return match field {
                EventField::Cause => EventRead::success(1 << 63),
                EventField::Info0 => EventRead::success(u64::from(e.source)),
                EventField::Info1 => EventRead::success(0),
                _ => EventRead::unavailable(),
            };
        }
        let Some(event) = self.contexts[&h].accepted else {
            return EventRead::unavailable();
        };
        let Some(f) = self.faults.get(&event) else {
            return EventRead::unavailable();
        };
        if f.handler != Some(h) {
            return EventRead::unavailable();
        }
        match field {
            EventField::Cause => EventRead::success(u64::from(f.fault.cause)),
            EventField::Info0 => EventRead::success(f.fault.info0),
            EventField::Info1 => EventRead::success(f.fault.info1),
            EventField::Occurrence => EventRead::success(event),
            EventField::Worker => EventRead::success(f.worker.raw()),
            EventField::Instance => f
                .fault
                .instance
                .map(EventRead::success)
                .unwrap_or_else(EventRead::unavailable),
        }
    }
    /// Bind a prevalidated pending event and handler in both directions.
    fn associate(&mut self, event: u64, handler: ContextId) {
        self.faults.get_mut(&event).unwrap().handler = Some(handler);
        self.contexts.get_mut(&handler).unwrap().accepted = Some(event);
    }
    /// Let the currently registered recovery handler accept one deferred same-domain fault.
    /// An already occupied handler or accepted occurrence is left unchanged.
    pub fn accept_fault(&mut self, core: usize, worker: ContextId) -> Status {
        self.boot = false;
        let Some(domain) = self.actor(core) else {
            return Status::Unavailable;
        };
        let h = self.current(core).unwrap();
        if self.contexts[&h].spec.role != Role::Recovery
            || self.contexts[&h].accepted.is_some()
            || self.routes.get(&Route::Fault(domain)) != Some(&h)
        {
            return Status::Unavailable;
        }
        let Some(w) = self.contexts.get(&worker) else {
            return Status::Unavailable;
        };
        if w.domain != domain || w.state != State::Suspended {
            return Status::Unavailable;
        }
        let Some(event) = w.pending else {
            return Status::Unavailable;
        };
        if self.faults[&event].handler.is_some() {
            return Status::Unavailable;
        }
        self.associate(event, h);
        Status::Success
    }
    /// Consume the current handler's exact occurrence by retiring or unblocking its worker.
    /// Retry requires completed trusted repair; losing an IRQ handler contains the core.
    pub fn resolve_fault(
        &mut self,
        core: usize,
        event: u64,
        resolution: Resolution,
        repair: Repair,
    ) -> Status {
        self.boot = false;
        if self.actor(core).is_none() {
            return Status::Unavailable;
        }
        let h = self.current(core).unwrap();
        if self.contexts[&h].accepted != Some(event) {
            return Status::Unavailable;
        }
        let Some(f) = self.faults.get(&event) else {
            return Status::Unavailable;
        };
        if f.handler != Some(h)
            || (resolution == Resolution::Retry
                && (!f.fault.retryable || repair != Repair::Complete))
        {
            return Status::Unavailable;
        }
        let w = f.worker;
        if let Some(e) = self.cores[core].episode.as_mut()
            && e.handler == w
            && resolution == Resolution::Retry
        {
            e.recovery = Some(h);
            e.retry_approved = true;
        }
        self.contexts.get_mut(&h).unwrap().accepted = None;
        self.contexts.get_mut(&w).unwrap().pending = None;
        self.faults.remove(&event);
        if resolution == Resolution::Retire {
            self.retire_context(w);
        }
        if resolution == Resolution::Retire
            && self.cores[core]
                .episode
                .as_ref()
                .is_some_and(|e| e.handler == w)
        {
            self.fatal(core, 0x0b);
        }
        Status::Success
    }
    /// Deliver a trusted synchronous fault, defer it behind busy recovery, or retire the worker.
    /// The CPU must already have preserved the faulting PC and all committed effects.
    pub fn raise_fault(&mut self, core: usize, fault: Fault) -> Transition {
        self.boot = false;
        let Some(domain) = self.actor(core) else {
            return self.fatal(core, 1);
        };
        let from = self.current(core).unwrap();
        if self.contexts[&from].spec.role == Role::Recovery {
            self.retire_context(from);
            return if self.cores[core].ia {
                self.fatal(core, 0x0b)
            } else {
                self.retirement_destination(core, from)
            };
        }
        let handler = self.routes.get(&Route::Fault(domain)).copied().filter(|h| {
            self.contexts
                .get(h)
                .is_some_and(|h| h.state != State::Terminated)
        });
        let Some(h) = handler else {
            self.retire_context(from);
            return if self.cores[core].ia {
                self.fatal(core, 0x0b)
            } else {
                self.retirement_destination(core, from)
            };
        };
        let Ok(event) = self.id() else {
            return self.fatal(core, 2);
        };
        self.faults.insert(
            event,
            PendingFault {
                worker: from,
                handler: None,
                fault,
            },
        );
        self.contexts.get_mut(&from).unwrap().pending = Some(event);
        if self.eligible(core, h) && self.contexts[&h].accepted.is_none() {
            if let Some(e) = self.cores[core].episode.as_mut() {
                e.recovery = Some(h);
                e.retry_approved = false;
            }
            self.associate(event, h);
            self.transfer(core, h)
        } else if self.cores[core].ia {
            self.fatal(core, 0x0b)
        } else {
            let w = self.contexts.get_mut(&from).unwrap();
            let Some(next) = w.suspension.checked_add(1) else {
                return self.fatal(core, 2);
            };
            w.suspension = next;
            w.state = State::Suspended;
            self.retirement_destination(core, from)
        }
    }
}
