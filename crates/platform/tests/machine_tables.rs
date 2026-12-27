//! Native table backing and growth. Reserving capacity does not extend the
//! readable table; only the grower can initialize and publish the hidden suffix.

use c1_cpu::{Config, SharedBindings};
use c1_isa::{Function, Image, Table, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*};
#[path = "support/irq.rs"]
mod irq;

/// Builds a native entry over a two-element table with a recognizable prefix and room to grow.
fn image(words: &[u32], params: usize) -> Image {
    let mut i = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 16,
        ..Default::default()
    });
    i.functions[0].sig.params = vec![Ty::I64; params];
    i.exports.insert("run".into(), 0);
    i.tables.push(Table {
        min: 2,
        max: Some(6),
        elements: vec![(0, vec![11, 22])],
        ..Default::default()
    });
    i
}

/// Releasing the exited grower leaves size unchanged and lets a contender acquire the growth lease.
#[test]
fn releasing_an_exited_grower_frees_the_lease_without_publishing_its_suffix() {
    let exiting = image(&[0xe0310001], 0);
    let release = image(&[0xe0300021], 1);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c
        .provision_domain([Permission {
            power: Power::Release,
            scope: Scope::AllDomains,
        }])
        .unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let config = Config {
        trusted_table_growth: true,
        ..Default::default()
    };
    let first = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &exiting,
            "run",
            &[],
            config.clone(),
        )
        .unwrap();
    let next = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 2, 0),
            &release,
            "run",
            &[first.raw()],
            config,
        )
        .unwrap();
    let shared = SharedBindings::from_image(&exiting).unwrap();
    m.attach_table_resources(first, shared.clone()).unwrap();
    m.attach_table_resources(next, shared.clone()).unwrap();
    m.begin_table_growth(first, 0, 2).unwrap();
    assert!(m.begin_table_growth(next, 0, 1).is_err());
    m.contexts
        .provision_route(Route::Scheduler(first), next)
        .unwrap();
    m.contexts.bootstrap(0, first).unwrap();
    m.step().unwrap();
    assert_eq!(m.contexts.current(0), Some(next));
    m.step().unwrap();
    assert_eq!(m.cpu(next).unwrap().stack, [0]);
    assert_eq!(shared.table_size(0).unwrap(), 2);
    assert!(m.begin_table_growth(next, 0, 1).is_ok());
}

/// A second request against old capacity refuses whether it reuses the first plan or presents a separate one.
#[test]
fn native_backing_refuses_stale_capacity_and_consumed_plan() {
    for replay in [false, true] {
        let grow = image(&[], 0);
        let request = image(&[0xe0300031, 0x02000001, 0xe0300031, 0x2a000000], 6);
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c
            .provision_domain([Permission {
                power: Power::Tables,
                scope: Scope::AllDomains,
            }])
            .unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let g = m
            .provision(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &grow,
                "run",
                &[],
                Config {
                    trusted_table_growth: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let shared = SharedBindings::from_image(&grow).unwrap();
        m.attach_table_resources(g, shared.clone()).unwrap();
        let table = m.begin_table_growth(g, 0, 2).unwrap();
        let a = m.reserve_table_backing(d, table, 2, 4).unwrap();
        let b = if replay {
            a
        } else {
            m.reserve_table_backing(d, table, 2, 5).unwrap()
        };
        let r = m
            .provision(
                d,
                ContextSpec::worker(1, 1, 2, 0),
                &request,
                "run",
                &[table, 2, b, table, 2, a],
                Config::default(),
            )
            .unwrap();
        m.attach_table_resources(r, shared.clone()).unwrap();
        m.contexts.bootstrap(0, r).unwrap();
        m.step().unwrap();
        assert_eq!(m.cpu(r).unwrap().stack.last(), Some(&0));
        for _ in 0..3 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(r).unwrap().stack, [1, 2]);
        assert!(m.reserve_table_backing(d, table, 4, 4).is_ok());
        assert!(m.reserve_table_backing(d, table, 5, 5).is_err());
        assert_eq!(shared.read_table(0, 0).unwrap(), 11);
    }
}

/// Refusal advances the PC but, for live tables, leaves the prefix and reserved capacity unchanged.
#[test]
fn native_backing_refuses_revoked_authority_stale_descriptor_and_wrong_operands() {
    for case in [
        "revoked",
        "scope",
        "retired",
        "expected",
        "null",
        "foreign-plan",
        "wide-handle",
    ] {
        let grow = image(&[], 0);
        let request = image(&[0xe0300031], 3);
        let power = Permission {
            power: Power::Tables,
            scope: Scope::AllDomains,
        };
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([power]).unwrap();
        let foreign = c.provision_domain([power]).unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let g = m
            .provision(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &grow,
                "run",
                &[],
                Config {
                    trusted_table_growth: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let shared = SharedBindings::from_image(&grow).unwrap();
        m.attach_table_resources(g, shared.clone()).unwrap();
        let table = m.begin_table_growth(g, 0, 2).unwrap();
        let plan = m.reserve_table_backing(d, table, 2, 4).unwrap();
        let actor = if case == "foreign-plan" { foreign } else { d };
        let operands = [
            if case == "null" {
                0
            } else if case == "wide-handle" {
                table ^ (1 << 60)
            } else {
                table
            },
            if case == "expected" { (1 << 32) + 2 } else { 2 },
            plan,
        ];
        let r = m
            .provision(
                actor,
                ContextSpec::worker(1, 1, 2, 0),
                &request,
                "run",
                &operands,
                Config::default(),
            )
            .unwrap();
        m.contexts.bootstrap(0, r).unwrap();
        if case == "revoked" {
            assert_eq!(m.contexts.drop_authority(0, &[power]), Status::Success);
        }
        if case == "scope" {
            assert_eq!(
                m.contexts.drop_authority(
                    0,
                    &[Permission {
                        power: Power::Tables,
                        scope: Scope::Domain(d)
                    }]
                ),
                Status::Success
            );
        }
        if case == "retired" {
            shared.retire_table(0).unwrap();
        }
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        assert_eq!(m.cpu(r).unwrap().stack, [1], "{case}");
        assert_eq!(m.cpu(r).unwrap().pc, 4);
        if case != "retired" {
            assert!(m.reserve_table_backing(foreign, table, 2, 4).is_ok());
            assert_eq!(shared.table_size(0).unwrap(), 2);
            assert_eq!(shared.read_table(0, 0).unwrap(), 11);
            assert!(shared.read_table(0, 2).is_err());
        }
    }
}

/// A native read beyond the visible prefix faults at the original index even after backing commits.
#[test]
fn native_get_cannot_read_unpublished_backing() {
    let grow = image(&[], 0);
    let request = image(&[0xe0300031, 0x04000002, 0x28000000], 3);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c
        .provision_domain([Permission {
            power: Power::Tables,
            scope: Scope::AllDomains,
        }])
        .unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let g = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &grow,
            "run",
            &[],
            Config {
                trusted_table_growth: true,
                ..Default::default()
            },
        )
        .unwrap();
    let shared = SharedBindings::from_image(&grow).unwrap();
    m.attach_table_resources(g, shared.clone()).unwrap();
    let table = m.begin_table_growth(g, 0, 2).unwrap();
    let plan = m.reserve_table_backing(d, table, 2, 4).unwrap();
    let r = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 2, 0),
            &request,
            "run",
            &[table, 2, plan],
            Config::default(),
        )
        .unwrap();
    m.attach_table_resources(r, shared).unwrap();
    m.contexts.bootstrap(0, r).unwrap();
    m.step().unwrap();
    m.step().unwrap();
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("unpublished entry was accessible")
    };
    assert_eq!((fault.pc, fault.cause, fault.info0), (8, 0x40, 2));
    assert_eq!(m.cpu(r).unwrap().stack, [0, 2]);
}

