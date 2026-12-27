//! Native controller access failures and wakeups while interrupts are masked.
//!
//! Compare a completion that takes effect before timing out with writes that
//! never issue, using source state and a duplicate completion as controls.

use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{contexts::*, devices::*, machine::*};

const PUSH_ZERO: u32 = 0x04000000;
const PUSH_ONE: u32 = 0x04000001;
const DROP: u32 = 0x02000001;
const ASSIGNMENT: u32 = 0x20000000; // local.get 0
const DEVICE_READ_4: u32 = 0xe0330002;
const DEVICE_WRITE_4: u32 = 0xe0330006;
const DEVICE_WRITE_8: u32 = 0xe0330007;
const IE_EXCHANGE: u32 = 0xe0010000;
const WAIT: u32 = 0xe0000000;
const SOURCE_1_STATUS_IMM: u32 = 0x04010014;
const SOURCE_1_SET_IMM: u32 = 0x04010018;
const COMPLETE: u64 = 8;
const ERRORS: u64 = 12;
const SOURCE_1_STATUS: u64 = 0x10014;
const SOURCE_1_SET: u64 = 0x10018;

/// Builds a raw `run` program with I64 parameters for device or context handles.
fn image(params: usize, words: &[u32]) -> Image {
    let mut function = Function {
        peak: 16,
        ..Default::default()
    };
    function.sig.params = vec![Ty::I64; params];
    Image {
        words: words.to_vec(),
        functions: vec![function],
        exports: [("run".into(), 0)].into(),
        ..Default::default()
    }
}

/// Creates a one-core machine with two interrupt sources and a privileged test domain.
fn machine<'a>() -> (Machine<'a>, DomainId) {
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let domain = contexts
        .provision_domain([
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
    (Machine::new(contexts, Devices::new(2, 0).unwrap()), domain)
}

/// Installs a native resident with the requested role and its own stacks.
fn provision<'a>(
    m: &mut Machine<'a>,
    domain: DomainId,
    slot: u64,
    role: Role,
    code: &'a Image,
    args: &[u64],
) -> ContextId {
    m.provision(
        domain,
        ContextSpec::worker(slot, slot, slot, 0).with_role(role),
        code,
        "run",
        args,
        Config::default(),
    )
    .unwrap()
}

/// Assigns the full controller register range with the requested rights.
fn controller(m: &mut Machine<'_>, owner: DomainId, rights: BankRights) -> u64 {
    m.devices
        .assign_bank(Bank::Controller, owner.raw(), 0..0x20000, rights)
        .unwrap()
}

/// Advances native instructions while excluding faults and context transfers.
fn run_instructions(m: &mut Machine<'_>, context: ContextId, count: usize) {
    for _ in 0..count {
        assert!(
            matches!(m.step().unwrap(), Step::Instruction { context: id, .. } if id == context)
        );
    }
}

/// A timed-out completion clears service once; only a fresh write sets the duplicate error.
#[test]
fn uncertain_native_completion_is_reported_and_cannot_replay() {
    // IRQ completion is not idempotent: any replay would set BAD_STATE in ERRORS.
    let worker = image(1, &[ASSIGNMENT, 0x04000008, PUSH_ONE, DEVICE_WRITE_4]);
    let recovery = image(
        1,
        &[
            0xe0320000, 0xe0320001, 0xe0320002, // protected CAUSE/INFO_0/INFO_1
            0xe0320003, DROP, PUSH_ONE, 0xe0300051, // attempt retry
            ASSIGNMENT, 0xe0030000, // attempt to reactivate unresolved worker
            0xe0320003, DROP, PUSH_ZERO, 0xe0300051, // retire
            ASSIGNMENT, 0xe0030000, // attempt to reactivate retired worker
        ],
    );
    let (mut m, owner) = machine();
    let ctl = controller(&mut m, owner, BankRights::READ_WRITE);
    let w = provision(&mut m, owner, 1, Role::Worker, &worker, &[ctl]);
    let r = provision(&mut m, owner, 2, Role::Recovery, &recovery, &[w.raw()]);
    m.contexts.provision_route(Route::Fault(owner), r).unwrap();
    m.contexts.bootstrap(0, w).unwrap();

    m.devices
        .write(owner.raw(), ctl, SOURCE_1_SET, 4, 3)
        .unwrap();
    m.devices.exchange_ie(true, 1).unwrap();
    assert_eq!(m.devices.claim(true).unwrap().source(), 1);
    m.devices.commit_ordinary_dispatch();
    assert_eq!(m.devices.read(owner.raw(), ctl, SOURCE_1_STATUS, 4), Ok(5));
    assert!(m.devices.inject_write_timeout_once(ctl, COMPLETE));

    run_instructions(&mut m, w, 3);
    let before = m.cpu(w).unwrap().stack.clone();
    let Step::Fault {
        context,
        fault,
        transition,
    } = m.step().unwrap()
    else {
        panic!("expected post-issue physical fault")
    };
    assert_eq!(context, w);
    assert_eq!(transition, Transition::Transferred { from: w, to: r });
    let info1 = 2 | (2 << 3) | (0x11 << 8) | (4 << 16);
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (12, 0x60, 0, info1)
    );
    assert_eq!(m.cpu(w).unwrap().pc, 12);
    assert_eq!(m.cpu(w).unwrap().stack, before);
    assert_eq!(m.devices.read(owner.raw(), ctl, SOURCE_1_STATUS, 4), Ok(1));
    assert_eq!(m.devices.read(owner.raw(), ctl, ERRORS, 4), Ok(0));

    run_instructions(&mut m, r, 7);
    assert!(
        m.cpu(r)
            .unwrap()
            .stack
            .ends_with(&[0x60, 0, 0, 0, info1, 0, 1])
    );
    assert_eq!(m.contexts.state(w), Some(State::Suspended));
    let event = m.contexts.event_read(0, EventField::Occurrence);
    assert_eq!(event.status, Status::Success);
    assert!(m.confirm_fetch_repair(event.value).is_err());
    assert_eq!(
        m.contexts
            .resolve_fault(0, event.value, Resolution::Retry, Repair::Complete),
        Status::Unavailable
    );
    run_instructions(&mut m, r, 1);
    assert!(matches!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    ));
    run_instructions(&mut m, r, 4);
    assert_eq!(m.cpu(r).unwrap().stack.last(), Some(&0));
    assert_eq!(m.contexts.state(w), Some(State::Terminated));
    run_instructions(&mut m, r, 1);
    assert!(matches!(
        m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Terminated))
    ));
    assert_eq!(m.devices.read(owner.raw(), ctl, ERRORS, 4), Ok(0));

    // Deliberately issue a fresh completion after retirement: it is no longer injected.
    // BAD_STATE proves it really reached the register a second time only at this point.
    assert_eq!(
        m.devices.write(owner.raw(), ctl, COMPLETE, 4, 1),
        Ok(WriteOutcome::Continue)
    );
    assert_eq!(m.devices.read(owner.raw(), ctl, ERRORS, 4), Ok(2));
}

