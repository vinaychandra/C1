use c1_cpu::Config;
use c1_isa::{Function, Image, Memory};
use c1_platform::ownership::{AddressWidth, BindingId, GrantId, Rights, WaitWidth, WindowId};
use c1_platform::{contexts::*, devices::Devices, machine::*};

fn image() -> Image {
    let mut code = Image {
        words: vec![0x04000000, 0x40010000], // zero; actual load from local memory 1
        ..Default::default()
    };
    code.functions.push(Function {
        peak: 8,
        ..Default::default()
    });
    code.exports.insert("run".into(), 0);
    code.memories = vec![
        Memory {
            min: 1,
            ..Default::default()
        };
        2
    ];
    code
}

struct Fixture<'a> {
    machine: Machine<'a>,
    owner: c1_platform::ownership::DomainId,
    borrower: c1_platform::ownership::DomainId,
    grant: GrantId,
    memory: c1_platform::ownership::MemoryId,
    window: WindowId,
    binding: BindingId,
    sender: ContextId,
    waiter: ContextId,
}

fn unbooted_fixture(code: &Image) -> Fixture<'_> {
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let a = contexts.provision_domain([]).unwrap();
    let b = contexts.provision_domain([]).unwrap();
    let mut machine = Machine::with_memory(contexts, Devices::new(1, 0).unwrap(), 1);
    let owner = machine.memory_domain(a).unwrap();
    let borrower = machine.memory_domain(b).unwrap();
    let o = machine.ownership_mut();
    let mem = o
        .create_memory(owner, AddressWidth::I32, 1, 1, true)
        .unwrap();
    let own = o.bind_memory(owner, mem, Rights::RW).unwrap();
    let window = o.create_window(borrower, AddressWidth::I32, 1).unwrap();
    let grant = o.issue(owner, mem, 0, 1, borrower, Rights::RW).unwrap();
    o.map_window(borrower, window, 0, grant, 0, 1, Rights::RW)
        .unwrap();
    let binding = o.bind_window(borrower, window, Rights::RW).unwrap();
    let sender = machine
        .provision_mapped(
            a,
            ContextSpec::worker(1, 1, 1, 0),
            code,
            "run",
            &[],
            Config::default(),
            &[own, own],
        )
        .unwrap();
    let waiter = machine
        .provision_mapped(
            b,
            ContextSpec::worker(2, 2, 2, 0),
            code,
            "run",
            &[],
            Config::default(),
            &[binding, binding],
        )
        .unwrap();
    Fixture {
        machine,
        owner,
        borrower,
        grant,
        memory: mem,
        window,
        binding,
        sender,
        waiter,
    }
}

fn fixture(code: &Image) -> Fixture<'_> {
    let mut f = unbooted_fixture(code);
    let (w, s) = (f.waiter, f.sender);
    boot_waiters(&mut f, [(w, s), (s, w)]);
    f
}

fn boot_waiters(f: &mut Fixture<'_>, routes: impl IntoIterator<Item = (ContextId, ContextId)>) {
    for (from, to) in routes {
        f.machine
            .contexts
            .provision_route(Route::Scheduler(from), to)
            .unwrap();
    }
    f.machine.contexts.bootstrap(0, f.waiter).unwrap();
}

fn switch(f: &mut Fixture<'_>, from: ContextId, to: ContextId) {
    assert_eq!(
        f.machine.contexts.yield_now(0),
        Transition::Transferred { from, to }
    );
}

#[test]
fn revoke_commits_before_notify_and_delivery_faults_at_original_index() {
    let code = image();
    let mut f = fixture(&code);
    let (w, s) = (f.waiter, f.sender);
    assert_eq!(
        f.machine.runtime_wait(1, 8, WaitWidth::I64, 0, -1).unwrap(),
        Step::Waiting { context: w }
    );
    f.machine.ownership_mut().revoke(f.owner, f.grant).unwrap();
    switch(&mut f, w, s);
    assert_eq!(
        f.machine.runtime_notify(0, 8, 1).unwrap(),
        Step::WaitResult {
            context: s,
            result: 0
        }
    );
    switch(&mut f, s, w);
    let Step::Fault { fault, .. } = f.machine.step().unwrap() else {
        panic!("revoked wait returned a Wasm result")
    };
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1 as u32),
        (0, 0x24, 8, 1)
    );
    assert!(f.machine.cpu(w).unwrap().stack.is_empty());
}

