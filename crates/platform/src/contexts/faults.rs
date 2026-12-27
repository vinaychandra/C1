use super::*;

/// A CPU/resource-subsystem report, not guest-provided restart authorization.
#[derive(Clone, Debug)]
pub struct Fault {
    cause: u16,
    info0: u64,
    info1: u64,
    instance: Option<u64>,
    retryable: bool,
}
impl Fault {
    pub fn language(cause: u16, info0: u64, info1: u64) -> Self {
        Self {
            cause,
            info0: if cause == 0x60 { 0 } else { info0 },
            info1,
            instance: None,
            retryable: false,
        }
    }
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventField {
    Cause,
    Info0,
    Info1,
    Occurrence,
    Worker,
    Instance,
}
impl TryFrom<u16> for EventField {
    type Error = ();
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventRead {
    pub value: u64,
    pub status: Status,
}
impl EventRead {
    pub fn success(value: u64) -> Self {
        Self {
            value,
            status: Status::Success,
        }
    }
    pub fn unavailable() -> Self {
        Self {
            value: 0,
            status: Status::Unavailable,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Retire,
    Retry,
}
/// Trusted completed-repair evidence, never a guest boolean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repair {
    Pending,
    Complete,
}
pub(super) struct PendingFault {
    pub worker: ContextId,
    pub handler: Option<ContextId>,
    fault: Fault,
}

impl Contexts {
    /// Associate trusted bus repair evidence even if delivery to recovery is deferred.
    pub(crate) fn pending_occurrence(&self, worker: ContextId) -> Option<u64> {
        self.contexts.get(&worker)?.pending
    }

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
    fn associate(&mut self, event: u64, handler: ContextId) {
        self.faults.get_mut(&event).unwrap().handler = Some(handler);
        self.contexts.get_mut(&handler).unwrap().accepted = Some(event);
    }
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
    /// CPU has already preserved the faulting PC and all committed effects.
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
