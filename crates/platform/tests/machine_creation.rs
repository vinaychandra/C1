//! Native context admission, activation and release. An owner approves an entry
//! and its backing; a manager loads the approved identities and issues `CONTEXT.CREATE`.
//! Subsequent switches distinguish running, retired and released lifetimes.

use c1_cpu::Config;
#[path = "support/irq.rs"]
mod irq;
use c1_isa::{Function, Image, Memory, Ty};
use c1_platform::{
    contexts::*,
    devices::Devices,
    machine::*,
    ownership::{AddressWidth, BindingId, DomainId as MemoryDomain, Rights, Width},
};

/// Builds a native entry with fixed 64-bit arguments for the lifetime of the test machine.
fn program(words: Vec<u32>, params: usize) -> &'static Image {
    let mut image = Image {
        words,
        ..Default::default()
    };
    let mut f = Function {
        peak: 32,
        ..Default::default()
    };
    f.sig.params = vec![Ty::I64; params];
    image.functions.push(f);
    image.exports.insert("run".into(), 0);
    Box::leak(Box::new(image))
}
/// Scopes a manager's power to the domain that owns the approved context.
fn permission(power: Power, d: DomainId) -> Permission {
    Permission {
        power,
        scope: Scope::Domain(d),
    }
}
/// Two-core creation fixture with a mapped operand buffer and a separate owner context.
struct Rig {
    m: Machine<'static>,
    owner: DomainId,
    caller: ContextId,
    memory: MemoryDomain,
    binding: BindingId,
}
impl Rig {
    /// Creates a repeatable request loop that drops both results before loading the next operands.
    fn new(authorized: bool) -> Self {
        Self::with_tail(authorized, &[0x02000001, 0x02000001])
    }
    /// Builds a manager with all five input slots and a caller-supplied post-request sequence.
    fn with_tail(authorized: bool, tail: &[u32]) -> Self {
        Self::with_inputs(authorized, tail, 5)
    }
    /// Boots the owner and competing core, with a mapped manager that can deliberately load too few inputs.
    fn with_inputs(authorized: bool, tail: &[u32], inputs: usize) -> Self {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES; 2]);
        let owner = c.provision_domain([]).unwrap();
        let manager = c
            .provision_domain(if authorized {
                vec![
                    permission(Power::CreateContext, owner),
                    permission(Power::Schedule, owner),
                    permission(Power::Release, owner),
                ]
            } else {
                vec![]
            })
            .unwrap();
        let schedule = Permission {
            power: Power::Schedule,
            scope: Scope::AllDomains,
        };
        let routes = Permission {
            power: Power::Routes,
            scope: Scope::AllDomains,
        };
        let powers = [
            schedule,
            routes,
            Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            },
        ];
        c.provision_authority(owner, powers, powers).unwrap();
        let mut words = vec![];
        for _ in 0..8 {
            for at in [0, 8, 16, 24, 32].into_iter().take(inputs) {
                words.extend([0x04000000 | at, 0x41000000]);
            }
            words.push(0xe0300020);
            words.extend(tail);
        }
        let mut caller_image = program(words, 0).clone();
        caller_image.memories.push(Memory {
            min: 1,
            ..Default::default()
        });
        let caller_image = Box::leak(Box::new(caller_image));
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let memory = m.memory_domain(manager).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(memory, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_memory(memory, mem, Rights::RW)
            .unwrap();
        let caller = m
            .provision_mapped(
                manager,
                ContextSpec::worker(1, 1, 1, 0),
                caller_image,
                "run",
                &[],
                Config::default(),
                &[binding],
            )
            .unwrap();
        let root = m
            .provision(
                owner,
                ContextSpec::worker(2, 2, 2, 0),
                program(vec![0xe0310000], 0),
                "run",
                &[],
                Config::default(),
            )
            .unwrap();
        m.contexts
            .provision_route(Route::Scheduler(root), caller)
            .unwrap();
        let competitor = m
            .provision(
                owner,
                ContextSpec::worker(3, 3, 3, 0),
                program(vec![0x01000000], 0),
                "run",
                &[],
                Config::default(),
            )
            .unwrap();
        m.contexts.bootstrap(1, competitor).unwrap();
        m.contexts.bootstrap(0, root).unwrap();
        Self {
            m,
            owner,
            caller,
            memory,
            binding,
        }
    }
    /// Approves a child that starts with `42`, using the specified stack identity.
    fn approve(&mut self, stack: u64) -> ApprovalId {
        self.m
            .approve_creation(
                ContextSpec::worker(100, 200, stack, 0),
                program(vec![0x01000000], 1),
                "run",
                &[42],
                Config::default(),
            )
            .unwrap()
    }
    /// Writes the five 64-bit operands to mapped memory and stops after the manager loads them.
    fn prepare(&mut self, request: [u64; 5]) {
        for (at, value) in [0, 8, 16, 24, 32].into_iter().zip(request) {
            self.m
                .ownership_mut()
                .store(self.memory, self.binding, at, 0, Width::B8, false, value)
                .unwrap();
        }
        for _ in 0..10 {
            assert!(matches!(self.m.step().unwrap(), Step::Instruction { .. }));
        }
    }
    /// Issues one native creation request and returns the manager's resulting stack.
    fn request(&mut self, request: [u64; 5]) -> Vec<u64> {
        self.prepare(request);
        assert!(matches!(self.m.step().unwrap(), Step::Instruction { .. }));
        self.m.cpu(self.caller).unwrap().stack.clone()
    }
    /// Clears the previous request's handle and status in the default loop.
    fn advance(&mut self) {
        self.m.step().unwrap();
        self.m.step().unwrap();
    }
}

