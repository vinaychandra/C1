//! Native authority changes and publication of memory backing. Tests separate
//! operands already loaded into a context from protected state rechecked at commit.

#[path = "support/irq.rs"]
mod irq;

use c1_cpu::Config;
use c1_isa::{Function, Image, Memory, Ty};
use c1_platform::{
    contexts::*,
    devices::Devices,
    machine::*,
    ownership::{AddressWidth, Rights, Width},
};

/// The resumed grant uses saved operands, not the changed RAM buffer, but must honor a sibling's authority drop.
#[test]
fn c5_c8_native_grant_rechecks_authority_without_reloading_operands() {
    for (drop, stale, high) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let mut c = Contexts::new([0]);
        let target = c.provision_domain([]).unwrap();
        let permit = Permission {
            power: Power::Schedule,
            scope: Scope::Domain(target),
        };
        let peer = c.provision_domain([]).unwrap();
        let sender = c
            .provision_domain([
                permit,
                Permission {
                    power: Power::InterruptEnable,
                    scope: Scope::Core(0),
                },
                Permission {
                    power: Power::Schedule,
                    scope: Scope::Domain(peer),
                },
            ])
            .unwrap();
        c.provision_authority(peer, [permit], []).unwrap();
        let mut sender_code = program(
            &[
                0x04000000, 0x41000000, 0x04000008, 0x41000000, 0x04000010, 0x41000000, 0xe0310000,
                0x02000001, 0xe0300002,
            ],
            0,
        );
        sender_code.memories.push(Memory {
            min: 1,
            ..Default::default()
        });
        let sibling_code = program(&[if drop { 0xe0300003 } else { 0x01000000 }, 0xe0310000], 2);
        let idle = program(&[0x01000000], 0);
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        m.define_permission(7, 91, permit).unwrap();
        assert!(m.define_permission(7, 91, permit).is_err());
        let actor = m.memory_domain(sender).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(actor, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_memory(actor, mem, Rights::RW)
            .unwrap();
        let args = [
            if stale { u64::MAX } else { peer.raw() },
            if high { 0x100000007 } else { 7 },
            91,
        ];
        for (at, value) in [0, 8, 16].into_iter().zip(args) {
            m.ownership_mut()
                .store(actor, binding, at, 0, Width::B8, false, value)
                .unwrap();
        }
        let spec = |n| ContextSpec::worker(n, n, n, 0);
        let a = m
            .provision_mapped(
                sender,
                spec(1),
                &sender_code,
                "run",
                &[],
                Config::default(),
                &[binding],
            )
            .unwrap();
        let b = m
            .provision(
                sender,
                spec(2),
                &sibling_code,
                "run",
                &[7, 91],
                Config::default(),
            )
            .unwrap();
        let dst = m
            .provision(peer, spec(3), &idle, "run", &[], Config::default())
            .unwrap();
        let worker = m
            .provision(target, spec(4), &idle, "run", &[], Config::default())
            .unwrap();
        m.contexts.provision_route(Route::Scheduler(a), b).unwrap();
        m.contexts.provision_route(Route::Scheduler(b), a).unwrap();
        m.contexts.bootstrap(0, a).unwrap();
        let irq = irq::Probe::install(&mut m, sender);
        for _ in 0..7 {
            m.step().unwrap();
        }
        assert_eq!(m.contexts.current(0), Some(b));
        m.ownership_mut()
            .store(actor, binding, 0, 0, Width::B8, false, 0)
            .unwrap();
        if drop {
            assert_eq!(irq.around(&mut m), Step::Instruction { context: b, pc: 0 });
            assert_eq!(m.cpu(b).unwrap().stack, [0]);
        } else {
            m.step().unwrap();
        }
        for _ in 0..2 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(a).unwrap().stack, args);
        let denied = drop || stale || high;
        let result = if denied {
            m.step().unwrap()
        } else {
            irq.around(&mut m)
        };
        assert_eq!(result, Step::Instruction { context: a, pc: 32 });
        assert_eq!(m.cpu(a).unwrap().stack, [u64::from(denied)]);
        assert!(matches!(m.contexts.switch(0,dst),Transition::Transferred{to,..} if to==dst));
        let outcome = m.contexts.switch(0, worker);
        if denied {
            assert_eq!(outcome, Transition::Stayed(Status::Unavailable));
        } else {
            assert!(matches!(outcome,Transition::Transferred{to,..} if to==worker));
        }
    }
}

