//! One-shot launch publication, empty initial authority, and refusal atomicity.

use super::*;
/// A launch creates a fresh suspended root without inheriting its creator's management powers.
#[test]
fn postboot_domain_launch_is_fresh_ceiling_bound_and_noninheriting() {
    let mut m = Contexts::new([0]);
    let manager = m.provision_domain([]).unwrap();
    let root = m
        .provision_context(manager, ContextSpec::worker(1, 1, 1, 0))
        .unwrap();
    let plan = m
        .admit_launch([], ContextSpec::worker(2, 2, 2, 0), Some(root))
        .unwrap();
    let power = Permission {
        power: Power::CreateDomain,
        scope: Scope::Launch(plan),
    };
    let scheduling = Permission {
        power: Power::Schedule,
        scope: Scope::AllDomains,
    };
    m.provision_authority(manager, [power, scheduling], [power, scheduling])
        .unwrap();
    m.bootstrap(0, root).unwrap();
    let (d, w) = m.create_domain(0, plan).unwrap();
    assert_ne!(d, manager);
    assert_eq!(m.state(w), Some(State::Suspended));
    assert_eq!(m.create_domain(0, plan), Err(Status::Unavailable));
    assert_eq!(m.grant(0, d, &[power]), Status::Unavailable); // launch ceiling empty
    assert!(m.domains[&d].authority.is_empty());
    assert_eq!(
        m.switch(0, w),
        Transition::Transferred { from: root, to: w }
    );
    assert_eq!(m.switch(0, root), Transition::Stayed(Status::Unavailable)); // no inherited powers
    assert_eq!(
        m.yield_now(0),
        Transition::Transferred { from: w, to: root }
    );
}
/// Stack conflicts and surrendered creation power leave the launch plan and object counts intact.
#[test]
fn denied_or_invalid_launch_publishes_nothing() {
    let mut m = Contexts::new([0]);
    let d = m.provision_domain([]).unwrap();
    let root = m
        .provision_context(d, ContextSpec::worker(1, 1, 1, 0))
        .unwrap();
    let plan = m
        .admit_launch([], ContextSpec::worker(1, 1, 1, 0), Some(root))
        .unwrap();
    let power = Permission {
        power: Power::CreateDomain,
        scope: Scope::Launch(plan),
    };
    m.provision_authority(d, [power], [power]).unwrap();
    m.bootstrap(0, root).unwrap();
    let before = (m.domains.len(), m.contexts.len());
    assert_eq!(m.create_domain(0, plan), Err(Status::Unavailable)); // live stack allocation
    assert_eq!((m.domains.len(), m.contexts.len()), before);
    assert!(m.launches.contains_key(&plan));
    m.drop_authority(0, &[power]);
    assert_eq!(m.create_domain(0, plan), Err(Status::Unavailable));
}
