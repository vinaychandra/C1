//! Check that native requests produce real effects with valid one-shot inputs.
//!
//! For example, assigning a timer bank must yield a handle that can read its
//! frequency across an IRQ; withdrawing it must close access, and replaying
//! the consumed approval must refuse. Other witnesses reuse the original
//! approval or plan after a fault or denial to show it was not consumed.
use super::*;
use c1_platform::ownership::{AddressWidth, Rights, Width};

/// Pairs a fixture authority with its exact target scope.
fn permission(power: Power, scope: Scope) -> Permission {
    Permission { power, scope }
}
/// Provisions a one-core machine with a page budget and an actor that can schedule and enable IRQs.
fn machine<'a>(powers: &[Power], pages: usize) -> (Machine<'a>, DomainId) {
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts
        .provision_domain(
            powers
                .iter()
                .map(|&power| permission(power, Scope::AllDomains))
                .chain([
                    permission(Power::InterruptEnable, Scope::Core(0)),
                    permission(Power::Schedule, Scope::AllDomains),
                ]),
        )
        .unwrap();
    (
        Machine::with_memory(contexts, Devices::new(1, 0).unwrap(), pages),
        owner,
    )
}
/// Installs a worker with literal request arguments and fixture-selected resource identities.
fn provision<'a>(
    m: &mut Machine<'a>,
    d: DomainId,
    code: &'a Image,
    args: &[u64],
    n: u64,
) -> ContextId {
    m.provision(
        d,
        ContextSpec::worker(n, n, n, 0),
        code,
        "run",
        args,
        Config::default(),
    )
    .unwrap()
}

/// Dropping authority in an IRQ denies the resumed assignment.
/// An authorized witness still uses the same approval and bank.
#[test]
fn native_irq_authority_drop_denies_valid_assignment_without_consuming_approval() {
    let code = image(&[0xe0300060], 4);
    let irq = image(
        &[
            0x20000001, 0x20000002, 0xe0300003, 0x02000001, 0x20000000, 0x04000008, 0x04000000,
            0xe0330006, 0x02000001, 0xe0310002,
        ],
        3,
    );
    let (mut m, d) = machine(&[Power::Devices], 0);
    let witness_domain = m
        .contexts
        .provision_domain([permission(Power::Devices, Scope::AllDomains)])
        .unwrap();
    let bank = m.provision_bank(Bank::Timer);
    let approval = m
        .approve_bank_assignment(bank, d, 0..24, BankRights::READ)
        .unwrap();
    m.define_permission(7, 91, permission(Power::Devices, Scope::AllDomains))
        .unwrap();
    let args = [CANARY, bank, d.raw(), approval];
    let w = provision(&mut m, d, &code, &args, 1);
    let witness = provision(&mut m, witness_domain, &code, &args, 2);
    let ctl = m
        .devices
        .assign_bank(
            Bank::Controller,
            d.raw(),
            0..0x20000,
            BankRights::READ_WRITE,
        )
        .unwrap();
    m.devices.write(d.raw(), ctl, 0x10008, 4, 1).unwrap();
    let h = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Irq(0)),
            &irq,
            "run",
            &[ctl, 7, 91],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    m.contexts.exchange_ie(0, 1).unwrap();
    m.devices.pend(0);
    assert_eq!(
        m.step().unwrap(),
        Step::Interrupt {
            from: w,
            to: h,
            source: 0
        }
    );
    for pc in [0, 4, 8] {
        instruction(&mut m, h, pc);
    }
    assert_eq!(m.cpu(h).unwrap().stack, [ctl, 7, 91, 0]);
    for _ in 0..7 {
        m.step().unwrap();
    }
    assert_eq!(m.contexts.current(0), Some(w));
    assert_eq!(m.cpu(w).unwrap().pc, 0);
    assert_eq!(m.cpu(w).unwrap().stack, args);
    instruction(&mut m, w, 0);
    assert_eq!(m.cpu(w).unwrap().stack, [CANARY, 0, 1]);
    assert_eq!(
        m.contexts.switch(0, witness),
        Transition::Transferred {
            from: w,
            to: witness
        }
    );
    instruction(&mut m, witness, 0);
    let result = &m.cpu(witness).unwrap().stack;
    assert_eq!(result[0], CANARY);
    assert_eq!(result[2], 0, "denial consumed approval or reserved bank");
    let assignment = result[1];
    assert_eq!(
        m.devices.read(d.raw(), assignment, 16, 8),
        Ok(TIMER_FREQUENCY_HZ)
    );
}

