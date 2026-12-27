//! Protected successor lifetimes and real private backing reuse.
use c1_cpu::Config;
use c1_isa::{Function, Image, Memory, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*};

/// Assemble a minimal caller or a worker with a single private page.
fn image(words: &[u32], params: usize, private: bool) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    let mut f = Function {
        peak: 32,
        ..Default::default()
    };
    f.sig.params = vec![Ty::I64; params];
    f.sig.results = vec![Ty::I32];
    image.functions.push(f);
    image.exports.insert("run".into(), 0);
    if private {
        image.memories.push(Memory {
            min: 1,
            max: Some(1),
            ..Default::default()
        });
    }
    image
}

/// Match the base-only boot core used by the successor fixture.
fn config() -> Config {
    Config {
        features: 0,
        ..Default::default()
    }
}

/// Supply a raw operand, leaving authorization and effects to the native instruction.
fn request(m: &mut Machine<'_>, caller: ContextId, arg: u64) {
    m.debug_stack(caller).unwrap()[0] = arg;
    m.step().unwrap();
}

/// Reject stale or premature access both with and without data initializers.
#[test]
fn successor_requires_native_retirement_release_and_reuses_the_actual_page() {
    for initialized in [false, true] {
        successor_case(initialized);
    }
}

/// Compare the allocation address and every byte, not just equivalent fresh contents.
fn successor_case(initialized: bool) {
    let caller_image = image(
        &[
            0xe0300001, 0x02000001, 0xe0300004, 0xe0300021, 0xe0300001, 0x02000001, 0xe0300001,
            0x02000001, 0xe0030000,
        ],
        1,
        false,
    );
    let worker_image = image(&[0xe0310000], 0, true);
    let mut successor_image = worker_image.clone();
    if initialized {
        successor_image.memories[0].data = vec![(7, vec![1, 2, 3]), (8, vec![4])];
    }
    let denied_image = image(&[0xe0300001, 0xe0310000], 1, false);
    let mut c = Contexts::new([0]);
    let old_domain = c.provision_domain([]).unwrap();
    let owner = c.provision_domain([]).unwrap();
    let unprivileged = c.provision_domain([]).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let old = m
        .provision(
            old_domain,
            ContextSpec::worker(1, 1, 1, 0),
            &worker_image,
            "run",
            &[],
            config(),
        )
        .unwrap();
    let (launch, domain, root) = m.reserve_successor(old).unwrap();
    assert!(m.reserve_successor(old).is_err());
    assert_ne!(old, root);
    assert_eq!(old.raw() as u32, root.raw() as u32);
    let permissions = [
        Permission {
            power: Power::CreateDomain,
            scope: Scope::Launch(launch),
        },
        Permission {
            power: Power::Terminate,
            scope: Scope::Domain(old_domain),
        },
        Permission {
            power: Power::Release,
            scope: Scope::Domain(old_domain),
        },
        Permission {
            power: Power::Schedule,
            scope: Scope::Domain(domain),
        },
        Permission {
            power: Power::Schedule,
            scope: Scope::Domain(unprivileged),
        },
    ];
    m.contexts
        .provision_authority(owner, permissions, permissions)
        .unwrap();
    let caller = m
        .provision(
            owner,
            ContextSpec::worker(2, 2, 2, 0),
            &caller_image,
            "run",
            &[0],
            config(),
        )
        .unwrap();
    let denied = m
        .provision(
            unprivileged,
            ContextSpec::worker(3, 3, 3, 0),
            &denied_image,
            "run",
            &[launch.raw()],
            config(),
        )
        .unwrap();
    m.contexts
        .provision_route(Route::Scheduler(denied), caller)
        .unwrap();
    m.contexts.bootstrap(0, old).unwrap();
    m.debug_memory(old, 0).unwrap().fill(0xa5);
    let pointer = m.cpu(old).unwrap().memories[0].as_ptr();
    m.contexts
        .provision_route(Route::Scheduler(old), caller)
        .unwrap();
    m.step().unwrap();
    assert!(m.reserve_successor(caller).is_err());
    assert!(
        m.approve_successor(launch, caller, &worker_image, config())
            .is_err()
    );
    request(&mut m, caller, launch.raw());
    assert_eq!(m.cpu(caller).unwrap().stack, [0, 1]);
    m.step().unwrap();
    request(&mut m, caller, old_domain.raw());
    assert_eq!(m.cpu(caller).unwrap().stack, [0]);
    assert!(
        m.approve_successor(launch, caller, &worker_image, config())
            .is_err()
    );
    request(&mut m, caller, old.raw());
    assert_eq!(m.cpu(caller).unwrap().stack, [0]);
    assert!(m.cpu(old).is_none());
    let other_approval = m
        .contexts
        .approve_context(0, ContextSpec::worker(4, 4, 4, 0))
        .unwrap();
    let other_root = m.contexts.create_context(0, other_approval).unwrap();
    assert_ne!(other_root.raw() as u32, root.raw() as u32);
    m.approve_successor(launch, caller, &successor_image, config())
        .unwrap();
    assert_eq!(
        m.contexts.switch(0, denied),
        Transition::Transferred {
            from: caller,
            to: denied
        }
    );
    m.step().unwrap();
    assert_eq!(m.cpu(denied).unwrap().stack, [0, 1]);
    m.step().unwrap();
    assert!(
        m.approve_successor(launch, caller, &worker_image, config())
            .is_err()
    );
    assert!(m.cpu(root).is_none());
    request(&mut m, caller, launch.raw());
    assert_eq!(m.cpu(caller).unwrap().stack, [domain.raw(), 0]);
    assert_eq!(m.created_domain_root(domain.raw()), Some(root));
    assert_eq!(m.contexts.state(root), Some(State::Suspended));
    assert_eq!(m.cpu(root).unwrap().memories[0].as_ptr(), pointer);
    let mut expected = vec![0; 65536];
    if initialized {
        expected[7..10].copy_from_slice(&[1, 4, 3]);
    }
    assert_eq!(m.cpu(root).unwrap().memories[0], expected);
    m.step().unwrap();
    request(&mut m, caller, launch.raw());
    assert_eq!(m.cpu(caller).unwrap().stack, [0, 1]);
    m.step().unwrap();
    request(&mut m, caller, old.raw());
    assert_eq!(m.cpu(caller).unwrap().stack, [1]);
    assert_eq!(
        m.contexts.switch(0, root),
        Transition::Transferred {
            from: caller,
            to: root
        }
    );
    assert_eq!(
        m.contexts.switch(0, caller),
        Transition::Stayed(Status::Unavailable)
    );
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred {
            from: root,
            to: caller
        })
    );
}