/// A live grant blocks surrender; after revocation, exhausted backing leaves only the second page absent.
#[test]
fn m5_native_surrender_and_reacquire_are_independent_page_commits() {
    const GET: u32 = 0x20000000;
    const SURRENDER: u32 = 0xe0300032;
    const ZERO: u32 = 0x04000000;
    const ONE: u32 = 0x04000001;
    const SIZE: u32 = 0x2b000000;
    const REACQUIRE: u32 = 0xe0300033;
    const PLAN: u32 = 0x41010000;
    let mut code = program(
        &[
            GET,
            ZERO,
            SURRENDER,
            GET | 1,
            0xe0300044,
            GET,
            ZERO,
            SURRENDER,
            GET,
            ONE,
            SURRENDER,
            SIZE,
            GET,
            ZERO,
            ZERO,
            PLAN,
            REACQUIRE,
            GET,
            ONE,
            ZERO,
            PLAN,
            REACQUIRE,
            SIZE,
            ZERO,
            0x40000000,
        ],
        2,
    );
    code.memories = vec![
        Memory {
            min: 2,
            ..Default::default()
        },
        Memory {
            min: 1,
            ..Default::default()
        },
    ];
    let mut c = Contexts::new([0]);
    let d = c
        .provision_domain([Permission {
            power: Power::InterruptEnable,
            scope: Scope::Core(0),
        }])
        .unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 3);
    let actor = m.memory_domain(d).unwrap();
    let o = m.ownership_mut();
    let peer = o.provision_domain().unwrap();
    let mem = o
        .create_memory(actor, AddressWidth::I32, 2, 2, true)
        .unwrap();
    let mailbox = o
        .create_memory(actor, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let grant = o.issue(actor, mem, 0, 2, peer, Rights::READ).unwrap();
    let data = o.bind_memory(actor, mem, Rights::RW).unwrap();
    let input = o.bind_memory(actor, mailbox, Rights::RW).unwrap();
    o.store(actor, data, 0, 0, Width::B4, false, 55).unwrap();
    let w = m
        .provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[mem.raw(), grant.raw()],
            Config::default(),
            &[data, input],
        )
        .unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let irq = irq::Probe::install(&mut m, d);
    let advance = |m: &mut Machine<'_>, count| {
        for _ in 0..count {
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        }
    };
    // Keep the first (still granted) surrender refusal as the control.
    advance(&mut m, 7);
    assert_eq!(irq.around(&mut m), Step::Instruction { context: w, pc: 28 });
    advance(&mut m, 2);
    assert_eq!(irq.around(&mut m), Step::Instruction { context: w, pc: 40 });
    advance(&mut m, 1);
    assert_eq!(&m.cpu(w).unwrap().stack[2..], &[1, 0, 0, 0, 2]);
    m.ownership_mut()
        .create_memory(peer, AddressWidth::I32, 1, 1, false)
        .unwrap();
    for page in 0..2 {
        let plan = m
            .plan_backing(d, mem, Allocation::Reacquire { page })
            .unwrap();
        m.ownership_mut()
            .store(actor, input, 0, 0, Width::B8, false, plan)
            .unwrap();
        advance(&mut m, 4);
        if page == 0 {
            assert_eq!(irq.around(&mut m), Step::Instruction { context: w, pc: 64 });
        } else {
            // Exhausted backing still refuses the second page independently.
            advance(&mut m, 1);
        }
    }
    advance(&mut m, 3);
    assert_eq!(&m.cpu(w).unwrap().stack[7..], &[0, 1, 2, 0]);
    assert_eq!(
        m.ownership_mut()
            .load(actor, data, 65536, 0, Width::B4, false)
            .unwrap_err()
            .cause,
        0x22
    );
}

/// Replaying a spent growth or remap plan refuses without changing the committed size or preserved data.
#[test]
fn backing_plans_cannot_retarget_or_replay_growth_and_remap() {
    for remap in [false, true] {
        let form = if remap { 0xe0300034 } else { 0xe0300030 };
        let mut code = program(
            &[form, 0x02000001, form, 0x2b000000, 0x04000000, 0x40000000],
            if remap { 6 } else { 8 },
        );
        code.memories.push(Memory {
            min: 1,
            ..Default::default()
        });
        let mut c = Contexts::new([0]);
        let d = c
            .provision_domain([Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            }])
            .unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 3);
        let actor = m.memory_domain(d).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(actor, AddressWidth::I32, 1, 3, false)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_memory(actor, mem, Rights::RW)
            .unwrap();
        m.ownership_mut()
            .store(actor, binding, 0, 0, Width::B4, false, 55)
            .unwrap();
        let args = if remap {
            let plan = m
                .plan_backing(d, mem, Allocation::Remap { page: 0 })
                .unwrap();
            let version = m.ownership_mut().mapping_version(actor, mem).unwrap();
            vec![mem.raw(), version.raw(), plan]
        } else {
            let plan = m
                .plan_backing(d, mem, Allocation::Grow { old: 1, new: 2 })
                .unwrap();
            vec![mem.raw(), 1, 2, plan]
        };
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &args.repeat(2),
                Config::default(),
                &[binding],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        let irq = irq::Probe::install(&mut m, d);
        assert_eq!(irq.around(&mut m), Step::Instruction { context: w, pc: 0 });
        assert_eq!(m.cpu(w).unwrap().stack.last(), Some(&0));
        for _ in 0..5 {
            m.step().unwrap();
        }
        assert_eq!(m.cpu(w).unwrap().stack, [1, if remap { 1 } else { 2 }, 55]);
    }
}

/// Builds a `run` entry with enough operand headroom for management requests and their status results.
fn program(words: &[u32], params: usize) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    let mut f = Function {
        peak: 12,
        ..Default::default()
    };
    f.sig.params = vec![Ty::I64; params];
    image.functions.push(f);
    image.exports.insert("run".into(), 0);
    image
}

/// Null management operands commit a refusal status but do not consume the sentinel below them.
#[test]
fn assigned_management_forms_refuse_null_instead_of_trapping() {
    for (form, n) in [(2, 3), (3, 2), (0x30, 4), (0x32, 2), (0x33, 3), (0x34, 3)] {
        let code = program(&[0xe0300000 | form], n + 1);
        let mut contexts = Contexts::new([0]);
        let d = contexts.provision_domain([]).unwrap();
        let mut m = Machine::new(contexts, Devices::new(1, 0).unwrap());
        let mut args = vec![0; n + 1];
        args[0] = 99;
        let w = m
            .provision(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &args,
                Config::default(),
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        assert_eq!(m.step().unwrap(), Step::Instruction { context: w, pc: 0 });
        assert_eq!(m.cpu(w).unwrap().stack, [99, 1]);
    }
}
