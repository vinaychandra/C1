//! Current-authority, grant-window, and irreversible surrender regressions.

use super::*;
/// Give each fixture worker distinct entry, argument, and stack tokens without feature needs.
fn spec(n: u64) -> ContextSpec {
    ContextSpec::worker(n, n, n, 0)
}
/// Scope a fixture permission to one exact domain lifetime.
fn p(power: Power, domain: DomainId) -> Permission {
    Permission {
        power,
        scope: Scope::Domain(domain),
    }
}

/// A narrow surrender prevents broad redelegation while earlier independent grants survive.
#[test]
fn broad_coverage_cannot_bypass_a_surrendered_subscope() {
    let mut m = Contexts::new([0]);
    let a = m.provision_domain([]).unwrap();
    let b = m.provision_domain([]).unwrap();
    let c = m.provision_domain([]).unwrap();
    let all = Permission {
        power: Power::Schedule,
        scope: Scope::AllDomains,
    };
    let exact = p(Power::Schedule, b);
    m.provision_authority(a, [all], [all]).unwrap();
    m.provision_authority(c, [all], []).unwrap();
    let x = m.provision_context(a, spec(1)).unwrap();
    m.bootstrap(0, x).unwrap();
    assert_eq!(m.grant(0, c, &[exact]), Status::Success);
    assert_eq!(m.drop_authority(0, &[exact]), Status::Success);
    assert_eq!(m.grant(0, c, &[all]), Status::Unavailable);
    assert_eq!(m.grant(0, c, &[exact]), Status::Unavailable);
    assert_eq!(m.grant(0, c, &[p(Power::Schedule, a)]), Status::Success);
    assert!(m.has(c, Power::Schedule, Scope::Domain(b))); // prior delegation independent
}

/// Sibling surrender affects resumed actors immediately, and captured requests stay immutable.
#[test]
fn c1_c5_c7_c8_authority_is_current_scoped_and_not_saved() {
    let mut m = Contexts::new([0, 0]);
    let d = m.provision_domain([]).unwrap();
    let recipient = m.provision_domain([]).unwrap();
    let worker_domain = m.provision_domain([]).unwrap();
    let manager = m.provision_context(d, spec(1)).unwrap();
    let sibling = m.provision_context(d, spec(2)).unwrap();
    let worker = m.provision_context(worker_domain, spec(3)).unwrap();
    let back = m.provision_context(recipient, spec(4)).unwrap();
    let schedule = p(Power::Schedule, worker_domain);
    let own = p(Power::Schedule, d);
    m.provision_authority(d, [schedule, own], [schedule, own])
        .unwrap();
    m.provision_authority(recipient, [schedule, own], [])
        .unwrap();
    m.bootstrap(0, manager).unwrap();
    m.bootstrap(1, sibling).unwrap();
    // Fixed request inputs are values; modifying a source buffer cannot alter them.
    let mut buffer = vec![schedule];
    let saved = buffer.clone();
    buffer.clear();
    assert_eq!(m.grant(0, recipient, &saved), Status::Success);
    assert_eq!(
        m.switch(0, worker),
        Transition::Transferred {
            from: manager,
            to: worker
        }
    );
    assert_eq!(m.switch(1, worker), Transition::Stayed(Status::Unavailable));
    assert_eq!(m.drop_authority(1, &[schedule]), Status::Success);
    assert_eq!(
        m.switch(1, manager),
        Transition::Transferred {
            from: sibling,
            to: manager
        }
    );
    assert_eq!(m.grant(1, recipient, &saved), Status::Unavailable);
    assert_eq!(m.grant(1, DomainId(u64::MAX), &saved), Status::Unavailable);
    // The surrendered capability cannot be re-granted even before recipient entry.
    assert_eq!(m.drop_authority(1, &[own]), Status::Success);
    assert_eq!(
        m.switch(1, sibling),
        Transition::Stayed(Status::Unavailable)
    );
    assert_eq!(m.state(back), Some(State::Suspended));
}

/// Neither a missing recipient ceiling nor first execution can be bypassed by a valid donor.
#[test]
fn grants_reject_amplification_ceiling_violation_and_late_recipient() {
    let mut m = Contexts::new([0, 0]);
    let a = m.provision_domain([]).unwrap();
    let b = m.provision_domain([]).unwrap();
    let c = m.provision_domain([]).unwrap();
    let permission = p(Power::Schedule, c);
    let x = m.provision_context(a, spec(1)).unwrap();
    let waiting = m.provision_context(b, spec(2)).unwrap();
    m.provision_authority(a, [permission], [permission])
        .unwrap();
    m.bootstrap(0, x).unwrap();
    assert_eq!(m.grant(0, b, &[permission]), Status::Unavailable);
    // New fixture gives recipient a ceiling but no initial power.
    let mut n = Contexts::new([0, 0]);
    let a = n.provision_domain([permission]).unwrap();
    let b = n.provision_domain([]).unwrap();
    n.provision_authority(b, [permission], []).unwrap();
    let x = n.provision_context(a, spec(1)).unwrap();
    let y = n.provision_context(b, spec(2)).unwrap();
    n.bootstrap(0, x).unwrap();
    n.bootstrap(1, y).unwrap();
    assert_eq!(n.grant(0, b, &[permission]), Status::Unavailable);
    assert_eq!(m.state(waiting), Some(State::Suspended));
}
