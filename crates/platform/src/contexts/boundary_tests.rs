//! Exhaustion, containment, routing isolation, and admission-token boundary checks.

use super::*;
/// Use distinct tokens to isolate lifecycle checks from physical resource admission.
fn spec(n: u64) -> ContextSpec {
    ContextSpec::worker(n, n, n, 0)
}
/// Containment removes current execution and prevents subsequent IRQ acceptance.
#[test]
fn unsafe_preservation_failure_stops_issue_without_claiming_irq() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let a = m.provision_context(d, spec(1)).unwrap();
    m.bootstrap(0, a).unwrap();
    assert_eq!(
        m.contain(0, FatalReason::Preservation),
        Transition::Fatal(2)
    );
    assert_eq!(m.current(0), None);
    assert_eq!(m.fatal_reason(0), Some(2));
    assert_eq!(m.request_irq(0, 0), Transition::Stayed(Status::Unavailable));
}

/// Exhausted identities refuse allocation; exhausted suspension sequences stop issue before dispatch.
#[test]
fn exhaustion_never_wraps_identity_or_suspension() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let all = Permission {
        power: Power::Schedule,
        scope: Scope::AllDomains,
    };
    m.provision_authority(d, [all], [all]).unwrap();
    let a = m.provision_context(d, spec(1)).unwrap();
    let b = m.provision_context(d, spec(2)).unwrap();
    m.bootstrap(0, a).unwrap();
    m.next = u64::MAX;
    assert_eq!(m.approve_context(0, spec(3)), Err(Status::Unavailable));
    m.contexts.get_mut(&a).unwrap().suspension = u64::MAX;
    assert_eq!(m.switch(0, b), Transition::Fatal(2));
    assert_eq!(m.current(0), None);
    assert_eq!(m.state(b), Some(State::Suspended));
}

/// Releasing the last generation abandons the slot instead of reviving an old reference.
#[test]
fn exhausted_context_generation_never_wraps_back_to_a_stale_slot() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let release = Permission {
        power: Power::Release,
        scope: Scope::Domain(d),
    };
    m.provision_authority(d, [release], [release]).unwrap();
    let a = m.provision_context(d, spec(1)).unwrap();
    let slot = u64::from(u32::MAX);
    m.recycled.push(ContextId(u64::MAX));
    let last = m.provision_context(d, spec(2)).unwrap();
    assert_eq!(last.raw(), u64::MAX);
    m.bootstrap(0, a).unwrap();
    m.retire_context(last);
    assert_eq!(m.release_context(0, last), Status::Success);
    assert!(m.recycled.is_empty());
    m.next = slot + 1;
    assert_eq!(m.context_id(false), Err(Status::Unavailable));
    assert_eq!(m.next, slot + 1);
}

/// A live stack-token collision refuses publication without spending the owner's approval.
#[test]
fn creation_rejects_reused_live_stacks_without_consuming_approval() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let w = m.provision_context(d, spec(1)).unwrap();
    m.bootstrap(0, w).unwrap();
    let a = m.approve_context(0, spec(1)).unwrap();
    assert_eq!(m.create_context(0, a), Err(Status::Unavailable));
    assert!(m.approvals.contains_key(&a));
}
/// Rebinding recovery changes future delivery but preserves the old handler's accepted occurrence.
#[test]
fn replacement_handler_can_accept_pending_without_redirecting_current_event() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let permissions = [Permission {
        power: Power::Schedule,
        scope: Scope::Domain(d),
    }];
    m.provision_authority(d, permissions, permissions).unwrap();
    let w = m.provision_context(d, spec(1)).unwrap();
    let h = m
        .provision_context(d, spec(2).with_role(Role::Recovery))
        .unwrap();
    let replacement = m
        .provision_context(d, spec(3).with_role(Role::Recovery))
        .unwrap();
    let s = m.provision_context(d, spec(4)).unwrap();
    m.provision_route(Route::Fault(d), h).unwrap();
    m.provision_route(Route::Scheduler(h), s).unwrap();
    m.bootstrap(0, w).unwrap();
    m.raise_fault(0, Fault::physical(0, 0, true));
    let event = m.event_read(0, EventField::Occurrence).value;
    assert_eq!(
        m.bind_route(0, Route::Fault(d), Some(replacement)),
        Status::Success
    );
    assert_eq!(
        m.event_read(0, EventField::Occurrence),
        EventRead::success(event)
    );
    assert_eq!(
        m.resolve_fault(0, event, Resolution::Retry, Repair::Complete),
        Status::Success
    );
    m.raise_fault(0, Fault::language(2, 0, 0));
    assert_eq!(m.state(w), Some(State::Suspended)); // prior resolution stands
    assert_eq!(m.switch(0, w), Transition::Transferred { from: s, to: w });
    assert_eq!(
        m.raise_fault(0, Fault::language(2, 5, 0)),
        Transition::Transferred {
            from: w,
            to: replacement
        }
    );
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::success(5));
}
/// An unrelated actor cannot unregister recovery, bind an IRQ route, or inspect handler diagnostics.
#[test]
fn scope_checked_routes_cannot_be_stolen_by_scheduler() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let evil = m.provision_domain([]).unwrap();
    let h = m
        .provision_context(d, spec(1).with_role(Role::Recovery))
        .unwrap();
    let e = m.provision_context(evil, spec(2)).unwrap();
    m.provision_route(Route::Fault(d), h).unwrap();
    m.bootstrap(0, e).unwrap();
    assert_eq!(m.bind_route(0, Route::Fault(d), None), Status::Unavailable);
    assert_eq!(m.bind_route(0, Route::Irq(0), Some(e)), Status::Unavailable);
    assert_eq!(m.exchange_ie(0, 1), Err(Status::Unavailable));
    assert_eq!(m.event_read(0, EventField::Info0), EventRead::unavailable());
}
/// Scheduling power alone cannot activate busy, rearmed, IRQ-role, or feature-incompatible targets.
#[test]
fn rearmed_handlers_and_incompatible_contexts_are_not_switch_targets() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let permission = Permission {
        power: Power::Schedule,
        scope: Scope::Domain(d),
    };
    m.provision_authority(d, [permission], [permission])
        .unwrap();
    let w = m.provision_context(d, spec(1)).unwrap();
    let h = m
        .provision_context(d, spec(2).with_role(Role::Recovery))
        .unwrap();
    let i = m
        .provision_context(d, spec(3).with_role(Role::Irq(0)))
        .unwrap();
    let mut incompatible = spec(4);
    incompatible.features = 1;
    let x = m.provision_context(d, incompatible).unwrap();
    m.bootstrap(0, w).unwrap();
    for target in [w, h, i, x] {
        assert_eq!(m.switch(0, target), Transition::Stayed(Status::Unavailable));
    }
    assert_eq!(m.masks(0), Some((false, false)));
    assert_eq!(EventField::try_from(6), Err(()));
}