/// Underflow leaves the request PC and stack intact, and the owner can still spend the approval on core one.
#[test]
fn create_underflow_preserves_operands_pc_and_owner_approval() {
    let mut r = Rig::with_inputs(true, &[], 4);
    let a = r.approve(300);
    r.m.step().unwrap();
    for _ in 0..8 {
        r.m.step().unwrap();
    }
    let before = r.m.cpu(r.caller).unwrap().stack.clone();
    let pc = r.m.cpu(r.caller).unwrap().pc;
    assert!(matches!(
        r.m.step().unwrap(),
        Step::Fault {
            fault: c1_isa::Fault { cause: 0x31, .. },
            ..
        }
    ));
    assert_eq!(r.m.cpu(r.caller).unwrap().stack, before);
    assert_eq!(r.m.cpu(r.caller).unwrap().pc, pc);
    // Direct protected-service probe on the other owner core verifies that the
    // faulting native instruction never consumed or published the approval.
    assert!(r.m.contexts.create_context(1, a).is_ok());
}

/// Invalid entry, arguments or either stack budget fail admission without preventing a valid approval.
#[test]
fn admission_rejects_bad_entry_arguments_and_independent_stack_limits() {
    let mut r = Rig::new(true);
    let image = program(vec![0x01000000], 1);
    for (export, args, operand_bytes, control_bytes) in [
        ("missing", vec![42], 1024, 1024),
        ("run", vec![], 1024, 1024),
        ("run", vec![42], 0, 1024),
        ("run", vec![42], 1024, 0),
        ("run", vec![42], 1023, 1024),
    ] {
        assert!(
            r.m.approve_creation(
                ContextSpec::worker(100, 200, 300, 0),
                image,
                export,
                &args,
                Config {
                    operand_bytes,
                    control_bytes,
                    ..Config::default()
                }
            )
            .is_err()
        );
    }
    let a = r.approve(300);
    r.m.step().unwrap();
    assert_eq!(r.request([r.owner.raw(), 100, 200, 300, a.raw()])[1], 0);
}

