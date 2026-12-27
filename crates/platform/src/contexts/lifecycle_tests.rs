//! Retirement destinations, released lifetimes, and withdrawal-gated domain teardown.

use super::*;
/// Build a feature-free worker with distinct nonzero admission tokens.
fn spec(n: u64) -> ContextSpec {
    ContextSpec::worker(n, n, n, 0)
}
/// Bind fixture lifecycle authority to one exact domain.
fn p(power: Power, d: DomainId) -> Permission {
    Permission {
        power,
        scope: Scope::Domain(d),
    }
}

/// Retirement selects scheduler then idle, while explicit release prevents stale identity reuse.
#[test]
fn c2_c4_yield_exit_idle_fatal_and_released_identity() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let s = m.provision_domain([]).unwrap();
    m.provision_authority(
        s,
        [p(Power::Schedule, d), p(Power::Release, d)],
        [p(Power::Schedule, d), p(Power::Release, d)],
    )
    .unwrap();
    let worker = m.provision_context(d, spec(1)).unwrap();
    let scheduler = m.provision_context(s, spec(2)).unwrap();
    let idle = m
        .provision_context(s, spec(3).with_role(Role::Idle(0)))
        .unwrap();
    m.provision_route(Route::Scheduler(worker), scheduler)
        .unwrap();
    m.provision_route(Route::Idle(0), idle).unwrap();
    m.bootstrap(0, worker).unwrap();
    assert_eq!(
        m.yield_now(0),
        Transition::Transferred {
            from: worker,
            to: scheduler
        }
    );
    assert_eq!(
        m.switch(0, worker),
        Transition::Transferred {
            from: scheduler,
            to: worker
        }
    );
    // Stack depth is external; exit never consults it or creates a successor.
    assert_eq!(
        m.exit(0),
        Transition::Transferred {
            from: worker,
            to: scheduler
        }
    );
    assert_eq!(m.state(worker), Some(State::Terminated));
    assert_eq!(m.masks(0), Some((true, false)));
    assert_eq!(m.switch(0, worker), Transition::Stayed(Status::Terminated));
    assert_eq!(m.release_context(0, worker), Status::Success);
    assert_eq!(m.switch(0, worker), Transition::Stayed(Status::Unavailable));
    let approval = m.approve_context(0, spec(4)).unwrap();
    let replacement = m.create_context(0, approval).unwrap();
    assert_ne!(replacement, worker);
    assert_eq!(
        m.exit(0),
        Transition::Transferred {
            from: scheduler,
            to: idle
        }
    );
}

/// A worker cannot resume after EXIT even when no mandatory destination is available.
#[test]
fn c2_exit_without_destination_is_fatal_not_refusal() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let w = m.provision_context(d, spec(1)).unwrap();
    m.bootstrap(0, w).unwrap();
    assert_eq!(m.exit(0), Transition::Fatal(0x0c));
    assert_eq!(m.state(w), Some(State::Terminated));
    assert_eq!(m.current(0), None);
    assert_eq!(m.switch(0, w), Transition::Stayed(Status::Unavailable));
}

/// Pending withdrawal leaves workers intact; completed withdrawal permits authorized retirement.
#[test]
fn domain_retirement_requires_current_scope_and_completed_withdrawal() {
    let mut m = Contexts::new([0]);
    let a = m.provision_domain([]).unwrap();
    let b = m.provision_domain([]).unwrap();
    let power = p(Power::Terminate, b);
    m.provision_authority(a, [power], [power]).unwrap();
    let manager = m.provision_context(a, spec(1)).unwrap();
    let worker = m.provision_context(b, spec(2)).unwrap();
    m.bootstrap(0, manager).unwrap();
    assert_eq!(
        m.retire_domain(0, b, Withdrawal::Pending),
        Status::Unavailable
    );
    assert_eq!(m.state(worker), Some(State::Suspended));
    assert_eq!(m.retire_domain(0, b, Withdrawal::Complete), Status::Success);
    assert_eq!(m.state(worker), Some(State::Terminated));
    assert_eq!(m.switch(0, worker), Transition::Stayed(Status::Unavailable));
}
