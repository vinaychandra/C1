//! Exclusive fault ownership, delayed acceptance, and immutable retry classification.

use super::*;
/// Build distinct feature-free workers without modeling physical stack contents.
fn spec(n: u64) -> ContextSpec {
    ContextSpec::worker(n, n, n, 0)
}
/// Restrict a fixture scheduling grant to one domain lifetime.
fn p(power: Power, d: DomainId) -> Permission {
    Permission {
        power,
        scope: Scope::Domain(d),
    }
}
/// Start two workers sharing recovery, with an external scheduler able to resume either domain.
fn setup() -> (Contexts, ContextId, ContextId, ContextId, ContextId) {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let s = m.provision_domain([]).unwrap();
    let powers = [p(Power::Schedule, d), p(Power::Schedule, s)];
    m.provision_authority(s, powers, powers).unwrap();
    let a = m.provision_context(d, spec(1)).unwrap();
    let b = m.provision_context(d, spec(2)).unwrap();
    let h = m
        .provision_context(d, spec(3).with_role(Role::Recovery))
        .unwrap();
    let scheduler = m.provision_context(s, spec(4)).unwrap();
    m.provision_route(Route::Fault(d), h).unwrap();
    for c in [a, b, h] {
        m.provision_route(Route::Scheduler(c), scheduler).unwrap();
    }
    m.bootstrap(0, a).unwrap();
    (m, a, b, h, scheduler)
}
/// Preemption preserves accepted diagnostics while a second worker's occurrence waits independently.
#[test]
fn c6_handler_event_survives_preemption_and_delayed_acceptance() {
    let (mut m, a, b, h, s) = setup();
    assert_eq!(
        m.raise_fault(0, Fault::implementation(0x22, 11, 12, Some(99), true)),
        Transition::Transferred { from: a, to: h }
    );
    let first = m.event_read(0, EventField::Occurrence).value;
    assert_eq!(m.event_read(0, EventField::Cause), EventRead::success(0x22));
    assert_eq!(m.yield_now(0), Transition::Transferred { from: h, to: s });
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::unavailable());
    assert_eq!(m.switch(0, a), Transition::Stayed(Status::Unavailable));
    assert_eq!(m.switch(0, b), Transition::Transferred { from: s, to: b });
    assert_eq!(
        m.raise_fault(0, Fault::implementation(0x22, 21, 22, Some(100), true)),
        Transition::Transferred { from: b, to: s }
    );
    assert_eq!(m.switch(0, h), Transition::Transferred { from: s, to: h });
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(11));
    assert_eq!(
        m.event_read(0, EventField::Instance),
        EventRead::success(99)
    );
    assert_eq!(m.accept_fault(0, b), Status::Unavailable);
    assert_eq!(
        m.resolve_fault(0, first, Resolution::Retry, Repair::Pending),
        Status::Unavailable
    );
    assert_eq!(
        m.resolve_fault(0, first, Resolution::Retry, Repair::Complete),
        Status::Success
    );
    assert_eq!(m.current(0), Some(h));
    assert_eq!(m.state(a), Some(State::Suspended));
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::unavailable());
    assert_eq!(m.accept_fault(0, b), Status::Success);
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(21));
    assert_eq!(
        m.event_read(0, EventField::Instance),
        EventRead::success(100)
    );
    assert_eq!(
        m.resolve_fault(0, first, Resolution::Retire, Repair::Complete),
        Status::Unavailable
    );
}
/// Recovery failure retires its accepted worker, not unrelated deferred faults.
#[test]
fn c3_handler_fault_retires_accepted_worker_but_preserves_pending() {
    let (mut m, a, b, h, s) = setup();
    m.raise_fault(0, Fault::language(2, 0, 0));
    m.yield_now(0);
    m.switch(0, b);
    m.raise_fault(0, Fault::language(2, 7, 0));
    m.switch(0, h);
    assert_eq!(
        m.raise_fault(0, Fault::language(2, 0, 0)),
        Transition::Transferred { from: h, to: s }
    );
    assert_eq!(m.state(a), Some(State::Terminated));
    assert_eq!(m.state(h), Some(State::Terminated));
    assert_eq!(m.state(b), Some(State::Suspended));
    assert_eq!(m.switch(0, b), Transition::Stayed(Status::Unavailable));
}
/// Completed repair cannot override a fault's immutable nonretryable classification.
#[test]
fn language_hole_and_uncertain_physical_faults_never_retry() {
    for fault in [
        Fault::language(0x10, 123, 0),
        Fault::implementation(0x22, 4, 0, None, false),
        Fault::physical(999, 0x110002, false),
    ] {
        let (mut m, a, _, _, _) = setup();
        m.raise_fault(0, fault);
        let event = m.event_read(0, EventField::Occurrence).value;
        if m.event_read(0, EventField::Cause).value == 0x60 {
            assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(0));
        }
        assert_eq!(
            m.resolve_fault(0, event, Resolution::Retry, Repair::Complete),
            Status::Unavailable
        );
        assert_eq!(
            m.resolve_fault(0, event, Resolution::Retire, Repair::Complete),
            Status::Success
        );
        assert_eq!(m.state(a), Some(State::Terminated));
    }
}
