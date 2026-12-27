//! Native device-bank requests, from one-shot approval to register access and withdrawal.
//! The timer's frequency register provides a direct check of which assignment is live.

use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{contexts::*, devices::*, machine::*};
#[path = "support/irq.rs"]
mod irq;

/// Builds a native `run` entry with one 64-bit slot per request argument.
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

/// A timer read returns the modeled frequency until withdrawal, with IRQs around assignment and withdrawal.
#[test]
fn native_assignment_uses_real_timer_and_withdraws_access() {
    let code = image(
        &[
            0x20000000, 0x20000001, 0x20000002, 0xe0300060,
            0x02000001, // drop status, keep assignment
            0x20000003, 0x04000010, 0xe0330003, // read timer frequency
            0x02000002, // drop read value/status
            0xe0300061,
        ],
        3,
    );
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts
        .provision_domain([
            management(),
            Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            },
        ])
        .unwrap();
    let mut machine = Machine::new(contexts, Devices::new(2, 0).unwrap());
    let bank = machine.provision_bank(Bank::Timer);
    let approval = machine
        .approve_bank_assignment(bank, owner, 0..24, BankRights::READ)
        .unwrap();
    let worker = machine
        .provision(
            owner,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[bank, owner.raw(), approval],
            Config::default(),
        )
        .unwrap();
    machine.contexts.bootstrap(0, worker).unwrap();
    let irq = irq::Probe::install(&mut machine, owner);
    for _ in 0..3 {
        machine.step().unwrap();
    }
    irq.around(&mut machine);
    let assignment = machine.cpu(worker).unwrap().stack[3];
    assert_ne!(assignment, 0);
    assert_eq!(machine.cpu(worker).unwrap().stack[4], 0);
    assert_eq!(
        machine.devices.read(owner.raw(), assignment, 16, 8),
        Ok(TIMER_FREQUENCY_HZ)
    );
    for _ in 0..4 {
        machine.step().unwrap();
    }
    assert_eq!(
        &machine.cpu(worker).unwrap().stack[4..],
        &[TIMER_FREQUENCY_HZ, 0]
    );
    machine.step().unwrap();
    irq.around(&mut machine);
    assert_eq!(machine.cpu(worker).unwrap().stack[3], 0);
    assert_eq!(
        machine.devices.read(owner.raw(), assignment, 16, 8),
        Err(AccessError::Denied)
    );
}

/// Grants device management across domains so the caller can act for a separate bank owner.
fn management() -> Permission {
    Permission {
        power: Power::Devices,
        scope: Scope::AllDomains,
    }
}

/// Retiring the owner denies both an existing boot assignment and a pending approval for that owner.
#[test]
fn native_domain_retirement_closes_boot_assignments_and_stales_approval() {
    let code = image(
        &[
            0x20000001, 0xe0300004, 0x20000000, 0x20000001, 0x20000002, 0xe0300060,
        ],
        3,
    );
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts.provision_domain([]).unwrap();
    let manager = contexts
        .provision_domain([
            management(),
            Permission {
                power: Power::Terminate,
                scope: Scope::AllDomains,
            },
        ])
        .unwrap();
    let mut machine = Machine::new(contexts, Devices::new(2, 0).unwrap());
    let bank = machine.provision_bank(Bank::Timer);
    let approval = machine
        .approve_bank_assignment(bank, owner, 0..24, BankRights::READ_WRITE)
        .unwrap();
    let assignment = machine
        .devices
        .assign_bank(Bank::Timer, owner.raw(), 0..24, BankRights::READ_WRITE)
        .unwrap();
    let worker = machine
        .provision(
            manager,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[bank, owner.raw(), approval],
            Config::default(),
        )
        .unwrap();
    machine.contexts.bootstrap(0, worker).unwrap();
    for _ in 0..6 {
        machine.step().unwrap();
    }
    assert_eq!(&machine.cpu(worker).unwrap().stack[3..], &[0, 0, 1]);
    assert_eq!(
        machine.devices.read(owner.raw(), assignment, 16, 8),
        Err(AccessError::Denied)
    );
}

