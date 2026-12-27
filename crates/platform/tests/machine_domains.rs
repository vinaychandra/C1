//! Native domain launch and route binding. The tests follow created roots into
//! execution and verify route changes through yield, fault delivery and IRQ return.

use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*};
#[path = "support/irq.rs"]
mod irq;

/// Builds a `run` entry with 64-bit slots for launch or routing operands.
fn image(words: &[u32], params: usize) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    let mut function = Function {
        peak: 32,
        ..Default::default()
    };
    function.sig.params = vec![Ty::I64; params];
    image.functions.push(function);
    image.exports.insert("run".into(), 0);
    image
}
/// Pairs one protected power with the exact scope under test.
fn permission(power: Power, scope: Scope) -> Permission {
    Permission { power, scope }
}
/// Installs a resident context with the requested role so route checks use real destinations.
fn provision<'a>(
    m: &mut Machine<'a>,
    domain: DomainId,
    stack: u64,
    image: &'a Image,
    role: Role,
    args: &[u64],
) -> ContextId {
    m.provision(
        domain,
        ContextSpec::worker(stack, stack, stack, 0).with_role(role),
        image,
        "run",
        args,
        Config::default(),
    )
    .unwrap()
}
/// Boots a caller with an approved child launch and authority scoped to that launch.
fn launch_rig<'a>(
    caller_image: &'a Image,
    child_image: &'a Image,
) -> (Machine<'a>, DomainId, ContextId, LaunchId) {
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts.provision_domain([]).unwrap();
    let mut m = Machine::new(contexts, Devices::new(1, 0).unwrap());
    let launch = m
        .approve_domain_launch(
            [],
            ContextSpec::worker(2, 2, 2, 0),
            None,
            child_image,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let permissions = [
        permission(Power::CreateDomain, Scope::Launch(launch)),
        permission(Power::Schedule, Scope::AllDomains),
    ];
    m.contexts
        .provision_authority(owner, permissions, permissions)
        .unwrap();
    let caller = provision(
        &mut m,
        owner,
        1,
        caller_image,
        Role::Worker,
        &[launch.raw()],
    );
    m.contexts.bootstrap(0, caller).unwrap();
    (m, owner, caller, launch)
}

/// A single launch installs a runnable root with no inherited scheduling power and cannot be replayed.
#[test]
fn native_domain_creation_publishes_a_runnable_root_and_rejects_replay() {
    let caller_image = image(&[0xe0300001, 0x02000001, 0x02000001, 0xe0300001], 2);
    let child_image = image(&[0x0400002a, 0xe0310000], 0);
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts.provision_domain([]).unwrap();
    let mut m = Machine::new(contexts, Devices::new(1, 0).unwrap());
    let launch = m
        .approve_domain_launch(
            [],
            ContextSpec::worker(2, 2, 2, 0),
            None,
            &child_image,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let permissions = [
        permission(Power::CreateDomain, Scope::Launch(launch)),
        permission(Power::Schedule, Scope::AllDomains),
    ];
    m.contexts
        .provision_authority(owner, permissions, permissions)
        .unwrap();
    let caller = m
        .provision(
            owner,
            ContextSpec::worker(1, 1, 1, 0),
            &caller_image,
            "run",
            &[launch.raw(), launch.raw()],
            Config::default(),
        )
        .unwrap();
    m.contexts.bootstrap(0, caller).unwrap();
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    let stack = &m.cpu(caller).unwrap().stack;
    assert_eq!(stack[2], 0);
    let root = m.created_domain_root(stack[1]).expect("resident root");
    assert_eq!(m.contexts.state(root), Some(State::Suspended));
    for _ in 0..3 {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    assert_eq!(m.cpu(caller).unwrap().stack, [0, 1]);
    assert_eq!(
        m.contexts.switch(0, root),
        Transition::Transferred {
            from: caller,
            to: root
        }
    );
    assert!(matches!(m.step().unwrap(), Step::Instruction { context, .. } if context == root));
    assert_eq!(m.cpu(root).unwrap().stack, [42]);
    // Creation does not endow the new domain with its creator's scheduling power.
    assert_eq!(
        m.contexts.switch(0, caller),
        Transition::Stayed(Status::Unavailable)
    );
    // A spent launch cannot publish a second protected context, even via the host service.
    assert_eq!(
        m.contexts.create_domain(0, launch),
        Err(Status::Unavailable)
    );
}

/// Dropping launch-scoped power turns the loaded request into a refusal at the next PC.
#[test]
fn native_launch_rechecks_current_authority() {
    let caller_image = image(&[0xe0300001], 1);
    let child_image = image(&[0x0400002a], 0);
    let (mut m, _, caller, launch) = launch_rig(&caller_image, &child_image);
    assert_eq!(
        m.contexts
            .drop_authority(0, &[permission(Power::CreateDomain, Scope::Launch(launch))]),
        Status::Success
    );
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    assert_eq!(m.cpu(caller).unwrap().stack, [0, 1]);
    assert_eq!(m.cpu(caller).unwrap().pc, 4);
}

/// A launch spent through protected host setup cannot publish a resident via the native adapter afterward.
#[test]
fn native_launch_rejects_approval_consumed_outside_machine() {
    let caller_image = image(&[0xe0300001], 1);
    let child_image = image(&[0x0400002a], 0);
    let (mut m, _, caller, launch) = launch_rig(&caller_image, &child_image);
    let (domain, root) = m.contexts.create_domain(0, launch).unwrap();
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    assert_eq!(m.cpu(caller).unwrap().stack, [0, 1]);
    assert!(m.cpu(root).is_none());
    assert!(m.created_domain_root(domain.raw()).is_none());
}

/// Refusal by one domain leaves the same launch available to a second domain with launch power.
#[test]
fn denied_launch_remains_available_to_an_authorized_caller() {
    let caller_image = image(&[0xe0300001], 1);
    let child_image = image(&[0x0400002a], 0);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let unprivileged = c
        .provision_domain([permission(Power::Schedule, Scope::AllDomains)])
        .unwrap();
    let authorized = c.provision_domain([]).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let launch = m
        .approve_domain_launch(
            [],
            ContextSpec::worker(3, 3, 3, 0),
            None,
            &child_image,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let grant = permission(Power::CreateDomain, Scope::Launch(launch));
    m.contexts
        .provision_authority(authorized, [grant], [grant])
        .unwrap();
    let first = provision(
        &mut m,
        unprivileged,
        1,
        &caller_image,
        Role::Worker,
        &[launch.raw()],
    );
    let second = provision(
        &mut m,
        authorized,
        2,
        &caller_image,
        Role::Worker,
        &[launch.raw()],
    );
    m.contexts.bootstrap(0, first).unwrap();
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    assert_eq!(m.cpu(first).unwrap().stack, [0, 1]);
    assert_eq!(
        m.contexts.switch(0, second),
        Transition::Transferred {
            from: first,
            to: second
        }
    );
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    let stack = &m.cpu(second).unwrap().stack;
    assert_eq!(stack[1], 0);
    assert!(m.created_domain_root(stack[0]).is_some());
}

/// A worker's next native yield executes the newly bound scheduler, not just an updated route record.
#[test]
fn native_scheduler_binding_is_used_by_real_yield() {
    let caller_image = image(&[0xe0300023], 3);
    let worker_image = image(&[0xe0310000], 0);
    let scheduler_image = image(&[0x04000063], 0);
    let permissions = [
        permission(Power::InterruptEnable, Scope::Core(0)),
        permission(Power::Routes, Scope::AllDomains),
        permission(Power::Schedule, Scope::AllDomains),
    ];
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = c.provision_domain(permissions).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let worker = provision(&mut m, owner, 2, &worker_image, Role::Worker, &[]);
    let scheduler = provision(&mut m, owner, 3, &scheduler_image, Role::Worker, &[]);
    let caller = provision(
        &mut m,
        owner,
        1,
        &caller_image,
        Role::Worker,
        &[0, worker.raw(), scheduler.raw()],
    );
    m.contexts.bootstrap(0, caller).unwrap();
    irq::Probe::install(&mut m, owner).around(&mut m);
    assert_eq!(m.cpu(caller).unwrap().stack, [0]);
    assert_eq!(
        m.contexts.switch(0, worker),
        Transition::Transferred {
            from: caller,
            to: worker
        }
    );
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred {
            from: worker,
            to: scheduler
        })
    );
    m.step().unwrap();
    assert_eq!(m.cpu(scheduler).unwrap().stack, [99]);
}

/// Removing the optional recovery route makes the next fault retire the worker and use its scheduler.
#[test]
fn native_null_fault_handler_unbinds_future_delivery() {
    let caller_image = image(&[0xe0300023, 0xffffffff], 3);
    let other_image = image(&[0x04000063], 0);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = c.provision_domain([]).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let handler = provision(&mut m, owner, 2, &other_image, Role::Recovery, &[]);
    let scheduler = provision(&mut m, owner, 3, &other_image, Role::Worker, &[]);
    let caller = provision(
        &mut m,
        owner,
        1,
        &caller_image,
        Role::Worker,
        &[1, owner.raw(), 0],
    );
    m.contexts
        .provision_route(Route::Fault(owner), handler)
        .unwrap();
    m.contexts
        .provision_route(Route::Scheduler(caller), scheduler)
        .unwrap();
    m.contexts.bootstrap(0, caller).unwrap();
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    assert_eq!(m.cpu(caller).unwrap().stack, [0]);
    assert!(
        matches!(m.step().unwrap(), Step::Fault { transition: Transition::Transferred { to, .. }, .. } if to == scheduler)
    );
    assert_eq!(m.cpu(handler).unwrap().pc, 0);
    // Without a recovery route the fault retires the worker, then uses its scheduler.
    assert_eq!(m.contexts.state(caller), Some(State::Terminated));
}

/// After a refused scheduler change, native yield still reaches the original destination.
#[test]
fn native_scheduler_refusals_preserve_the_mandatory_route() {
    let caller_image = image(&[0xe0300023], 3);
    let worker_image = image(&[0xe0310000], 0);
    let destination_image = image(&[0x04000063], 0);
    // Null cannot delete a mandatory route; role and current permissions also matter.
    for case in 0..4 {
        let routes = permission(Power::Routes, Scope::AllDomains);
        let permissions = [routes, permission(Power::Schedule, Scope::AllDomains)];
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let owner = c.provision_domain(permissions).unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let worker = provision(&mut m, owner, 2, &worker_image, Role::Worker, &[]);
        let original = provision(&mut m, owner, 3, &destination_image, Role::Worker, &[]);
        let replacement = provision(
            &mut m,
            owner,
            4,
            &destination_image,
            if case == 1 {
                Role::Recovery
            } else {
                Role::Worker
            },
            &[],
        );
        let target = match case {
            0 => 0,
            3 => replacement.raw() | (1 << 63),
            _ => replacement.raw(),
        };
        let caller = provision(
            &mut m,
            owner,
            1,
            &caller_image,
            Role::Worker,
            &[0, worker.raw(), target],
        );
        m.contexts
            .provision_route(Route::Scheduler(worker), original)
            .unwrap();
        m.contexts.bootstrap(0, caller).unwrap();
        if case == 2 {
            assert_eq!(m.contexts.drop_authority(0, &[routes]), Status::Success);
        }
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        assert_eq!(m.cpu(caller).unwrap().stack, [1], "case {case}");
        assert_eq!(
            m.contexts.switch(0, worker),
            Transition::Transferred {
                from: caller,
                to: worker
            }
        );
        assert_eq!(
            m.step().unwrap(),
            Step::Transition(Transition::Transferred {
                from: worker,
                to: original
            })
        );
    }
}

/// Removing the handler route leaves the already accepted occurrence and worker visible to recovery.
#[test]
fn native_null_handler_does_not_redirect_an_accepted_fault() {
    let worker_image = image(&[0xffffffff], 0);
    let handler_image = image(&[0xe0300023, 0xe0320003], 3);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = c.provision_domain([]).unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let worker = provision(&mut m, owner, 1, &worker_image, Role::Worker, &[]);
    let handler = provision(
        &mut m,
        owner,
        2,
        &handler_image,
        Role::Recovery,
        &[1, owner.raw(), 0],
    );
    m.contexts
        .provision_route(Route::Fault(owner), handler)
        .unwrap();
    m.contexts.bootstrap(0, worker).unwrap();
    assert!(
        matches!(m.step().unwrap(), Step::Fault { transition: Transition::Transferred { to, .. }, .. } if to == handler)
    );
    let occurrence = m.contexts.event_read(0, EventField::Occurrence);
    assert_eq!(occurrence.status, Status::Success);
    assert_ne!(occurrence.value, 0);
    assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    assert_eq!(m.cpu(handler).unwrap().stack, [0]);
    m.step().unwrap();
    assert_eq!(m.cpu(handler).unwrap().stack, [0, occurrence.value, 0]);
    assert_eq!(
        m.contexts.event_read(0, EventField::Worker).value,
        worker.raw()
    );
}

/// The owner's recovery context becomes the actual fault destination; a foreign caller or wrong role is refused.
#[test]
fn native_fault_registration_is_owner_only_and_requires_recovery_role() {
    let caller_image = image(&[0xe0300023, 0xffffffff], 3);
    let target_image = image(&[0x04000001], 0);
    for case in 0..3 {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let owner = c
            .provision_domain([
                permission(Power::Routes, Scope::AllDomains),
                permission(Power::Schedule, Scope::AllDomains),
            ])
            .unwrap();
        let other = c.provision_domain([]).unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let subject = if case == 2 { other } else { owner };
        let role = if case == 1 {
            Role::Worker
        } else {
            Role::Recovery
        };
        let target = provision(&mut m, subject, 2, &target_image, role, &[]);
        let caller = provision(
            &mut m,
            owner,
            1,
            &caller_image,
            Role::Worker,
            &[1, subject.raw(), target.raw()],
        );
        m.contexts.bootstrap(0, caller).unwrap();
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        assert_eq!(m.cpu(caller).unwrap().stack, [u64::from(case != 0)]);
        if case == 0 {
            assert!(
                matches!(m.step().unwrap(), Step::Fault { transition: Transition::Transferred { to, .. }, .. } if to == target)
            );
        }
    }
}

/// A controller interrupt reaches the newly bound handler, then `IRQ.SCHEDULE` uses the bound scheduler.
#[test]
fn native_irq_and_irq_scheduler_routes_drive_controller_dispatch() {
    use c1_platform::devices::{Bank, BankRights};
    let caller_image = image(
        &[0xe0300023, 0x02000001, 0xe0300023, 0x04000001, 0xe0010000],
        6,
    );
    let irq_image = image(&[0xe0310003], 0);
    let scheduler_image = image(&[0x04000063], 0);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = c
        .provision_domain([
            permission(Power::Routes, Scope::Core(0)),
            permission(Power::InterruptEnable, Scope::Core(0)),
        ])
        .unwrap();
    let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
    let irq = provision(&mut m, owner, 2, &irq_image, Role::Irq(0), &[]);
    let scheduler = provision(&mut m, owner, 3, &scheduler_image, Role::Worker, &[]);
    let caller = provision(
        &mut m,
        owner,
        1,
        &caller_image,
        Role::Worker,
        &[4, 0, scheduler.raw(), 2, 0, irq.raw()],
    );
    m.contexts.bootstrap(0, caller).unwrap();
    let control = m
        .devices
        .assign_bank(
            Bank::Controller,
            owner.raw(),
            0..0x20000,
            BankRights::READ_WRITE,
        )
        .unwrap();
    m.devices
        .write(owner.raw(), control, 0x10008, 4, 1)
        .unwrap();
    for _ in 0..5 {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    assert_eq!(m.cpu(caller).unwrap().stack, [0, 0]);
    m.devices.pend(0);
    assert_eq!(
        m.step().unwrap(),
        Step::Interrupt {
            from: caller,
            to: irq,
            source: 0
        }
    );
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred {
            from: irq,
            to: scheduler
        })
    );
    m.step().unwrap();
    assert_eq!(m.cpu(scheduler).unwrap().stack, [99]);
}

/// Core routes refuse wrong roles, wide core IDs, null targets and dropped authority.
#[test]
fn native_core_routes_check_roles_core_width_and_mandatory_unbind() {
    let caller_image = image(&[0xe0300023], 3);
    let target_image = image(&[0x04000001], 0);
    for kind in 2..=4 {
        for variant in 0..5 {
            let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
            let routes = permission(Power::Routes, Scope::Core(0));
            let owner = c.provision_domain([routes]).unwrap();
            let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
            let role = match kind {
                2 => Role::Irq(0),
                3 => Role::Idle(0),
                _ => Role::Worker,
            };
            let target = provision(
                &mut m,
                owner,
                2,
                &target_image,
                if variant == 1 { Role::Recovery } else { role },
                &[],
            );
            let subject = if variant == 2 { 1 << 63 } else { 0 };
            let target_raw = if variant == 3 { 0 } else { target.raw() };
            let caller = provision(
                &mut m,
                owner,
                1,
                &caller_image,
                Role::Worker,
                &[kind, subject, target_raw],
            );
            m.contexts.bootstrap(0, caller).unwrap();
            if variant == 4 {
                m.contexts.drop_authority(0, &[routes]);
            }
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
            assert_eq!(
                m.cpu(caller).unwrap().stack,
                [u64::from(variant != 0)],
                "kind {kind}, variant {variant}"
            );
            if kind == 3 && variant == 0 {
                assert_eq!(
                    m.contexts.exit(0),
                    Transition::Transferred {
                        from: caller,
                        to: target
                    }
                );
            }
        }
    }
}