/// Refusing a foreign request leaves backing unchanged and the plan usable by its owner.
#[test]
fn foreign_memory_plan_refusal_preserves_allocation_for_its_owner() {
    let code = image(&[0xe0300030], 5);
    let irq = handler();
    let (mut m, owner) = machine(&[], 2);
    let foreign = m
        .contexts
        .provision_domain([
            permission(Power::InterruptEnable, Scope::Core(0)),
            permission(Power::Schedule, Scope::AllDomains),
        ])
        .unwrap();
    let actor = m.memory_domain(owner).unwrap();
    m.memory_domain(foreign).unwrap();
    let mem = m
        .ownership_mut()
        .create_memory(actor, AddressWidth::I32, 1, 2, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(actor, mem, Rights::RW)
        .unwrap();
    let plan = m
        .plan_backing(owner, mem, Allocation::Grow { old: 1, new: 2 })
        .unwrap();
    let args = [CANARY, mem.raw(), 1, 2, plan];
    let w = provision(&mut m, foreign, &code, &args, 1);
    let witness = provision(&mut m, owner, &code, &args, 2);
    m.contexts.bootstrap(0, w).unwrap();
    let (h, ctl) = install_irq(&mut m, foreign, &irq);
    interrupt(&mut m, w, h, ctl);
    instruction(&mut m, w, 0);
    assert_eq!(m.cpu(w).unwrap().stack, [CANARY, 1]);
    assert_eq!(m.ownership_mut().size(actor, binding).unwrap(), 1);
    interrupt(&mut m, w, h, ctl);
    assert_eq!(
        m.contexts.switch(0, witness),
        Transition::Transferred {
            from: w,
            to: witness
        }
    );
    instruction(&mut m, witness, 0);
    assert_eq!(m.cpu(witness).unwrap().stack, [CANARY, 0]);
    assert_eq!(m.ownership_mut().size(actor, binding).unwrap(), 2);
}

/// A retired handle yields only refusal status; its replacement still serves timer reads.
#[test]
fn stale_assignment_cannot_withdraw_replacement_or_disclose_a_new_handle() {
    let code = image(
        &[
            0x20000001, 0x20000002, 0x20000003, 0xe0300060, 0x02000001, 0x20000005, 0xe0300061,
            0x02000001, 0x20000001, 0x20000002, 0x20000004, 0xe0300060, 0x02000001, 0x20000005,
            0xe0300061,
        ],
        5,
    );
    let irq = handler();
    let (mut m, d) = machine(&[Power::Devices], 0);
    let bank = m.provision_bank(Bank::Timer);
    let first = m
        .approve_bank_assignment(bank, d, 0..24, BankRights::READ)
        .unwrap();
    let second = m
        .approve_bank_assignment(bank, d, 0..24, BankRights::READ)
        .unwrap();
    let w = provision(&mut m, d, &code, &[CANARY, bank, d.raw(), first, second], 1);
    m.contexts.bootstrap(0, w).unwrap();
    let (h, ctl) = install_irq(&mut m, d, &irq);
    for pc in [0, 4, 8, 12] {
        instruction(&mut m, w, pc);
    }
    let old = m.cpu(w).unwrap().stack[5];
    assert_eq!(m.cpu(w).unwrap().stack[6], 0);
    for pc in [16, 20, 24] {
        instruction(&mut m, w, pc);
    }
    assert_eq!(m.cpu(w).unwrap().stack[6], 0);
    assert_eq!(
        m.devices.read(d.raw(), old, 16, 8),
        Err(AccessError::Denied)
    );
    for pc in [28, 32, 36, 40, 44] {
        instruction(&mut m, w, pc);
    }
    let new = m.cpu(w).unwrap().stack[6];
    assert_ne!(new, old);
    assert_eq!(m.cpu(w).unwrap().stack[7], 0);
    for pc in [48, 52] {
        instruction(&mut m, w, pc);
    }
    interrupt(&mut m, w, h, ctl);
    instruction(&mut m, w, 56);
    assert_eq!(
        m.cpu(w).unwrap().stack,
        [CANARY, bank, d.raw(), first, second, old, new, 1]
    );
    interrupt(&mut m, w, h, ctl);
    assert_eq!(
        m.devices.read(d.raw(), old, 16, 8),
        Err(AccessError::Denied)
    );
    assert_eq!(m.devices.read(d.raw(), new, 16, 8), Ok(TIMER_FREQUENCY_HZ));
}

/// Creation across IRQs leaves a suspended root that executes when switched to; replay refuses.
#[test]
fn sealed_domain_launch_commits_once_across_both_irq_boundaries() {
    let code = image(
        &[0x20000001, 0xe0300001, 0x02000002, 0x20000001, 0xe0300001],
        2,
    );
    let child = image(&[0x0400002a], 0);
    let irq = handler();
    let (mut m, d) = machine(&[], 0);
    let launch = m
        .approve_domain_launch(
            [],
            ContextSpec::worker(20, 20, 20, 0),
            None,
            &child,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    let permissions = [
        permission(Power::CreateDomain, Scope::Launch(launch)),
        permission(Power::InterruptEnable, Scope::Core(0)),
        permission(Power::Schedule, Scope::AllDomains),
    ];
    m.contexts
        .provision_authority(d, permissions, permissions)
        .unwrap();
    let w = provision(&mut m, d, &code, &[CANARY, launch.raw()], 1);
    m.contexts.bootstrap(0, w).unwrap();
    let (h, ctl) = install_irq(&mut m, d, &irq);
    instruction(&mut m, w, 0);
    interrupt(&mut m, w, h, ctl);
    instruction(&mut m, w, 4);
    let result = m.cpu(w).unwrap().stack.clone();
    assert_eq!(&result[..2], &[CANARY, launch.raw()]);
    assert_eq!(result[3], 0);
    let root = m
        .created_domain_root(result[2])
        .expect("published native resident");
    assert_eq!(m.contexts.state(root), Some(State::Suspended));
    interrupt(&mut m, w, h, ctl);
    for pc in [8, 12, 16] {
        instruction(&mut m, w, pc);
    }
    assert_eq!(m.cpu(w).unwrap().stack, [CANARY, launch.raw(), 0, 1]);
    assert_eq!(m.cpu(w).unwrap().pc, 20);
    assert_eq!(m.contexts.state(root), Some(State::Suspended));
    assert_eq!(
        m.contexts.switch(0, root),
        Transition::Transferred { from: w, to: root }
    );
    instruction(&mut m, root, 0);
    assert_eq!(m.cpu(root).unwrap().stack, [42]);
}

/// Recovery can launch with the same one-shot approval after any of the three precise faults.
#[test]
fn valid_launch_survives_fetch_underflow_and_output_preflight_failures() {
    for cause in [0x60, 0x31, 0x30] {
        let code = image(&[0xe0300001], usize::from(cause != 0x31));
        let recovery = image(&[0xe0300001], 1);
        let child = image(&[0x0400002a], 0);
        let (mut m, d) = machine(&[], 0);
        let launch = m
            .approve_domain_launch(
                [],
                ContextSpec::worker(20, 20, 20, 0),
                None,
                &child,
                "run",
                &[],
                Config::default(),
            )
            .unwrap();
        let permits = [permission(Power::CreateDomain, Scope::Launch(launch))];
        m.contexts.provision_authority(d, permits, permits).unwrap();
        let args = if cause == 0x31 {
            vec![]
        } else {
            vec![launch.raw()]
        };
        let w = m
            .provision(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &args,
                Config {
                    operand_bytes: if cause == 0x30 { 8 } else { 128 },
                    ..Config::default()
                },
            )
            .unwrap();
        let h = m
            .provision(
                d,
                ContextSpec::worker(2, 2, 2, 0).with_role(Role::Recovery),
                &recovery,
                "run",
                &[launch.raw()],
                Config::default(),
            )
            .unwrap();
        m.contexts.provision_route(Route::Fault(d), h).unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        if cause == 0x60 {
            m.inject_fetch_failure(w, 0).unwrap();
        }
        preserved_fault(&mut m, w, cause, &args);
        assert_eq!(m.contexts.current(0), Some(h));
        instruction(&mut m, h, 0);
        let result = &m.cpu(h).unwrap().stack;
        assert_eq!(result[1], 0, "cause {cause:x} consumed the launch");
        let root = m.created_domain_root(result[0]).unwrap();
        assert_eq!(m.contexts.state(root), Some(State::Suspended));
        assert_eq!(m.cpu(w).unwrap().pc, 0);
        assert_eq!(m.cpu(w).unwrap().stack, args);
    }
}

/// Assignment opens timer MMIO across IRQs, withdrawal closes it, and replay cannot reopen it.
#[test]
fn device_assignment_and_withdrawal_have_real_effects_across_irqs() {
    // Keep exact original operands for an explicit replay after assignment.
    let code = image(
        &[
            0x20000001, 0x20000002, 0x20000003, 0xe0300060, 0x02000001, 0xe0300061, 0x20000001,
            0x20000002, 0x20000003, 0xe0300060,
        ],
        4,
    );
    let irq = handler();
    let (mut m, d) = machine(&[Power::Devices], 0);
    let bank = m.provision_bank(Bank::Timer);
    let approval = m
        .approve_bank_assignment(bank, d, 0..24, BankRights::READ)
        .unwrap();
    let args = [CANARY, bank, d.raw(), approval];
    let w = provision(&mut m, d, &code, &args, 1);
    m.contexts.bootstrap(0, w).unwrap();
    let (h, ctl) = install_irq(&mut m, d, &irq);
    for pc in [0, 4, 8] {
        instruction(&mut m, w, pc);
    }
    interrupt(&mut m, w, h, ctl);
    instruction(&mut m, w, 12);
    let assignment = m.cpu(w).unwrap().stack[4];
    assert_ne!(assignment, 0);
    assert_eq!(m.cpu(w).unwrap().stack[5], 0);
    assert_eq!(
        m.devices.read(d.raw(), assignment, 16, 8),
        Ok(TIMER_FREQUENCY_HZ)
    );
    interrupt(&mut m, w, h, ctl);
    assert_eq!(
        m.devices.read(d.raw(), assignment, 16, 8),
        Ok(TIMER_FREQUENCY_HZ)
    );
    for pc in [16, 20] {
        instruction(&mut m, w, pc);
    }
    assert_eq!(
        m.cpu(w).unwrap().stack,
        [CANARY, bank, d.raw(), approval, 0]
    );
    assert_eq!(
        m.devices.read(d.raw(), assignment, 16, 8),
        Err(AccessError::Denied)
    );
    for pc in [24, 28, 32, 36] {
        instruction(&mut m, w, pc);
    }
    assert_eq!(
        m.cpu(w).unwrap().stack,
        [CANARY, bank, d.raw(), approval, 0, 0, 1]
    );
}

/// Growth preserves the original word and exposes zeroed samples in the new page; replay refuses.
#[test]
fn memory_growth_plan_preserves_prefix_zeroes_suffix_and_cannot_replay_after_irq() {
    let code = image(
        &[
            0x20000001, 0x04000001, 0x04000002, 0x20000002, 0xe0300030, 0x20000001, 0x04000001,
            0x04000002, 0x20000002, 0xe0300030,
        ],
        3,
    );
    let irq = handler();
    let (mut m, d) = machine(&[], 2);
    let actor = m.memory_domain(d).unwrap();
    let mem = m
        .ownership_mut()
        .create_memory(actor, AddressWidth::I32, 1, 2, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(actor, mem, Rights::RW)
        .unwrap();
    m.ownership_mut()
        .store(actor, binding, 0, 0, Width::B8, false, CANARY)
        .unwrap();
    let plan = m
        .plan_backing(d, mem, Allocation::Grow { old: 1, new: 2 })
        .unwrap();
    let w = provision(&mut m, d, &code, &[CANARY, mem.raw(), plan], 1);
    m.contexts.bootstrap(0, w).unwrap();
    let (h, ctl) = install_irq(&mut m, d, &irq);
    for pc in [0, 4, 8, 12] {
        instruction(&mut m, w, pc);
    }
    interrupt(&mut m, w, h, ctl);
    assert_eq!(m.ownership_mut().size(actor, binding).unwrap(), 1);
    instruction(&mut m, w, 16);
    assert_eq!(m.cpu(w).unwrap().stack, [CANARY, mem.raw(), plan, 0]);
    assert_eq!(m.ownership_mut().size(actor, binding).unwrap(), 2);
    interrupt(&mut m, w, h, ctl);
    assert_eq!(
        m.ownership_mut()
            .load(actor, binding, 0, 0, Width::B8, false)
            .unwrap(),
        CANARY
    );
    for address in [65536, 131064] {
        assert_eq!(
            m.ownership_mut()
                .load(actor, binding, address, 0, Width::B8, false)
                .unwrap(),
            0
        );
    }
    for pc in [20, 24, 28, 32, 36] {
        instruction(&mut m, w, pc);
    }
    assert_eq!(m.cpu(w).unwrap().stack, [CANARY, mem.raw(), plan, 0, 1]);
    assert_eq!(m.ownership_mut().size(actor, binding).unwrap(), 2);
}
