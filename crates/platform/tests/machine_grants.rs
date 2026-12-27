//! Native grant requests and the mappings they authorize. A mapped mailbox carries
//! handle values between domains; only the protected grant operations confer access.

use c1_cpu::Config;
use c1_isa::{Function, Image, Memory, Ty};
use c1_platform::ownership::{AddressWidth, Rights, Width};
use c1_platform::{contexts::*, devices::Devices, machine::*};

#[path = "support/irq.rs"]
mod irq;

const ISSUE: u32 = 0xe0300040;
const DELEGATE: u32 = 0xe0300041;
const MAP: u32 = 0xe0300042;
const RELEASE: u32 = 0xe0300043;
const REVOKE: u32 = 0xe0300044;

/// Wraps raw request words in a `run` entry with 64-bit input slots and one declared memory.
fn image(words: &[u32], params: usize) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    let mut function = Function {
        peak: 12,
        ..Default::default()
    };
    function.sig.params = vec![Ty::I64; params];
    image.functions.push(function);
    image.exports.insert("run".into(), 0);
    image.memories.push(Memory {
        min: 1,
        ..Default::default()
    });
    image
}

/// Null handles return the prescribed result shape, preserve the stack prefix and advance the PC.
#[test]
fn null_objects_refuse_without_fault_or_disclosure() {
    for (word, inputs, expected) in [
        (ISSUE, 5, &[99, 0, 1][..]),
        (DELEGATE, 5, &[99, 0, 1]),
        (MAP, 6, &[99, 1]),
        (RELEASE, 3, &[99, 1]),
        (REVOKE, 1, &[99, 1]),
    ] {
        let code = image(&[word], inputs + 1);
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        m.memory_domain(d).unwrap();
        let mut args = vec![0; inputs + 1];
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
        assert_eq!(m.cpu(w).unwrap().stack, expected);
        assert_eq!(m.cpu(w).unwrap().pc, 4);
    }
}

/// Advances through operand setup, requiring every step to execute the expected context's next PC.
fn instructions(m: &mut Machine<'_>, who: ContextId, count: usize) {
    for _ in 0..count {
        let pc = m.cpu(who).unwrap().pc;
        assert_eq!(m.step().unwrap(), Step::Instruction { context: who, pc });
    }
}

/// Enables core-zero interrupt control only for the interrupted variant of a scenario.
fn irq_permissions(enabled: bool) -> Vec<Permission> {
    if enabled {
        vec![Permission {
            power: Power::InterruptEnable,
            scope: Scope::Core(0),
        }]
    } else {
        vec![]
    }
}

/// Runs a request at the recorded PC, optionally checking a full IRQ round trip on either side.
fn checked_commit(m: &mut Machine<'_>, who: ContextId, irq: Option<&irq::Probe>) {
    let pc = m.cpu(who).unwrap().pc;
    let step = match irq {
        Some(irq) => irq.around(m),
        None => m.step().unwrap(),
    };
    assert_eq!(step, Step::Instruction { context: who, pc });
}

/// Requires the next native handoff to transfer to the named context, not merely return success.
fn handoff(m: &mut Machine<'_>, from: ContextId, to: ContextId) {
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred { from, to })
    );
}