#[test]
fn mismatch_zero_timeout_and_clock_delivery_do_not_execute_instructions() {
    let code = image();
    let mut f = fixture(&code);
    let w = f.waiter;
    for (expected, timeout, result) in [(1, 0, 1), (0, 0, 2)] {
        assert_eq!(
            f.machine
                .runtime_wait(1, 0, WaitWidth::I32, expected, timeout)
                .unwrap(),
            Step::WaitResult { context: w, result }
        );
    }
    assert_eq!(
        f.machine.runtime_wait(1, 0, WaitWidth::I32, 0, 10).unwrap(),
        Step::Waiting { context: w }
    );
    assert!(f.machine.runtime_wait(1, 0, WaitWidth::I32, 1, 0).is_err());
    assert!(f.machine.runtime_notify(1, 0, 1).is_err());
    f.machine.runtime_advance_time(9).unwrap();
    assert_eq!(f.machine.step().unwrap(), Step::Waiting { context: w });
    f.machine.runtime_advance_time(10).unwrap();
    assert!(f.machine.runtime_advance_time(9).is_err());
    assert_eq!(
        f.machine.step().unwrap(),
        Step::WaitResult {
            context: w,
            result: 2
        }
    );
    assert_eq!(f.machine.cpu(w).unwrap().pc, 0);
    assert!(f.machine.cpu(w).unwrap().stack.is_empty());
    assert_eq!(
        f.machine.step().unwrap(),
        Step::Instruction { context: w, pc: 0 }
    );
}

#[test]
fn stale_wait_is_not_rescued_by_replacement_grant_or_notify() {
    let code = image();
    let mut f = fixture(&code);
    let (w, s) = (f.waiter, f.sender);
    f.machine.runtime_wait(1, 0, WaitWidth::I32, 0, -1).unwrap();
    let o = f.machine.ownership_mut();
    let replacement = o
        .issue(f.owner, f.memory, 0, 1, f.borrower, Rights::RW)
        .unwrap();
    o.revoke(f.owner, f.grant).unwrap();
    o.release_slot(f.borrower, f.window, 0, f.grant).unwrap();
    o.map_window(f.borrower, f.window, 0, replacement, 0, 1, Rights::RW)
        .unwrap();
    // The new mapping is usable, but the old wait's committed fault survives.
    assert_eq!(
        o.load(
            f.borrower,
            f.binding,
            0,
            0,
            c1_platform::ownership::Width::B4,
            false
        )
        .unwrap(),
        0
    );
    switch(&mut f, w, s);
    assert_eq!(
        f.machine.runtime_notify(0, 0, 1).unwrap(),
        Step::WaitResult {
            context: s,
            result: 0
        }
    );
    switch(&mut f, s, w);
    let Step::Fault { fault, .. } = f.machine.step().unwrap() else {
        panic!("stale wait completed normally")
    };
    assert_eq!((fault.cause, fault.info1 as u32), (0x24, 1));
}

#[test]
fn timeout_and_notify_are_first_commit_wins() {
    for timeout_first in [false, true] {
        let code = image();
        let mut f = fixture(&code);
        let (w, s) = (f.waiter, f.sender);
        f.machine.runtime_wait(1, 0, WaitWidth::I32, 0, 10).unwrap();
        switch(&mut f, w, s);
        if timeout_first {
            f.machine.runtime_advance_time(10).unwrap();
        }
        assert_eq!(
            f.machine.runtime_notify(0, 0, 1).unwrap(),
            Step::WaitResult {
                context: s,
                result: u32::from(!timeout_first)
            }
        );
        f.machine.runtime_advance_time(10).unwrap();
        f.machine.ownership_mut().revoke(f.owner, f.grant).unwrap();
        switch(&mut f, s, w);
        assert_eq!(
            f.machine.step().unwrap(),
            Step::WaitResult {
                context: w,
                result: if timeout_first { 2 } else { 0 }
            }
        );
    }
}

#[test]
fn invalid_local_index_refuses_without_consuming_or_registering() {
    let code = image();
    let mut f = fixture(&code);
    assert!(f.machine.runtime_wait(2, 0, WaitWidth::I32, 0, -1).is_err());
    assert!(f.machine.runtime_notify(2, 0, 1).is_err());
    assert_eq!(
        f.machine.step().unwrap(),
        Step::Instruction {
            context: f.waiter,
            pc: 0
        }
    );
}

#[test]
fn revoked_registration_and_notify_deliver_real_faults() {
    for notify in [false, true] {
        let code = image();
        let mut f = fixture(&code);
        f.machine.ownership_mut().revoke(f.owner, f.grant).unwrap();
        let step = if notify {
            f.machine.runtime_notify(1, 8, 1)
        } else {
            f.machine.runtime_wait(1, 8, WaitWidth::I32, 0, -1)
        }
        .unwrap();
        let Step::Fault { fault, .. } = step else {
            panic!("revoked service did not fault")
        };
        assert_eq!((fault.cause, fault.info0, fault.info1 as u32), (0x24, 8, 1));
        assert!(f.machine.cpu(f.waiter).unwrap().stack.is_empty());
    }
}

