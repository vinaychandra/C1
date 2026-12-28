//! Device policy is independent of who supplies a candidate or schedules the program.

use c1_isa::{Signature, Ty};
use c1_platform::admission::{owner::*, *};

/// Keep the calling convention fixed so type checks cannot explain a refusal.
fn build(root: &Admission, n: u32) -> (Artifact, Requirement) {
    let package = wat::parse_str(format!(
        "(module (func (export \"run\") (result i32) i32.const {n}))"
    ))
    .unwrap();
    let provider = root.provider();
    let artifact = root.translate(&package, &provider).unwrap();
    (
        artifact,
        Requirement {
            package,
            provider,
            producer: root.producer(),
            export: "run".into(),
            signature: Signature {
                params: vec![],
                results: vec![Ty::I32],
            },
        },
    )
}

/// Even identical bytes on two trusted build paths cannot erase a changed privacy contract.
#[test]
fn a_delivery_is_not_an_approval() {
    let factory = Admission::new();
    let local = Admission::new();
    let (original, default) = build(&factory, 7);
    let (mut policy, owner) = DevicePolicy::provision(default);
    let (_, impostor) = DevicePolicy::provision(build(&factory, 7).1);
    let (copy, proposed) = build(&local, 7);
    assert!(
        policy
            .approve_inspection(&impostor, proposed.clone())
            .is_err()
    );
    assert!(
        policy
            .launch(Contract::Inspectable, &local, &copy, &[])
            .is_err()
    );
    policy.approve_inspection(&owner, proposed).unwrap();
    let private = policy
        .launch(Contract::Private, &factory, &original, &[])
        .unwrap();
    let inspected = policy
        .launch(Contract::Inspectable, &local, &copy, &[])
        .unwrap();
    assert_ne!(private.identity(), inspected.identity());
    assert_eq!(private.identity().0, inspected.identity().0);
    assert!(
        policy
            .launch(Contract::Private, &local, &copy, &[])
            .is_err()
    );
    assert!(
        policy
            .launch(Contract::Inspectable, &factory, &original, &[])
            .is_err()
    );
    assert!(
        policy
            .launch(Contract::Inspectable, &local, &build(&local, 7).0, &[])
            .is_err()
    );
}

/// The owner path works after the factory root expires. Resetting the local
/// build authority, by contrast, invalidates launches issued by that authority.
#[test]
fn factory_is_not_required_for_the_owner_path() {
    let mut factory = Admission::new();
    let mut local = Admission::new();
    let (original, default) = build(&factory, 7);
    let (mut policy, key) = DevicePolicy::provision(default);
    let (_, wrong_key) = DevicePolicy::provision(build(&factory, 2).1);
    factory.reset(Reset::Cold);
    assert!(
        policy
            .launch(Contract::Private, &factory, &original, &[])
            .is_err()
    );
    let (copy, proposal) = build(&local, 91);
    policy.approve_inspection(&key, proposal).unwrap();
    assert!(
        policy
            .approve_inspection(&wrong_key, build(&local, 2).1)
            .is_err()
    );
    let approved = policy
        .launch(Contract::Inspectable, &local, &copy, &[])
        .unwrap();
    let mut execution = approved.start().unwrap();
    for _ in 0..8 {
        if execution.result().is_some() {
            break;
        }
        execution.step().unwrap();
    }
    assert_eq!(execution.result(), Some(&[91][..]));
    local.reset(Reset::Warm);
    assert!(approved.start().is_err());
    assert!(
        policy
            .launch(Contract::Inspectable, &local, &copy, &[])
            .is_err()
    );
}