/// Bad operands or missing authority return a null handle and leave the timer assignable.
#[test]
fn native_assign_rejects_denied_high_bits_and_mismatched_owner_without_reserving_bank() {
    let code = image(&[0x20000000, 0x20000001, 0x20000002, 0xe0300060], 3);
    for case in 0..8 {
        let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let owner = contexts.provision_domain([]).unwrap();
        let actor = contexts
            .provision_domain(if case == 0 {
                vec![]
            } else if case == 7 {
                vec![Permission {
                    power: Power::Devices,
                    scope: Scope::Core(0),
                }]
            } else {
                vec![management()]
            })
            .unwrap();
        let mut machine = Machine::new(contexts, Devices::new(2, 0).unwrap());
        let bank = machine.provision_bank(Bank::Timer);
        let approval = machine
            .approve_bank_assignment(bank, owner, 8..24, BankRights::READ)
            .unwrap();
        let mut args = [bank, owner.raw(), approval];
        match case {
            1 => args[0] ^= 1 << 63,
            2 => args[1] |= 1 << 63,
            3 => args[2] ^= 1 << 63,
            4 => args[1] = actor.raw(),
            5 => args[2] = 0,
            _ => {}
        }
        let worker = machine
            .provision(
                actor,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &args,
                Config::default(),
            )
            .unwrap();
        machine.contexts.bootstrap(0, worker).unwrap();
        if case == 6 {
            assert_eq!(
                machine.contexts.drop_authority(0, &[management()]),
                Status::Success
            );
        }
        for _ in 0..4 {
            assert!(matches!(machine.step().unwrap(), Step::Instruction { .. }));
        }
        assert_eq!(
            &machine.cpu(worker).unwrap().stack[3..],
            &[0, 1],
            "case {case}"
        );
        // Refusal must not reserve ownership or perform register writes.
        assert!(
            machine
                .devices
                .assign_bank(Bank::Timer, actor.raw(), 0..24, BankRights::READ_WRITE)
                .is_some()
        );
    }
}

/// Adding high bits to an assignment handle leaves the genuine handle readable until exact withdrawal.
#[test]
fn native_high_assignment_bits_do_not_withdraw_low_reference() {
    let code = image(
        &[
            0x20000000, 0x20000001, 0x20000002, 0xe0300060, 0x20000003, 0xe0300061, 0x20000004,
            0xe0300061,
        ],
        4,
    );
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts.provision_domain([management()]).unwrap();
    let mut machine = Machine::new(contexts, Devices::new(2, 0).unwrap());
    let bank = machine.provision_bank(Bank::Timer);
    let approval = machine
        .approve_bank_assignment(bank, owner, 0..24, BankRights::READ)
        .unwrap();
    let worker = machine
        .provision(
            owner,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[bank, owner.raw(), approval, (1 << 63) | 1],
            Config::default(),
        )
        .unwrap();
    machine.contexts.bootstrap(0, worker).unwrap();
    for _ in 0..6 {
        machine.step().unwrap();
    }
    let assignment = machine.cpu(worker).unwrap().stack[4];
    assert_eq!(assignment, 1);
    assert_eq!(machine.cpu(worker).unwrap().stack[6], 1);
    assert_eq!(
        machine.devices.read(owner.raw(), assignment, 16, 8),
        Ok(TIMER_FREQUENCY_HZ)
    );
    for _ in 0..2 {
        machine.step().unwrap();
    }
    assert_eq!(machine.cpu(worker).unwrap().stack[7], 0);
    assert_eq!(
        machine.devices.read(owner.raw(), assignment, 16, 8),
        Err(AccessError::Denied)
    );
}

/// A spent approval cannot issue twice, and the issued handle permits only its owner's approved read range.
#[test]
fn native_approval_is_one_shot_and_rights_extent_remain_exact() {
    let code = image(
        &[
            0x20000000, 0x20000001, 0x20000002, 0xe0300060, 0x20000000, 0x20000001, 0x20000002,
            0xe0300060,
        ],
        3,
    );
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts.provision_domain([management()]).unwrap();
    let foreign = contexts.provision_domain([]).unwrap();
    let mut machine = Machine::new(contexts, Devices::new(2, 0).unwrap());
    let bank = machine.provision_bank(Bank::Timer);
    let approval = machine
        .approve_bank_assignment(bank, owner, 8..24, BankRights::READ)
        .unwrap();
    let worker = machine
        .provision(
            owner,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[bank, owner.raw(), approval],
            Config::default(),
        )
        .unwrap();
    machine.contexts.bootstrap(0, worker).unwrap();
    for _ in 0..8 {
        machine.step().unwrap();
    }
    let stack = &machine.cpu(worker).unwrap().stack;
    let assignment = stack[3];
    assert_eq!(&stack[4..], &[0, 0, 1]);
    assert_eq!(
        machine.devices.read(owner.raw(), assignment, 0, 8),
        Err(AccessError::Denied)
    );
    assert_eq!(
        machine.devices.read(foreign.raw(), assignment, 16, 8),
        Err(AccessError::Denied)
    );
    assert_eq!(
        machine
            .devices
            .read(owner.raw(), assignment | (1 << 63), 16, 8),
        Err(AccessError::Denied)
    );
    assert_eq!(
        machine.devices.write(owner.raw(), assignment, 8, 8, 42),
        Err(AccessError::Denied)
    );
    assert_eq!(
        machine.devices.read(owner.raw(), assignment, 16, 8),
        Ok(TIMER_FREQUENCY_HZ)
    );
}