/// The IRQ-bracketed request returns a handle once; replay returns a null handle and refusal.
#[test]
fn native_create_publishes_real_cpu_and_denies_replay() {
    let mut r = Rig::new(true);
    let irq = irq::Probe::install(&mut r.m, r.owner);
    let approval = r.approve(300);
    r.m.step().unwrap(); // native owner YIELD to manager
    let request = [r.owner.raw(), 100, 200, 300, approval.raw()];
    r.prepare(request);
    irq.around(&mut r.m);
    let result = &r.m.cpu(r.caller).unwrap().stack;
    assert_ne!(result[0], 0);
    assert_eq!(result[1], 0);
    r.advance();
    assert_eq!(r.request(request), [0, 1]);
}

/// Changing any one of the five operands refuses the request without spending the exact approval.
#[test]
fn every_creation_identity_is_bound_and_refusal_keeps_approval() {
    let mut r = Rig::new(true);
    let a = r.approve(300);
    r.m.step().unwrap();
    let request = [r.owner.raw(), 100, 200, 300, a.raw()];
    for slot in 0..5 {
        let mut changed = request;
        changed[slot] = u64::MAX;
        assert_eq!(r.request(changed), [0, 1]);
        r.advance();
    }
    assert_eq!(r.request(request)[1], 0);
}

/// An owner's valid approval cannot replace missing or dropped manager authority at issue time.
#[test]
fn native_create_rechecks_manager_authority() {
    for initially_authorized in [false, true] {
        let mut r = Rig::new(initially_authorized);
        let a = r.approve(300);
        r.m.step().unwrap();
        if initially_authorized {
            assert_eq!(
                r.m.contexts
                    .drop_authority(0, &[permission(Power::CreateContext, r.owner)]),
                Status::Success
            );
        }
        assert_eq!(r.request([r.owner.raw(), 100, 200, 300, a.raw()]), [0, 1]);
    }
}

/// Activation uses the saved argument copy and excludes another core while the child runs.
#[test]
fn native_switch_runs_captured_arguments_and_competing_core_is_denied() {
    let mut r = Rig::with_tail(true, &[0x02000001, 0xe0030000, 0x02000001]);
    let mut arguments = vec![r.caller.raw(), 42];
    let a =
        r.m.approve_creation(
            ContextSpec::worker(100, 200, 300, 0),
            program(vec![0x02000001, 0xe0030000], 2),
            "run",
            &arguments,
            Config::default(),
        )
        .unwrap();
    arguments.fill(u64::MAX); // caller buffer is not consulted at publication
    r.m.step().unwrap();
    let result = r.request([r.owner.raw(), 100, 200, 300, a.raw()]);
    r.m.step().unwrap();
    assert!(matches!(
        r.m.step().unwrap(),
        Step::Transition(Transition::Transferred { .. })
    ));
    let child = r.m.contexts.current(0).unwrap();
    assert_eq!(child.raw(), result[0]);
    assert_eq!(r.m.cpu(child).unwrap().stack, [r.caller.raw(), 42]);
    // Machine executes core 0; a real Contexts switch on core 1 competes with it.
    assert_eq!(
        r.m.contexts.switch(1, child),
        Transition::Stayed(Status::Unavailable)
    );
    r.m.step().unwrap();
    r.m.step().unwrap();
    assert_eq!(r.m.contexts.current(0), Some(r.caller));
    assert_eq!(r.m.cpu(child).unwrap().pc, 8);
    assert_eq!(r.m.cpu(child).unwrap().stack, [0]);
    assert!(matches!(
        r.m.contexts.switch(1, child),
        Transition::Transferred { .. }
    ));
}

