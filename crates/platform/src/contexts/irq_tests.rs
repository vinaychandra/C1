use super::*;
fn spec(n: u64) -> ContextSpec {
    ContextSpec::worker(n, n, n, 0)
}
fn setup() -> (Contexts, ContextId, ContextId, ContextId, ContextId) {
    let mut m = Contexts::new([0, 0]);
    let d = m.provision_domain([]).unwrap();
    let irq_d = m.provision_domain([]).unwrap();
    let sd = m.provision_domain([]).unwrap();
    let ie = Permission {
        power: Power::InterruptEnable,
        scope: Scope::Core(0),
    };
    let schedule = Permission {
        power: Power::Schedule,
        scope: Scope::Domain(d),
    };
    m.provision_authority(d, [ie], [ie]).unwrap();
    m.provision_authority(sd, [schedule], [schedule]).unwrap();
    let a = m.provision_context(d, spec(1)).unwrap();
    let irq = m
        .provision_context(irq_d, spec(2).with_role(Role::Irq(0)))
        .unwrap();
    let recovery = m
        .provision_context(irq_d, spec(3).with_role(Role::Recovery))
        .unwrap();
    let scheduler = m.provision_context(sd, spec(4)).unwrap();
    m.provision_route(Route::Irq(0), irq).unwrap();
    m.provision_route(Route::Fault(irq_d), recovery).unwrap();
    m.provision_route(Route::Scheduler(a), scheduler).unwrap();
    m.provision_route(Route::IrqScheduler(0), scheduler)
        .unwrap();
    m.bootstrap(0, a).unwrap();
    m.bootstrap(1, scheduler).unwrap();
    assert_eq!(m.exchange_ie(0, 7), Ok(false));
    (m, a, irq, recovery, scheduler)
}
#[test]
fn final_irq_schedule_falls_back_to_idle_and_enables_delivery() {
    let mut m = Contexts::new([0, 0]);
    let d = m.provision_domain([]).unwrap();
    let ie = Permission {
        power: Power::InterruptEnable,
        scope: Scope::Core(0),
    };
    m.provision_authority(d, [ie], [ie]).unwrap();
    let a = m.provision_context(d, spec(1)).unwrap();
    let s = m.provision_context(d, spec(2)).unwrap();
    let h = m
        .provision_context(d, spec(3).with_role(Role::Irq(0)))
        .unwrap();
    let idle = m
        .provision_context(d, spec(4).with_role(Role::Idle(0)))
        .unwrap();
    m.provision_route(Route::Irq(0), h).unwrap();
    m.provision_route(Route::IrqScheduler(0), s).unwrap();
    m.provision_route(Route::Idle(0), idle).unwrap();
    m.bootstrap(0, a).unwrap();
    m.bootstrap(1, s).unwrap();
    m.exchange_ie(0, 1).unwrap();
    m.request_irq(0, 0);
    assert_eq!(m.exchange_ie(0, 0), Ok(true));
    assert_eq!(m.masks(1), Some((false, false)));
    assert_eq!(
        m.irq_schedule(0),
        Transition::Transferred { from: h, to: idle }
    );
    assert_eq!(m.masks(0), Some((true, false)));
    assert_eq!(m.state(a), Some(State::Suspended));
}

#[test]
fn q5_q6_persistent_irq_source_zero_and_immediate_second_acceptance() {
    let (mut m, a, h, _, _) = setup();
    assert_eq!(
        m.request_irq(0, 0),
        Transition::Transferred { from: a, to: h }
    );
    assert_eq!(
        m.event_read(0, EventField::Cause),
        EventRead::success(1 << 63)
    );
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(0));
    assert_eq!(
        m.event_read(0, EventField::Worker),
        EventRead::unavailable()
    );
    assert_eq!(
        m.request_irq(0, 17),
        Transition::Stayed(Status::Unavailable)
    );
    // Device completion is independent; no completion/claim function is called by event_read.
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(0));
    assert_eq!(m.irq_return(0), Transition::Transferred { from: h, to: a });
    assert_eq!(m.masks(0), Some((true, false)));
    // No worker instruction occurs between these calls. The same IRQ context resumes.
    assert_eq!(
        m.request_irq(0, 17),
        Transition::Transferred { from: a, to: h }
    );
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(17));
    assert_eq!(m.irq_return(0), Transition::Transferred { from: h, to: a });
}
#[test]
fn q4_stale_exact_suspension_refuses_after_migration() {
    let (mut m, a, h, _, s) = setup();
    m.request_irq(0, 5);
    assert_eq!(m.switch(1, a), Transition::Transferred { from: s, to: a });
    assert_eq!(m.yield_now(1), Transition::Transferred { from: a, to: s });
    assert_eq!(m.irq_return(0), Transition::Stayed(Status::Unavailable));
    assert_eq!(m.masks(0), Some((true, true)));
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(5));
    assert_eq!(m.irq_schedule(0), Transition::Stayed(Status::Unavailable)); // scheduler running elsewhere
    assert_eq!(m.current(0), Some(h));
    assert_eq!(m.request_irq(0, 6), Transition::Stayed(Status::Unavailable));
}
#[test]
fn q1_irq_recovery_retries_original_without_ending_episode() {
    let (mut m, a, h, r, _) = setup();
    m.request_irq(0, 8);
    assert_eq!(
        m.raise_fault(0, Fault::physical(999, 0x101, true)),
        Transition::Transferred { from: h, to: r }
    );
    assert_eq!(m.event_read(0, EventField::Cause), EventRead::success(0x60));
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(0));
    assert_eq!(m.irq_retry(0), Transition::Stayed(Status::Unavailable));
    let event = m.event_read(0, EventField::Occurrence).value;
    assert_eq!(
        m.resolve_fault(0, event, Resolution::Retry, Repair::Complete),
        Status::Success
    );
    assert_eq!(m.irq_return(0), Transition::Stayed(Status::Unavailable));
    assert_eq!(m.irq_retry(0), Transition::Transferred { from: r, to: h });
    assert_eq!(m.masks(0), Some((true, true)));
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(8));
    assert_eq!(m.irq_return(0), Transition::Transferred { from: h, to: a });
}
#[test]
fn q1_fault_in_irq_recovery_stops_only_affected_core() {
    let (mut m, _, h, r, s) = setup();
    m.request_irq(0, 2);
    assert_eq!(
        m.raise_fault(0, Fault::physical(0, 0, true)),
        Transition::Transferred { from: h, to: r }
    );
    assert_eq!(
        m.raise_fault(0, Fault::language(2, 0, 0)),
        Transition::Fatal(0x0b)
    );
    assert_eq!(m.current(0), None);
    assert_eq!(m.current(1), Some(s));
    assert_eq!(m.state(h), Some(State::Terminated));
    assert_eq!(m.state(r), Some(State::Terminated));
    assert_eq!(m.request_irq(0, 3), Transition::Stayed(Status::Unavailable));
}