/// Only the following valid-width store consumes the timeout and changes the register.
#[test]
fn invalid_width_is_preissue_and_does_not_consume_the_armed_write() {
    let bad = image(1, &[ASSIGNMENT, SOURCE_1_SET_IMM, PUSH_ONE, DEVICE_WRITE_8]);
    let good = image(1, &[ASSIGNMENT, SOURCE_1_SET_IMM, PUSH_ONE, DEVICE_WRITE_4]);
    let recovery = image(0, &[0xe0320002]);
    let (mut m, owner) = machine();
    let ctl = controller(&mut m, owner, BankRights::READ_WRITE);
    let w = provision(&mut m, owner, 1, Role::Worker, &bad, &[ctl]);
    let next = provision(&mut m, owner, 2, Role::Worker, &good, &[ctl]);
    let r = provision(&mut m, owner, 3, Role::Recovery, &recovery, &[]);
    m.contexts.provision_route(Route::Fault(owner), r).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    assert!(m.devices.inject_write_timeout_once(ctl, SOURCE_1_SET));

    run_instructions(&mut m, w, 3);
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("expected pre-issue width fault")
    };
    let width_info = 2 | (3 << 3) | (0x11 << 8) | (5 << 16);
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (12, 0x60, 0, width_info)
    );
    assert!(m.cpu(w).unwrap().stack.ends_with(&[ctl, SOURCE_1_SET, 1]));
    assert_eq!(m.devices.read(owner.raw(), ctl, SOURCE_1_STATUS, 4), Ok(0));
    run_instructions(&mut m, r, 1);
    assert_eq!(m.cpu(r).unwrap().stack, [width_info, 0]);
    let event = m.contexts.event_read(0, EventField::Occurrence);
    assert_eq!(
        m.contexts
            .resolve_fault(0, event.value, Resolution::Retire, Repair::Pending),
        Status::Success
    );
    assert_eq!(
        m.contexts.switch(0, next),
        Transition::Transferred { from: r, to: next }
    );

    run_instructions(&mut m, next, 3);
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("width rejection consumed the injection")
    };
    assert_eq!(fault.info1, 2 | (2 << 3) | (0x11 << 8) | (4 << 16));
    assert_eq!(m.devices.read(owner.raw(), ctl, SOURCE_1_STATUS, 4), Ok(1));
}