/// Neither a timed-out write nor loss of device authority allows withdrawal of a still-readable bank.
#[test]
fn native_withdraw_refuses_uncertain_write_and_dropped_authority() {
    let code = image(
        &[
            0x20000000, 0x20000001, 0x20000002, 0xe0300060, 0x20000003, 0xe0300061,
        ],
        3,
    );
    for uncertain in [false, true] {
        let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let owner = contexts.provision_domain([management()]).unwrap();
        let mut machine = Machine::new(contexts, Devices::new(2, 0).unwrap());
        let bank = machine.provision_bank(Bank::Timer);
        let approval = machine
            .approve_bank_assignment(bank, owner, 0..24, BankRights::READ_WRITE)
            .unwrap();
        let worker = machine
            .provision(
                owner,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &[bank, owner.raw(), approval],
                Config::default(),
            )
            .unwrap();
        machine.contexts.bootstrap(0, worker).unwrap();
        for _ in 0..4 {
            machine.step().unwrap();
        }
        let assignment = machine.cpu(worker).unwrap().stack[3];
        if uncertain {
            assert!(machine.devices.inject_write_timeout_once(assignment, 8));
            assert_eq!(
                machine.devices.write(owner.raw(), assignment, 8, 8, 42),
                Err(AccessError::Physical(PhysicalReason::Timeout))
            );
        } else {
            assert_eq!(
                machine.contexts.drop_authority(0, &[management()]),
                Status::Success
            );
        }
        for _ in 0..2 {
            machine.step().unwrap();
        }
        assert_eq!(machine.cpu(worker).unwrap().stack[5], 1);
        assert!(machine.devices.read(owner.raw(), assignment, 8, 8).is_ok());
    }
}

/// Clean withdrawal resets the timer and lets a new owner access it without reviving the old handle.
#[test]
fn native_clean_withdrawal_allows_new_owner_but_not_old_reference() {
    let code = image(
        &[
            0x20000000, 0x20000001, 0x20000002, 0xe0300060, 0x20000000, 0x20000003, 0x20000004,
            0xe0300060, 0x20000005, 0xe0300061, 0x20000000, 0x20000003, 0x20000004, 0xe0300060,
            0x20000005, 0xe0300061,
        ],
        5,
    );
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts.provision_domain([management()]).unwrap();
    let next_owner = contexts.provision_domain([]).unwrap();
    let mut machine = Machine::new(contexts, Devices::new(2, 0).unwrap());
    let bank = machine.provision_bank(Bank::Timer);
    let first = machine
        .approve_bank_assignment(bank, owner, 0..24, BankRights::READ_WRITE)
        .unwrap();
    let second = machine
        .approve_bank_assignment(bank, next_owner, 0..24, BankRights::READ_WRITE)
        .unwrap();
    let worker = machine
        .provision(
            owner,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[bank, owner.raw(), first, next_owner.raw(), second],
            Config::default(),
        )
        .unwrap();
    machine.contexts.bootstrap(0, worker).unwrap();
    for _ in 0..8 {
        machine.step().unwrap();
    }
    let old = machine.cpu(worker).unwrap().stack[5];
    assert_eq!(&machine.cpu(worker).unwrap().stack[6..], &[0, 0, 1]);
    machine.devices.write(owner.raw(), old, 8, 8, 42).unwrap();
    for _ in 0..8 {
        machine.step().unwrap();
    }
    let stack = &machine.cpu(worker).unwrap().stack;
    let new = stack[10];
    assert_eq!((stack[9], stack[11], stack[12]), (0, 0, 1));
    assert_ne!(old, new);
    assert_eq!(
        machine.devices.read(owner.raw(), old, 8, 8),
        Err(AccessError::Denied)
    );
    assert_eq!(
        machine.devices.read(next_owner.raw(), new, 8, 8),
        Ok(u64::MAX)
    );
}