/// After IRQ-bracketed reservation the reader still sees the old size; publication reveals only the initialized suffix.
#[test]
fn native_backing_retains_prefix_and_hides_suffix_until_grower_publication() {
    let grow = image(
        &[
            0x04000002, 0x04000021, 0x3e000000, 0x04000003, 0x0400002c, 0x3e000000, 0x04000004,
            0x3f000000,
        ],
        0,
    );
    let request = image(
        &[
            0xe0300031, 0x2a000000, 0x04000000, 0x28000000, 0x2a000000, 0x04000003, 0x28000000,
        ],
        3,
    );
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c
        .provision_domain([
            Permission {
                power: Power::Tables,
                scope: Scope::AllDomains,
            },
            Permission {
                power: Power::Schedule,
                scope: Scope::AllDomains,
            },
            Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            },
        ])
        .unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let g = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &grow,
            "run",
            &[],
            Config {
                trusted_table_growth: true,
                ..Default::default()
            },
        )
        .unwrap();
    let shared = SharedBindings::from_image(&grow).unwrap();
    m.attach_table_resources(g, shared.clone()).unwrap();
    let table = m.begin_table_growth(g, 0, 2).unwrap();
    let backing = m.reserve_table_backing(d, table, 2, 4).unwrap();
    let r = m
        .provision(
            d,
            ContextSpec::worker(1, 1, 2, 0),
            &request,
            "run",
            &[table, 2, backing],
            Config::default(),
        )
        .unwrap();
    m.attach_table_resources(r, shared.clone()).unwrap();
    m.contexts.bootstrap(0, r).unwrap();
    irq::Probe::install(&mut m, d).around(&mut m);
    for _ in 0..3 {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    assert_eq!(m.cpu(r).unwrap().stack, [0, 2, 11]);
    assert_eq!(shared.table_size(0).unwrap(), 2);
    assert!(m.finish_table_growth(table).is_err());
    assert!(shared.read_table(0, 2).is_err());
    assert!(matches!(
        m.contexts.switch(0, g),
        Transition::Transferred { .. }
    ));
    for _ in 0..8 {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    assert!(matches!(
        m.contexts.switch(0, r),
        Transition::Transferred { .. }
    ));
    for _ in 0..3 {
        m.step().unwrap();
    }
    assert_eq!(m.cpu(r).unwrap().stack, [0, 2, 11, 4, 44]);
    assert_eq!(shared.read_table(0, 1).unwrap(), 22);
    assert_eq!(shared.read_table(0, 2).unwrap(), 33);
    m.finish_table_growth(table).unwrap();
    let second = m.begin_table_growth(g, 0, 1).unwrap();
    assert!(m.reserve_table_backing(d, table, 4, 5).is_err());
    assert!(m.reserve_table_backing(d, second, 4, 5).is_ok());
}