/// Denied handles return status without changing the source seen through a live assignment.
#[test]
fn invalid_assignments_deny_without_touching_the_bank() {
    let write = image(1, &[ASSIGNMENT, SOURCE_1_SET_IMM, PUSH_ONE, DEVICE_WRITE_4]);
    for case in ["stale", "foreign", "read-only", "out of extent"] {
        let (mut m, owner) = machine();
        let ctl = controller(&mut m, owner, BankRights::READ_WRITE);
        let (actor, token) = match case {
            "stale" => (owner, ctl),
            "foreign" => (m.contexts.provision_domain([]).unwrap(), ctl),
            "read-only" => (owner, controller(&mut m, owner, BankRights::READ)),
            "out of extent" => (
                owner,
                m.devices
                    .assign_bank(Bank::Controller, owner.raw(), 0..0x10000, BankRights::WRITE)
                    .unwrap(),
            ),
            _ => unreachable!(),
        };
        let w = provision(&mut m, actor, 1, Role::Worker, &write, &[token]);
        let observer = if case == "stale" {
            // Provision before starting the machine; revoke only after the write operands are live.
            assert!(m.devices.inject_write_timeout_once(ctl, SOURCE_1_SET));
            controller(&mut m, owner, BankRights::READ_WRITE)
        } else {
            ctl
        };
        let next = provision(&mut m, owner, 2, Role::Worker, &write, &[observer]);
        m.contexts.bootstrap(0, w).unwrap();
        run_instructions(&mut m, w, 3);
        if case == "stale" {
            assert_ne!(observer, ctl);
            assert!(m.devices.revoke_assignment(ctl));
            assert!(!m.devices.inject_write_timeout_once(ctl, SOURCE_1_SET));
        }
        run_instructions(&mut m, w, 1);
        assert_eq!(m.cpu(w).unwrap().pc, 16, "{case}");
        assert!(m.cpu(w).unwrap().stack.ends_with(&[1]), "{case}");
        assert_eq!(
            m.devices.read(owner.raw(), observer, SOURCE_1_STATUS, 4),
            Ok(0),
            "{case}"
        );
        if case == "stale" {
            assert_eq!(
                m.contexts.switch(0, next),
                Transition::Transferred { from: w, to: next }
            );
            run_instructions(&mut m, next, 4);
            assert!(m.cpu(next).unwrap().stack.ends_with(&[0]));
            assert_eq!(
                m.devices.read(owner.raw(), observer, SOURCE_1_STATUS, 4),
                Ok(1)
            );
        }
    }
}

/// A masked wait sees new work, but after IRQ completion it needs a fresh arrival.
#[test]
fn wait_rechecks_work_when_an_irq_consumed_the_previous_wake() {
    let idle = image(
        1,
        &[
            ASSIGNMENT,
            SOURCE_1_STATUS_IMM,
            DEVICE_READ_4, // masked final empty check
            WAIT,
            PUSH_ONE,
            IE_EXCHANGE, // wake, enable delivery
            PUSH_ZERO,
            IE_EXCHANGE, // mask again after handler returns
            ASSIGNMENT,
            SOURCE_1_STATUS_IMM,
            DEVICE_READ_4, // repeat the work check
            WAIT,
            WAIT, // wait again; also observe a new wake from the idle boundary
        ],
    );
    let irq = image(
        1,
        &[
            ASSIGNMENT,
            0x04000008,
            0xe0320001,
            DROP, // complete captured source
            DEVICE_WRITE_4,
            DROP,
            0xe0310002,
        ],
    );
    let (mut m, owner) = machine();
    let ctl = controller(&mut m, owner, BankRights::READ_WRITE);
    let i = provision(&mut m, owner, 1, Role::Idle(0), &idle, &[ctl]);
    let h = provision(&mut m, owner, 2, Role::Irq(0), &irq, &[ctl]);
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.bootstrap(0, i).unwrap();
    m.devices
        .write(owner.raw(), ctl, SOURCE_1_SET, 4, 1)
        .unwrap();
    run_instructions(&mut m, i, 3);
    assert!(m.cpu(i).unwrap().stack.ends_with(&[1, 0])); // enabled, no work
    assert!(!m.devices.wait_ready());
    assert!(m.devices.pend(1)); // arrival after empty check, before WAIT
    let before = m.cpu(i).unwrap().stack.clone();
    assert!(matches!(m.step().unwrap(), Step::Wait { context, ready: true } if context == i));
    assert_eq!(m.cpu(i).unwrap().pc, 16);
    assert_eq!(m.cpu(i).unwrap().stack, before);
    assert!(!m.devices.ie() && !m.devices.ia());
    assert_eq!(m.devices.read(owner.raw(), ctl, SOURCE_1_STATUS, 4), Ok(3));
    run_instructions(&mut m, i, 2);
    assert!(
        matches!(m.step().unwrap(), Step::Interrupt { from, to, source: 1 } if from == i && to == h)
    );
    run_instructions(&mut m, h, 6);
    assert!(
        matches!(m.step().unwrap(), Step::Transition(Transition::Transferred { from, to }) if from == h && to == i)
    );
    assert_eq!(m.cpu(i).unwrap().pc, 24);
    assert!(!m.devices.wait_ready());

    run_instructions(&mut m, i, 5);
    assert!(m.cpu(i).unwrap().stack.ends_with(&[1, 0])); // rechecked after consumption
    assert!(matches!(m.step().unwrap(), Step::Wait { context, ready: false } if context == i));
    assert!(!m.devices.ie() && !m.devices.ia());
    assert!(m.devices.pend(1)); // wake after the idle boundary, while delivery is still masked
    assert!(m.devices.wait_ready());
    assert!(matches!(m.step().unwrap(), Step::Wait { context, ready: true } if context == i));
    assert_eq!(m.devices.read(owner.raw(), ctl, SOURCE_1_STATUS, 4), Ok(3));
}