/// Exit leaves stack backing reserved until release; reusing it cannot revive the old context handle.
#[test]
fn release_removes_resident_and_allows_fresh_stack_lifetime() {
    let mut tail = vec![0x02000001, 0xe0030000, 0x02000001];
    for at in [0, 8, 16, 24, 32] {
        tail.extend([0x04000000 | at, 0x41000000]);
    }
    tail.extend([
        0xe0300020, 0x02000001, 0x02000001, 0x04000028, 0x41000000, 0xe0300021, 0x02000001,
    ]);
    let mut r = Rig::with_tail(true, &tail);
    let first =
        r.m.approve_creation(
            ContextSpec::worker(100, 200, 300, 0),
            program(vec![0xe0310001], 0),
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let second = r.approve(300);
    r.m.step().unwrap();
    let published = r.request([r.owner.raw(), 100, 200, 300, first.raw()]);
    r.m.step().unwrap();
    r.m.step().unwrap();
    let child = r.m.contexts.current(0).unwrap();
    assert_eq!(child.raw(), published[0]);
    assert_eq!(
        r.m.contexts
            .bind_route(0, Route::Scheduler(child), Some(r.caller)),
        Status::Success
    );
    assert!(matches!(
        r.m.step().unwrap(),
        Step::Transition(Transition::Transferred { .. })
    ));
    assert_eq!(r.m.contexts.state(child), Some(State::Terminated));
    r.m.step().unwrap(); // discard SWITCH result
    let request = [r.owner.raw(), 100, 200, 300, second.raw()];
    assert_eq!(r.request(request), [0, 1]); // still held until RELEASE
    r.advance();
    r.m.ownership_mut()
        .store(r.memory, r.binding, 40, 0, Width::B8, false, child.raw())
        .unwrap();
    for _ in 0..3 {
        r.m.step().unwrap();
    }
    assert_eq!(r.m.cpu(r.caller).unwrap().stack, [0]);
    assert!(r.m.cpu(child).is_none());
    assert_eq!(r.m.contexts.state(child), None);
    r.m.step().unwrap();
    let replacement = r.request(request);
    assert_eq!(replacement[1], 0);
    assert_ne!(replacement[0], child.raw());
    assert_eq!(
        r.m.contexts.switch(1, child),
        Transition::Stayed(Status::Unavailable)
    );
}

/// An authorized switch sees `Terminated` before release and `Unavailable` after, even after slot reuse.
#[test]
fn c4_native_switch_distinguishes_retired_and_released_lifetimes() {
    const SWITCH: u32 = 0xe0030000;
    const DROP: u32 = 0x02000001;
    const LOAD: u32 = 0x41000000;
    const CREATE: u32 = 0xe0300020;
    const RELEASE: u32 = 0xe0300021;
    let load = |at: u32| [0x04000000 | at, LOAD];
    let mut words = Vec::new();
    for op in [SWITCH, RELEASE, SWITCH] {
        words.extend(load(0)); // the same old reference in every lifecycle phase
        words.extend([op, DROP]);
    }
    for at in [8, 16, 24, 32, 40] {
        words.extend(load(at));
    }
    words.extend([CREATE, DROP]); // leave the fresh reference below the stale probe
    words.extend(load(0));
    words.extend([SWITCH, DROP, SWITCH]);
    let mut manager_image = program(words, 1).clone();
    manager_image.memories.push(Memory {
        min: 1,
        ..Default::default()
    });

    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES; 2]);
    let owner = contexts.provision_domain([]).unwrap();
    let manager = contexts
        .provision_domain([
            permission(Power::Schedule, owner),
            permission(Power::Release, owner),
            permission(Power::CreateContext, owner),
        ])
        .unwrap();
    let outsider = contexts.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(contexts, Devices::new(1, 0).unwrap(), 1);
    let memory = m.memory_domain(manager).unwrap();
    let object = m
        .ownership_mut()
        .create_memory(memory, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(memory, object, Rights::RW)
        .unwrap();

    let resources = ContextSpec::worker(100, 200, 300, 0);
    let old = m
        .provision(
            owner,
            resources.clone(),
            program(vec![0xe0310001], 0), // EXIT
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let scheduler = m
        .provision_mapped(
            manager,
            ContextSpec::worker(1, 1, 1, 0),
            &manager_image,
            "run",
            &[0xfeed],
            Config::default(),
            &[binding],
        )
        .unwrap();
    let probe = m
        .provision(
            outsider,
            ContextSpec::worker(2, 2, 2, 0),
            program(vec![SWITCH, DROP, SWITCH, DROP, SWITCH], 4),
            "run",
            &[0xbeef, old.raw(), old.raw(), old.raw()],
            Config::default(),
        )
        .unwrap();
    m.contexts
        .provision_route(Route::Scheduler(old), scheduler)
        .unwrap();
    m.contexts.bootstrap(0, old).unwrap();
    m.contexts.bootstrap(1, probe).unwrap();
    let approval = m
        .approve_creation(
            resources.clone(),
            program(vec![0x01000000], 1),
            "run",
            &[42],
            Config::default(),
        )
        .unwrap();
    for (at, value) in [0, 8, 16, 24, 32, 40].into_iter().zip([
        old.raw(),
        owner.raw(),
        resources.entry,
        resources.arguments,
        resources.stacks,
        approval.raw(),
    ]) {
        m.ownership_mut()
            .store(memory, binding, at, 0, Width::B8, false, value)
            .unwrap();
    }
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred {
            from: old,
            to: scheduler
        })
    );

    let local = |m: &mut Machine<'_>, n| {
        for _ in 0..n {
            assert!(
                matches!(m.step().unwrap(), Step::Instruction { context, .. } if context == scheduler)
            );
        }
    };
    let refused = |m: &mut Machine<'_>, core, caller, expected| {
        let cpu = m.cpu(caller).unwrap();
        let pc = cpu.pc;
        let mut stack = cpu.stack.clone();
        assert_eq!(stack.pop(), Some(old.raw()));
        stack.push(expected as u64);
        let masks = m.contexts.masks(core);
        let step = if core == 0 {
            m.step()
        } else {
            m.step_remote(core)
        };
        assert_eq!(
            step.unwrap(),
            Step::Transition(Transition::Stayed(expected))
        );
        assert_eq!(m.contexts.current(core), Some(caller));
        assert_eq!(m.contexts.masks(core), masks);
        assert_eq!(m.cpu(caller).unwrap().pc, pc + 4);
        assert_eq!(m.cpu(caller).unwrap().stack, stack);
    };

    assert_eq!(m.contexts.state(old), Some(State::Terminated));
    local(&mut m, 2);
    refused(&mut m, 0, scheduler, Status::Terminated);
    refused(&mut m, 1, probe, Status::Unavailable);

    local(&mut m, 4); // DROP; load old ref; RELEASE
    assert_eq!(m.cpu(scheduler).unwrap().stack, [0xfeed, 0]);
    assert_eq!(m.contexts.state(old), None);
    assert!(m.cpu(old).is_none());
    local(&mut m, 3);
    refused(&mut m, 0, scheduler, Status::Unavailable);
    m.step_remote(1).unwrap(); // DROP
    refused(&mut m, 1, probe, Status::Unavailable);

    // The slot and stack are reused, but the old lifetime may not activate it.
    local(&mut m, 12); // DROP; load CREATE operands; CREATE
    let created = &m.cpu(scheduler).unwrap().stack;
    assert_eq!(created.len(), 3);
    let fresh = created[1];
    assert_eq!(created.as_slice(), [0xfeed, fresh, 0]);
    assert_ne!(fresh, 0);
    assert_ne!(fresh, old.raw());
    assert_eq!(fresh as u32, old.raw() as u32);
    assert_eq!(fresh >> 32, (old.raw() >> 32) + 1);
    local(&mut m, 3);
    refused(&mut m, 0, scheduler, Status::Unavailable);
    m.step_remote(1).unwrap(); // DROP
    refused(&mut m, 1, probe, Status::Unavailable);

    local(&mut m, 1);
    let transition = m.step().unwrap();
    let replacement = m.contexts.current(0).unwrap();
    assert_eq!(replacement.raw(), fresh);
    assert_eq!(
        transition,
        Step::Transition(Transition::Transferred {
            from: scheduler,
            to: replacement
        })
    );
    assert_eq!(m.cpu(replacement).unwrap().pc, 0);
    assert_eq!(m.cpu(replacement).unwrap().stack, [42]);
}