/// Missing policy, excess rights or an overflowing extent returns a null grant without pinning any pages.
#[test]
fn issue_requires_current_recipient_policy_and_does_not_truncate_rights() {
    for (authorize, bits, count) in [
        (false, 1, 1),
        (true, 3, 1),
        (true, 0x100000001, 1),
        (true, 1, u64::MAX),
    ] {
        let code = image(&[ISSUE], 5);
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let a = c.provision_domain([]).unwrap();
        let b = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let owner = m.memory_domain(a).unwrap();
        m.memory_domain(b).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(owner, AddressWidth::I32, 1, 1, true)
            .unwrap();
        if authorize {
            m.allow_grants(a, b, Rights::READ).unwrap();
        }
        let args = [mem.raw(), 0, count, b.raw(), bits];
        let w = m
            .provision(
                a,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &args,
                Config::default(),
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        instructions(&mut m, w, 1);
        assert_eq!(m.cpu(w).unwrap().stack, [0, 1]);
        m.ownership_mut().surrender(owner, mem, 0).unwrap();
    }
}

/// Revoking one grant does not let a different grant release the mapping slot associated with it.
#[test]
fn release_requires_the_exact_grant_even_after_revocation() {
    release_after_revocation(false);
}

/// The revoked mapping can still be released by exact handle with IRQ returns before and after the request.
#[test]
fn release_commit_survives_two_sided_irqs_after_revocation() {
    release_after_revocation(true);
}

/// Leaves a revoked mapping in place, then compares release using the replacement and original grant IDs.
fn release_after_revocation(with_irq: bool) {
    let code = image(&[RELEASE, 0x02000001, RELEASE], 6);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain(irq_permissions(with_irq)).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
    let actor = m.memory_domain(d).unwrap();
    let o = m.ownership_mut();
    let owner = o.provision_domain().unwrap();
    let mem = o
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let win = o.create_window(actor, AddressWidth::I32, 1).unwrap();
    let old = o.issue(owner, mem, 0, 1, actor, Rights::READ).unwrap();
    let next = o.issue(owner, mem, 0, 1, actor, Rights::READ).unwrap();
    o.map_window(actor, win, 0, old, 0, 1, Rights::READ)
        .unwrap();
    o.revoke(owner, old).unwrap();
    let args = [win.raw(), 0, old.raw(), win.raw(), 0, next.raw()];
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
    let irq = with_irq.then(|| irq::Probe::install(&mut m, d));
    instructions(&mut m, w, 1);
    assert_eq!(m.cpu(w).unwrap().stack, [win.raw(), 0, old.raw(), 1]);
    assert!(
        m.ownership_mut()
            .map_window(actor, win, 0, next, 0, 1, Rights::READ)
            .is_err()
    );
    instructions(&mut m, w, 1);
    checked_commit(&mut m, w, irq.as_ref());
    assert_eq!(m.cpu(w).unwrap().stack, [0]);
    m.ownership_mut()
        .map_window(actor, win, 0, next, 0, 1, Rights::READ)
        .unwrap();
}

/// The receiver reads through the delegated mapping until the sender revokes the original grant.
#[test]
fn native_grants_pass_through_a_mailbox_and_revoke_the_derived_mapping() {
    mailbox_grants(false);
}

/// IRQ round trips leave the mailbox chain intact, including the receiver's precise post-revoke load fault.
#[test]
fn issue_delegate_map_and_revoke_commits_survive_two_sided_irqs() {
    mailbox_grants(true);
}

/// Runs a native sender, relay and receiver through a shared mailbox and a separately granted payload page.
fn mailbox_grants(with_irq: bool) {
    const YIELD: u32 = 0xe0310000;
    const DROP: u32 = 0x02000001;
    const ZERO: u32 = 0x04000000;
    const ONE: u32 = 0x04000001;
    const LOAD: u32 = 0x41000000;
    const STORE: u32 = 0x4f000000;
    // The sender publishes a fresh grant ID at byte 0; the relay publishes its derivative at byte 8.
    let send = image(&[ISSUE, DROP, STORE, YIELD, ZERO, LOAD, REVOKE, YIELD], 6);
    let relay = image(
        &[
            ZERO, LOAD, ZERO, ONE, 0x20000000, ONE, DELEGATE, DROP, STORE, YIELD, YIELD,
        ],
        2,
    );
    let mut receive = image(
        &[
            0x04000008, LOAD, ZERO, ONE, ONE, MAP, ZERO, 0x40010000, YIELD, ZERO, 0x40010000,
        ],
        2,
    );
    receive.memories.push(receive.memories[0].clone());
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let a = c.provision_domain(irq_permissions(with_irq)).unwrap();
    let b = c.provision_domain([]).unwrap();
    let d = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
    let dest = m.memory_domain(d).unwrap();
    let owner = m.memory_domain(a).unwrap();
    let middle = m.memory_domain(b).unwrap();
    m.allow_grants(a, b, Rights::RW).unwrap();
    m.allow_grants(b, d, Rights::READ).unwrap();
    let o = m.ownership_mut();
    let mailbox = o
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let outgoing = o.bind_memory(owner, mailbox, Rights::RW).unwrap();
    let mut inbox = |holder| {
        let w = o.create_window(holder, AddressWidth::I32, 1).unwrap();
        let g = o.issue(owner, mailbox, 0, 1, holder, Rights::RW).unwrap();
        o.map_window(holder, w, 0, g, 0, 1, Rights::RW).unwrap();
        o.bind_window(holder, w, Rights::RW).unwrap()
    };
    let relay_box = inbox(middle);
    let incoming = inbox(dest);
    let payload = o
        .create_memory(owner, AddressWidth::I32, 1, 1, true)
        .unwrap();
    let own = o.bind_memory(owner, payload, Rights::RW).unwrap();
    o.store(owner, own, 0, 0, Width::B4, false, 42).unwrap();
    let window = o.create_window(dest, AddressWidth::I32, 1).unwrap();
    let data = o.bind_window(dest, window, Rights::READ).unwrap();
    let spec = |n| ContextSpec::worker(n, n, n, 0);
    let x = m
        .provision_mapped(
            a,
            spec(1),
            &send,
            "run",
            &[0, payload.raw(), 0, 1, b.raw(), 3],
            Config::default(),
            &[outgoing],
        )
        .unwrap();
    let y = m
        .provision_mapped(
            b,
            spec(2),
            &relay,
            "run",
            &[d.raw(), 8],
            Config::default(),
            &[relay_box],
        )
        .unwrap();
    let z = m
        .provision_mapped(
            d,
            spec(3),
            &receive,
            "run",
            &[window.raw(), 0],
            Config::default(),
            &[incoming, data],
        )
        .unwrap();
    for (from, to) in [(x, y), (y, z), (z, x)] {
        m.contexts
            .provision_route(Route::Scheduler(from), to)
            .unwrap();
    }
    m.contexts.bootstrap(0, x).unwrap();
    let irq = with_irq.then(|| irq::Probe::install(&mut m, a));
    checked_commit(&mut m, x, irq.as_ref());
    let original = m.cpu(x).unwrap().stack[1];
    assert_ne!(original, 0);
    assert_eq!(m.cpu(x).unwrap().stack, [0, original, 0]);
    instructions(&mut m, x, 2);
    handoff(&mut m, x, y);
    instructions(&mut m, y, 6);
    checked_commit(&mut m, y, irq.as_ref());
    let derived = m.cpu(y).unwrap().stack[2];
    assert_ne!(derived, 0);
    assert_ne!(derived, original);
    instructions(&mut m, y, 2);
    handoff(&mut m, y, z);
    instructions(&mut m, z, 5);
    checked_commit(&mut m, z, irq.as_ref());
    instructions(&mut m, z, 2);
    assert_eq!(m.cpu(z).unwrap().stack, [0, 42]);
    assert!(m.ownership_mut().surrender(owner, payload, 0).is_err());
    handoff(&mut m, z, x);
    instructions(&mut m, x, 2);
    checked_commit(&mut m, x, irq.as_ref());
    assert_eq!(m.cpu(x).unwrap().stack, [0, 0]);
    m.ownership_mut().surrender(owner, payload, 0).unwrap();
    handoff(&mut m, x, y);
    handoff(&mut m, y, z);
    instructions(&mut m, z, 1);
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("revoked load succeeded")
    };
    assert_eq!((fault.cause, fault.info0, fault.info1 as u32), (0x24, 0, 1));
    assert_eq!(m.cpu(z).unwrap().stack, [0, 42, 0, 0]);
}