#[test]
fn notify_commits_before_revoke_then_real_load_faults() {
    let code = image();
    let mut f = fixture(&code);
    let (w, s) = (f.waiter, f.sender);
    assert_eq!(
        f.machine.runtime_wait(1, 0, WaitWidth::I32, 0, -1).unwrap(),
        Step::Waiting { context: w }
    );
    assert_eq!(f.machine.step().unwrap(), Step::Waiting { context: w });
    switch(&mut f, w, s);
    assert_eq!(
        f.machine.runtime_notify(0, 0, 1).unwrap(),
        Step::WaitResult {
            context: s,
            result: 1
        }
    );
    f.machine.ownership_mut().revoke(f.owner, f.grant).unwrap();
    switch(&mut f, s, w);
    assert_eq!(
        f.machine.step().unwrap(),
        Step::WaitResult {
            context: w,
            result: 0
        }
    );
    assert_eq!(f.machine.cpu(w).unwrap().pc, 0);
    assert!(f.machine.cpu(w).unwrap().stack.is_empty());
    assert_eq!(
        f.machine.step().unwrap(),
        Step::Instruction { context: w, pc: 0 }
    );
    let Step::Fault { fault, .. } = f.machine.step().unwrap() else {
        panic!("revoked actual load succeeded");
    };
    assert_eq!((fault.cause, fault.info0, fault.info1 as u32), (0x24, 0, 1));
}

fn two_registered_waiters(code: &Image) -> (Fixture<'_>, ContextId) {
    let mut f = unbooted_fixture(code);
    let domain = f.machine.contexts.provision_domain([]).unwrap();
    let borrower = f.machine.memory_domain(domain).unwrap();
    let o = f.machine.ownership_mut();
    let window = o.create_window(borrower, AddressWidth::I32, 1).unwrap();
    let grant = o
        .issue(f.owner, f.memory, 0, 1, borrower, Rights::RW)
        .unwrap();
    o.map_window(borrower, window, 0, grant, 0, 1, Rights::RW)
        .unwrap();
    let binding = o.bind_window(borrower, window, Rights::RW).unwrap();
    let second = f
        .machine
        .provision_mapped(
            domain,
            ContextSpec::worker(3, 3, 3, 0),
            code,
            "run",
            &[],
            Config::default(),
            &[binding, binding],
        )
        .unwrap();
    let (first, sender) = (f.waiter, f.sender);
    boot_waiters(&mut f, [(first, sender), (sender, second), (second, first)]);

    // Both local memory 1 mappings resolve to the same backing offset as the
    // sender's local memory 0, but have distinct authorizing grants.
    register_waiter(&mut f, first);
    switch(&mut f, first, sender);
    switch(&mut f, sender, second);
    register_waiter(&mut f, second);
    switch(&mut f, second, first);
    assert_eq!(f.machine.step().unwrap(), Step::Waiting { context: first });
    switch(&mut f, first, sender);
    (f, second)
}

fn register_waiter(f: &mut Fixture<'_>, context: ContextId) {
    assert_eq!(
        f.machine.runtime_wait(1, 0, WaitWidth::I32, 0, -1).unwrap(),
        Step::Waiting { context }
    );
    assert_eq!(f.machine.step().unwrap(), Step::Waiting { context });
}

fn notify_one(f: &mut Fixture<'_>) {
    assert_eq!(
        f.machine.runtime_notify(0, 0, 1).unwrap(),
        Step::WaitResult {
            context: f.sender,
            result: 1
        }
    );
}

fn assert_notified(f: &mut Fixture<'_>, context: ContextId) {
    assert_eq!(
        f.machine.step().unwrap(),
        Step::WaitResult { context, result: 0 }
    );
    let cpu = f.machine.cpu(context).unwrap();
    assert_eq!(cpu.pc, 0);
    assert!(cpu.stack.is_empty());
}

fn assert_revoked(f: &mut Fixture<'_>, context: ContextId, pc: u64) {
    let Step::Fault {
        context: actual,
        fault,
        ..
    } = f.machine.step().unwrap()
    else {
        panic!("expected GRANT_REVOKED at PC {pc}");
    };
    assert_eq!(actual, context);
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1 as u32),
        (pc, 0x24, 0, 1)
    );
}

#[test]
fn g2_revoke_first_waiter_preserves_notify_budget_for_second() {
    let code = image();
    let (mut f, second) = two_registered_waiters(&code);
    let (first, sender) = (f.waiter, f.sender);

    f.machine.ownership_mut().revoke(f.owner, f.grant).unwrap();
    notify_one(&mut f);

    switch(&mut f, sender, second);
    assert_notified(&mut f, second);
    switch(&mut f, second, first);
    assert_revoked(&mut f, first, 0);
    assert!(f.machine.cpu(first).unwrap().stack.is_empty());
}

#[test]
fn g2_notify_first_waiter_survives_revoke_but_native_load_faults() {
    let code = image();
    let (mut f, second) = two_registered_waiters(&code);
    let (first, sender) = (f.waiter, f.sender);

    notify_one(&mut f);
    f.machine.ownership_mut().revoke(f.owner, f.grant).unwrap();

    switch(&mut f, sender, second);
    assert_eq!(f.machine.step().unwrap(), Step::Waiting { context: second });
    switch(&mut f, second, first);
    assert_notified(&mut f, first);

    // A separate notification still reaches the second registrant.
    switch(&mut f, first, sender);
    notify_one(&mut f);
    switch(&mut f, sender, second);
    assert_notified(&mut f, second);
    switch(&mut f, second, first);

    assert_eq!(
        f.machine.step().unwrap(),
        Step::Instruction {
            context: first,
            pc: 0
        }
    );
    assert_revoked(&mut f, first, 4);
}