/// The losing core commits a refusal at its own successor without disturbing the winning core's activation.
#[test]
fn two_native_switches_compete_for_one_created_resident() {
    let mut r = Rig::with_tail(
        true,
        &[
            0x02000001, 0x02000001, 0x04000028, 0x41000000, 0xe0030000, 0x02000001,
        ],
    );
    let a =
        r.m.approve_creation(
            ContextSpec::worker(100, 200, 300, 0),
            program(vec![0xe0030000, 0x01000000], 1),
            "run",
            &[r.caller.raw()],
            Config::default(),
        )
        .unwrap();
    r.m.step().unwrap();
    let created = r.request([r.owner.raw(), 100, 200, 300, a.raw()]);
    r.m.ownership_mut()
        .store(r.memory, r.binding, 40, 0, Width::B8, false, created[0])
        .unwrap();
    for _ in 0..5 {
        r.m.step().unwrap();
    }
    let child = r.m.contexts.current(0).unwrap();
    let rival_approval =
        r.m.approve_creation(
            ContextSpec::worker(100, 200, 301, 0),
            program(vec![0xe0030000], 1),
            "run",
            &[child.raw()],
            Config::default(),
        )
        .unwrap();
    r.m.step().unwrap(); // child switches back to caller
    r.m.step().unwrap(); // discard success result
    let rival = r.request([r.owner.raw(), 100, 200, 301, rival_approval.raw()]);
    // Resolve the rival through a native activation, then transfer it to core 1
    // while keeping its initial SWITCH unexecuted.
    r.m.ownership_mut()
        .store(r.memory, r.binding, 40, 0, Width::B8, false, rival[0])
        .unwrap();
    for _ in 0..5 {
        r.m.step().unwrap();
    }
    let rival_id = r.m.contexts.current(0).unwrap();
    assert_eq!(rival_id.raw(), rival[0]);
    assert!(matches!(
        r.m.contexts.switch(0, r.caller),
        Transition::Transferred { .. }
    ));
    assert!(matches!(
        r.m.contexts.switch(1, rival_id),
        Transition::Transferred { .. }
    ));
    r.m.step().unwrap(); // discard native caller SWITCH success
    // A refused duplicate creation supplies the next native SWITCH episode.
    assert_eq!(r.request([r.owner.raw(), 100, 200, 300, a.raw()]), [0, 1]);
    r.m.ownership_mut()
        .store(r.memory, r.binding, 40, 0, Width::B8, false, child.raw())
        .unwrap();
    for _ in 0..4 {
        r.m.step().unwrap();
    }
    assert_eq!(
        r.m.step().unwrap(),
        Step::Transition(Transition::Transferred {
            from: r.caller,
            to: child
        })
    );
    assert_eq!(
        r.m.step_remote(1).unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(r.m.cpu(rival_id).unwrap().stack, [1]);
    assert_eq!(r.m.cpu(rival_id).unwrap().pc, 4);
    assert_eq!(r.m.contexts.current(0), Some(child));
    assert_eq!(r.m.contexts.current(1), Some(rival_id));
}

/// A successfully created handle cannot be switched to after the manager drops scheduling power.
#[test]
fn native_switch_requires_current_schedule_authority() {
    let mut r = Rig::with_tail(true, &[0x02000001, 0xe0030000]);
    let a = r.approve(300);
    r.m.step().unwrap();
    assert_eq!(r.request([r.owner.raw(), 100, 200, 300, a.raw()])[1], 0);
    assert_eq!(
        r.m.contexts
            .drop_authority(0, &[permission(Power::Schedule, r.owner)]),
        Status::Success
    );
    r.m.step().unwrap();
    assert_eq!(
        r.m.step().unwrap(),
        Step::Transition(Transition::Stayed(Status::Unavailable))
    );
    assert_eq!(r.m.cpu(r.caller).unwrap().stack, [1]);
}
