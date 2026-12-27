//! Native memory accesses across ownership, backing and mapping transitions.
//!
//! Guest loads and stores probe host-published changes such as revocation and
//! remapping. Distinct byte patterns expose stale translations and replay.

use c1_cpu::Config;
use c1_isa::{DEFAULT_FEATURES, Function, Image, Memory, Ty};
use c1_platform::{
    contexts::*,
    devices::Devices,
    machine::{Machine, Step},
    ownership::{AddressWidth, BindingId, PAGE_BYTES, Rights, Unavailable, Width},
};

const PAGE: u64 = PAGE_BYTES as u64;
const NOP: u32 = 0x01000000;
const DROP: u32 = 0x02000001;
const ZERO: u32 = 0x04000000;
const ONE: u32 = 0x04000001;
const LOAD32: u32 = 0x40000000;
const STORE32: u32 = 0x4e000000;
const STORE64: u32 = 0x4f000000;
const ATOMIC_STORE64: u32 = 0x8d000000;
const COPY_0_TO_1: u32 = 0xc2001000;
const TERMINATE: u32 = 0xe0300004;
const MAP: u32 = 0xe0300042;
const RELEASE_SLOT: u32 = 0xe0300043;
const REVOKE: u32 = 0xe0300044;
const RESOLVE: u32 = 0xe0300051;
const YIELD: u32 = 0xe0310000;
const OCCURRENCE: u32 = 0xe0320003;
const SCHEDULE: Permission = Permission {
    power: Power::Schedule,
    scope: Scope::AllDomains,
};

/// Builds `run` with I64 arguments and one memory declaration per entry in `pages`.
fn image(words: &[u32], params: usize, pages: &[u64]) -> Image {
    let mut f = Function {
        peak: 16,
        ..Default::default()
    };
    f.sig.params = vec![Ty::I64; params];
    Image {
        words: words.to_vec(),
        functions: vec![f],
        exports: [("run".into(), 0)].into(),
        memories: pages
            .iter()
            .map(|&min| Memory {
                min,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// Creates a machine with a fixed backing frame budget, measured in pages.
fn machine<'a>(c: Contexts, budget: usize) -> Machine<'a> {
    Machine::with_memory(c, Devices::new(1, 0).unwrap(), budget)
}

/// Installs a worker with optional bindings to authoritative memory or windows.
fn worker<'a>(
    m: &mut Machine<'a>,
    domain: DomainId,
    n: u64,
    code: &'a Image,
    args: &[u64],
    bindings: &[BindingId],
) -> ContextId {
    let spec = ContextSpec::worker(n, n, n, 0);
    if bindings.is_empty() {
        m.provision(domain, spec, code, "run", args, Config::default())
    } else {
        m.provision_mapped(domain, spec, code, "run", args, Config::default(), bindings)
    }
    .unwrap()
}

/// Requires the next step to execute at the named worker's current byte PC.
fn instruction(m: &mut Machine<'_>, w: ContextId) {
    let pc = m.cpu(w).unwrap().pc;
    assert_eq!(m.step().unwrap(), Step::Instruction { context: w, pc });
}

/// Checks the exact fault address and metadata without allowing PC or stack progress.
fn fault(m: &mut Machine<'_>, w: ContextId, cause: u16, address: u64, info: u64) {
    let pc = m.cpu(w).unwrap().pc;
    let stack = m.cpu(w).unwrap().stack.clone();
    let Step::Fault { context, fault, .. } = m.step().unwrap() else {
        panic!("expected fault at PC {pc:#x}, address {address:#x}");
    };
    assert_eq!(context, w);
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (pc, cause, address, info)
    );
    assert_eq!(m.cpu(w).unwrap().pc, pc);
    assert_eq!(m.cpu(w).unwrap().stack, stack);
}

/// Moves residency through the dispatcher without executing a guest instruction.
fn switch(m: &mut Machine<'_>, core: usize, from: ContextId, to: ContextId) {
    assert_eq!(
        m.contexts.switch(core, to),
        Transition::Transferred { from, to }
    );
}

/// Installs a worker's scheduler route for subsequent yield or fault dispatch.
fn route(m: &mut Machine<'_>, from: ContextId, to: ContextId) {
    m.contexts
        .provision_route(Route::Scheduler(from), to)
        .unwrap();
}

/// Split stores report the first revoked byte without a partial write; atomic alignment wins first.
#[test]
fn m1_split_eight_byte_store_and_atomic_alignment() {
    const AT: u64 = 0xfffc;
    const ORIGINAL: u64 = 0x1122334455667788;
    for (op, lower_bad, cause, address) in [
        (STORE64, false, 0x24, 0x10000),
        (STORE64, true, 0x24, AT),
        (ATOMIC_STORE64, true, 0x23, AT),
    ] {
        let code = image(&[op], 2, &[2]);
        let mut c = Contexts::new([DEFAULT_FEATURES]);
        let domain = c.provision_domain([]).unwrap();
        let mut m = machine(c, 2);
        let reader = m.memory_domain(domain).unwrap();
        let o = m.ownership_mut();
        let owner = o.provision_domain().unwrap();
        let backing = o
            .create_memory(owner, AddressWidth::I32, 2, 2, false)
            .unwrap();
        let own = o.bind_memory(owner, backing, Rights::RW).unwrap();
        o.store(owner, own, AT, 0, Width::B8, false, ORIGINAL)
            .unwrap();
        let window = o.create_window(reader, AddressWidth::I32, 2).unwrap();
        let binding = o.bind_window(reader, window, Rights::RW).unwrap();
        for page in 0..2 {
            let g = o
                .issue(owner, backing, page, 1, reader, Rights::WRITE)
                .unwrap();
            o.map_window(reader, window, page, g, page, 1, Rights::WRITE)
                .unwrap();
            if page == 1 || lower_bad {
                o.revoke(owner, g).unwrap();
            }
        }
        let w = worker(&mut m, domain, 1, &code, &[AT, u64::MAX], &[binding]);
        m.contexts.bootstrap(0, w).unwrap();
        fault(&mut m, w, cause, address, (2 << 32) | (3 << 41));
        assert_eq!(
            m.ownership_mut().load(owner, own, AT, 0, Width::B8, false),
            Ok(ORIGINAL)
        );
    }
}

/// Distinct page patterns expose alias corruption; a sentinel in the prefix detects replay after revocation.
#[test]
fn m3_two_windows_reverse_duplicate_and_withdraw_after_progress() {
    // Source window [P,Q]; destination is [Q,P] or [P,P]. Distinct grants for
    // destination slots ensure earlier writes remain authorized after withdrawal.
    let code = image(&[COPY_0_TO_1], 3, &[2, 2]);
    let stop = image(&[NOP], 0, &[]);
    for (duplicate, withdraw) in [(false, false), (true, false), (false, true)] {
        let mut c = Contexts::new([DEFAULT_FEATURES]);
        let domain = c.provision_domain([SCHEDULE]).unwrap();
        let mut m = machine(c, 2);
        let borrower = m.memory_domain(domain).unwrap();
        let o = m.ownership_mut();
        let owner = o.provision_domain().unwrap();
        let backing = o
            .create_memory(owner, AddressWidth::I32, 2, 2, false)
            .unwrap();
        let own = o.bind_memory(owner, backing, Rights::RW).unwrap();
        let value = |page: u64, offset: u64| page * 101 + offset % 97 + 1;
        for page in 0..2 {
            for offset in 0..PAGE {
                o.store(
                    owner,
                    own,
                    page * PAGE + offset,
                    0,
                    Width::B1,
                    false,
                    value(page, offset),
                )
                .unwrap();
            }
        }
        let src = o.create_window(borrower, AddressWidth::I32, 2).unwrap();
        let dst = o.create_window(borrower, AddressWidth::I32, 2).unwrap();
        let sb = o.bind_window(borrower, src, Rights::READ).unwrap();
        let db = o.bind_window(borrower, dst, Rights::WRITE).unwrap();
        let g = o
            .issue(owner, backing, 0, 2, borrower, Rights::READ)
            .unwrap();
        o.map_window(borrower, src, 0, g, 0, 2, Rights::READ)
            .unwrap();
        let first = u64::from(!duplicate);
        let g0 = o
            .issue(owner, backing, first, 1, borrower, Rights::WRITE)
            .unwrap();
        let g1 = o
            .issue(owner, backing, 0, 1, borrower, Rights::WRITE)
            .unwrap();
        o.map_window(borrower, dst, 0, g0, first, 1, Rights::WRITE)
            .unwrap();
        o.map_window(borrower, dst, 1, g1, 0, 1, Rights::WRITE)
            .unwrap();
        let args = [0, 0, 2 * PAGE];
        let w = worker(&mut m, domain, 1, &code, &args, &[sb, db]);
        let s = worker(&mut m, domain, 2, &stop, &[], &[]);
        route(&mut m, w, s);
        m.contexts.bootstrap(0, w).unwrap();
        // Bound the trace without requiring an exact staging quantum or step count.
        for _ in 0..(4 * PAGE) {
            instruction(&mut m, w);
            if m.cpu(w).unwrap().pc == 4
                || (withdraw && m.cpu(w).unwrap().stack == [PAGE, PAGE, PAGE])
            {
                break;
            }
        }
        const SENTINEL: u64 = 0xfe;
        if withdraw {
            assert_eq!(m.cpu(w).unwrap().pc, 0);
            assert_eq!(m.cpu(w).unwrap().stack, [PAGE, PAGE, PAGE]);
            switch(&mut m, 0, w, s);
            let o = m.ownership_mut();
            assert_eq!(
                o.load(owner, own, PAGE, 0, Width::B1, false),
                Ok(value(0, 0))
            );
            o.store(owner, own, PAGE, 0, Width::B1, false, SENTINEL)
                .unwrap();
            o.revoke(owner, g1).unwrap();
            switch(&mut m, 0, s, w);
            fault(&mut m, w, 0x24, PAGE, 1 | (2 << 32) | (7 << 41));
        } else {
            assert_eq!(m.cpu(w).unwrap().pc, 4);
            assert!(m.cpu(w).unwrap().stack.is_empty());
        }
        let o = m.ownership_mut();
        for offset in 0..PAGE {
            let p = o.load(owner, own, offset, 0, Width::B1, false).unwrap();
            let q = o
                .load(owner, own, PAGE + offset, 0, Width::B1, false)
                .unwrap();
            let original_p = value(0, offset);
            let original_q = value(1, offset);
            match (duplicate, withdraw) {
                (true, false) => {
                    assert!(
                        [original_p, original_q].contains(&p),
                        "duplicate at {offset:#x}"
                    );
                    assert_eq!(q, original_q, "untargeted source at {offset:#x}");
                }
                (false, true) => {
                    assert_eq!(p, original_p, "withdrawn destination at {offset:#x}");
                    assert_eq!(
                        q,
                        if offset == 0 { SENTINEL } else { original_p },
                        "committed prefix at {offset:#x}"
                    );
                }
                (false, false) => {
                    assert_eq!((p, q), (original_q, original_p), "reversal at {offset:#x}")
                }
                _ => unreachable!(),
            }
        }
    }
}

/// A staged copy faults on its revoked destination and cannot write into the reused frame.
#[test]
fn m4_hostile_remap_and_retirement_cannot_retarget_staged_copy() {
    let write = image(&[STORE32], 2, &[1]);
    let copy = image(&[COPY_0_TO_1], 3, &[1, 1]);
    let terminate = image(&[TERMINATE], 1, &[]);
    let read = image(&[LOAD32, DROP, ZERO, LOAD32], 1, &[0]);
    let mut c = Contexts::new([DEFAULT_FEATURES]);
    let old = c.provision_domain([SCHEDULE]).unwrap();
    let borrower = c.provision_domain([SCHEDULE]).unwrap();
    let manager = c
        .provision_domain([
            SCHEDULE,
            Permission {
                power: Power::Terminate,
                scope: Scope::Domain(old),
            },
        ])
        .unwrap();
    // Keep a spare frame through both hostile proposals: denial cannot be OOM.
    let mut m = machine(c, 3);
    let owner = m.memory_domain(old).unwrap();
    let peer = m.memory_domain(borrower).unwrap();
    let mgr = m.memory_domain(manager).unwrap();
    let o = m.ownership_mut();
    o.provision_retirement_scope(mgr, owner).unwrap();
    let backing = o
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let own = o.bind_memory(owner, backing, Rights::RW).unwrap();
    let version = o.mapping_version(owner, backing).unwrap();
    let source = o
        .create_memory(peer, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let src = o.bind_memory(peer, source, Rights::RW).unwrap();
    o.store(peer, src, 0, 0, Width::B4, false, 0x12345678)
        .unwrap();
    let window = o.create_window(peer, AddressWidth::I32, 1).unwrap();
    let dst = o.bind_window(peer, window, Rights::WRITE).unwrap();
    let grant = o.issue(owner, backing, 0, 1, peer, Rights::WRITE).unwrap();
    o.map_window(peer, window, 0, grant, 0, 1, Rights::WRITE)
        .unwrap();
    let replacement = o
        .create_memory(mgr, AddressWidth::I32, 0, 1, false)
        .unwrap();
    let fresh = o.bind_memory(mgr, replacement, Rights::READ).unwrap();
    let observer = worker(&mut m, manager, 4, &read, &[PAGE - 4], &[fresh]);
    let w = worker(&mut m, old, 1, &write, &[PAGE - 4, 0xdeadbeef], &[own]);
    let b = worker(&mut m, borrower, 2, &copy, &[0, 0, 4], &[src, dst]);
    let k = worker(&mut m, manager, 3, &terminate, &[old.raw()], &[]);
    route(&mut m, b, k);
    m.contexts.bootstrap(0, w).unwrap();
    instruction(&mut m, w);
    assert_eq!(m.contexts.state(w), Some(State::Running));
    let o = m.ownership_mut();
    assert_eq!(o.publish_remap(mgr, backing, version, 0), Err(Unavailable));
    assert_eq!(o.reclaim(mgr, owner), Err(Unavailable));
    switch(&mut m, 0, w, b);
    assert_eq!(m.contexts.state(w), Some(State::Suspended));
    let o = m.ownership_mut();
    // SWITCH suspends a context; the backing service models domain suspension separately.
    o.set_suspended(owner, true).unwrap();
    assert_eq!(o.publish_remap(mgr, backing, version, 0), Err(Unavailable));
    assert_eq!(o.reclaim(mgr, owner), Err(Unavailable));
    o.set_suspended(owner, false).unwrap();
    assert_eq!(o.mapping_version(owner, backing), Ok(version));
    assert_eq!(
        o.load(owner, own, PAGE - 4, 0, Width::B4, false),
        Ok(0xdeadbeef)
    );
    // Consume the spare, so growth below must reuse the victim's only page.
    o.create_memory(mgr, AddressWidth::I32, 1, 1, false)
        .unwrap();
    assert_eq!(o.publish_growth(mgr, replacement, 0, 1), Err(Unavailable));
    instruction(&mut m, b); // source staged, destination still outstanding
    assert_eq!(m.cpu(b).unwrap().pc, 0);
    assert_eq!(m.cpu(b).unwrap().stack, [0, 0, 4]);
    switch(&mut m, 0, b, k);
    instruction(&mut m, k);
    assert_eq!(m.cpu(k).unwrap().stack, [0]);
    assert_eq!(m.contexts.state(w), Some(State::Terminated));
    let o = m.ownership_mut();
    assert_eq!(o.publish_growth(mgr, replacement, 0, 1), Err(Unavailable));
    // Withdrawn transfers in this serialized model have no in-flight frame
    // reference. The pending CPU continuation can only observe revocation.
    o.reclaim(mgr, owner).unwrap();
    assert_eq!(o.publish_growth(mgr, replacement, 0, 1), Ok(0));
    switch(&mut m, 0, k, b);
    fault(&mut m, b, 0x24, 0, 1 | (2 << 32) | (7 << 41));
    assert_eq!(m.contexts.current(0), Some(k));
    switch(&mut m, 0, k, observer);
    instruction(&mut m, observer);
    assert_eq!(m.cpu(observer).unwrap().stack, [0]); // old dirty tail cleared
    for _ in 0..3 {
        instruction(&mut m, observer);
    }
    assert_eq!(m.cpu(observer).unwrap().stack, [0]); // stale copy did not reach reuse
}

/// Reacquiring backing does not authorize retry; a fresh load still sees the zeroed page.
#[test]
fn m6_reacquire_before_handler_does_not_replay_native_store() {
    let store = image(&[STORE32], 2, &[1]);
    let read = image(&[LOAD32], 1, &[1]);
    let recovery = image(
        &[
            OCCURRENCE, DROP, ONE, RESOLVE, DROP, OCCURRENCE, DROP, ZERO, RESOLVE, YIELD,
        ],
        0,
        &[],
    );
    let mut c = Contexts::new([DEFAULT_FEATURES]);
    let d = c.provision_domain([SCHEDULE]).unwrap();
    let mut m = machine(c, 1);
    let owner = m.memory_domain(d).unwrap();
    let o = m.ownership_mut();
    let backing = o
        .create_memory(owner, AddressWidth::I32, 1, 1, true)
        .unwrap();
    let b = o.bind_memory(owner, backing, Rights::RW).unwrap();
    o.store(owner, b, 0, 0, Width::B4, false, 92).unwrap();
    o.surrender(owner, backing, 0).unwrap();
    let w = worker(&mut m, d, 1, &store, &[0, 99], &[b]);
    let fresh = worker(&mut m, d, 2, &read, &[0], &[b]);
    let h = m
        .provision(
            d,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Fault(d), h).unwrap();
    route(&mut m, h, fresh);
    m.contexts.bootstrap(0, w).unwrap();
    fault(&mut m, w, 0x22, 0, (2 << 32) | (2 << 41));
    assert_eq!(m.contexts.current(0), Some(h));
    assert_eq!(m.cpu(h).unwrap().pc, 0);
    m.ownership_mut().reacquire(owner, backing, 0).unwrap();
    instruction(&mut m, h);
    let occurrence = m.cpu(h).unwrap().stack[0];
    assert_ne!(occurrence, 0);
    assert_eq!(m.cpu(h).unwrap().stack, [occurrence, 0]);
    for _ in 0..3 {
        instruction(&mut m, h);
    }
    assert_eq!(m.cpu(h).unwrap().stack, [1]);
    assert_eq!(
        m.contexts.switch(0, w),
        Transition::Stayed(Status::Unavailable)
    );
    instruction(&mut m, h);
    instruction(&mut m, h);
    assert_eq!(m.cpu(h).unwrap().stack, [occurrence, 0]);
    for _ in 0..3 {
        instruction(&mut m, h);
    }
    assert_eq!(m.cpu(h).unwrap().stack, [0]);
    assert_eq!(m.contexts.state(w), Some(State::Terminated));
    assert_eq!(m.cpu(w).unwrap().pc, 0);
    assert_eq!(m.cpu(w).unwrap().stack, [0, 99]);
    assert_eq!(
        m.step().unwrap(),
        Step::Transition(Transition::Transferred { from: h, to: fresh })
    );
    instruction(&mut m, fresh);
    assert_eq!(m.cpu(fresh).unwrap().stack, [0]);
}

/// The migrated reader sees the new mapping's value, not the sentinel in the old frame.
#[test]
fn m6_published_remap_is_seen_after_dispatch_migration_round_trip() {
    let read = image(&[LOAD32, ZERO, LOAD32], 1, &[1]);
    let write = image(&[STORE32], 2, &[1]);
    let idle = image(&[NOP], 0, &[]);
    let mut c = Contexts::new([DEFAULT_FEATURES; 2]);
    let d = c.provision_domain([SCHEDULE]).unwrap();
    let mut m = machine(c, 2);
    let owner = m.memory_domain(d).unwrap();
    let o = m.ownership_mut();
    let backing = o
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let own = o.bind_memory(owner, backing, Rights::RW).unwrap();
    let window = o.create_window(owner, AddressWidth::I32, 1).unwrap();
    let alias = o.bind_window(owner, window, Rights::READ).unwrap();
    let g = o.issue(owner, backing, 0, 1, owner, Rights::READ).unwrap();
    o.map_window(owner, window, 0, g, 0, 1, Rights::READ)
        .unwrap();
    o.store(owner, own, 0, 0, Width::B4, false, 17).unwrap();
    let r = worker(&mut m, d, 1, &read, &[0], &[alias]);
    let s = worker(&mut m, d, 2, &idle, &[], &[]);
    let remote = worker(&mut m, d, 3, &idle, &[], &[]);
    let writer = worker(&mut m, d, 4, &write, &[0, 73], &[own]);
    m.contexts.bootstrap(0, r).unwrap();
    m.contexts.bootstrap(1, remote).unwrap();
    instruction(&mut m, r);
    assert_eq!(m.cpu(r).unwrap().stack, [17]);
    switch(&mut m, 0, r, s);
    let o = m.ownership_mut();
    let old = o.mapping_version(owner, backing).unwrap();
    let published = o.publish_remap(owner, backing, old, 0).unwrap();
    assert_ne!(published, old);
    // One free frame: placing a distinct value there makes stale translation observable.
    let recycled = o
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let previous = o.bind_memory(owner, recycled, Rights::RW).unwrap();
    o.store(owner, previous, 0, 0, Width::B4, false, 201)
        .unwrap();
    switch(&mut m, 0, s, writer);
    instruction(&mut m, writer);
    // The dispatcher models both cores; Machine::step executes only on core 0.
    switch(&mut m, 1, remote, r);
    assert_eq!(m.contexts.current(1), Some(r));
    assert_eq!(m.cpu(r).unwrap().pc, 4);
    switch(&mut m, 1, r, remote);
    switch(&mut m, 0, writer, r);
    instruction(&mut m, r);
    instruction(&mut m, r);
    assert_eq!(m.cpu(r).unwrap().stack, [17, 73]);
    assert_eq!(
        m.ownership_mut()
            .load(owner, previous, 0, 0, Width::B4, false),
        Ok(201)
    );
}

/// Relay death leaves both grants live, selective revocation cuts the derived path,
/// and owner death cuts the independent path too.
#[test]
fn g1_two_grants_intermediary_death_selective_revoke_and_owner_death() {
    let terminate = image(&[TERMINATE, DROP, TERMINATE], 2, &[]);
    let revoke = image(&[REVOKE, YIELD], 1, &[]);
    let read = image(&[LOAD32, YIELD], 1, &[2]);
    let clean = image(&[MAP, DROP, RELEASE_SLOT, YIELD], 9, &[]);
    let idle = image(&[NOP], 0, &[]);
    let mut c = Contexts::new([DEFAULT_FEATURES]);
    let home = c.provision_domain([]).unwrap();
    let relay = c.provision_domain([SCHEDULE]).unwrap();
    let sink = c.provision_domain([]).unwrap();
    let manager = c
        .provision_domain([
            SCHEDULE,
            Permission {
                power: Power::Terminate,
                scope: Scope::Domain(home),
            },
            Permission {
                power: Power::Terminate,
                scope: Scope::Domain(relay),
            },
        ])
        .unwrap();
    let mut m = machine(c, 1);
    let owner = m.memory_domain(home).unwrap();
    let mid = m.memory_domain(relay).unwrap();
    let reader = m.memory_domain(sink).unwrap();
    let o = m.ownership_mut();
    let backing = o
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let own = o.bind_memory(owner, backing, Rights::RW).unwrap();
    o.store(owner, own, 0, 0, Width::B4, false, 42).unwrap();
    let original = o.issue(owner, backing, 0, 1, mid, Rights::READ).unwrap();
    let derived = o
        .delegate(mid, original, 0, 1, reader, Rights::READ)
        .unwrap();
    let independent = o.issue(owner, backing, 0, 1, reader, Rights::READ).unwrap();
    let window = o.create_window(reader, AddressWidth::I32, 2).unwrap();
    let binding = o.bind_window(reader, window, Rights::READ).unwrap();
    o.map_window(reader, window, 0, derived, 0, 1, Rights::READ)
        .unwrap();
    o.map_window(reader, window, 1, independent, 0, 1, Rights::READ)
        .unwrap();
    let relay_worker = worker(&mut m, relay, 1, &idle, &[], &[]);
    let k = worker(
        &mut m,
        manager,
        2,
        &terminate,
        &[home.raw(), relay.raw()],
        &[],
    );
    let rv = worker(&mut m, home, 3, &revoke, &[original.raw()], &[]);
    let ctl = worker(
        &mut m,
        sink,
        4,
        &clean,
        &[
            window.raw(),
            0,
            derived.raw(),
            window.raw(),
            0,
            independent.raw(),
            0,
            1,
            1,
        ],
        &[],
    );
    let probes: Vec<_> = [0, 0, PAGE, 0, PAGE]
        .into_iter()
        .enumerate()
        .map(|(i, address)| worker(&mut m, sink, 5 + i as u64, &read, &[address], &[binding]))
        .collect();
    for w in [rv, ctl].into_iter().chain(probes.iter().copied()) {
        route(&mut m, w, k);
    }
    m.contexts.bootstrap(0, relay_worker).unwrap();
    instruction(&mut m, relay_worker);
    switch(&mut m, 0, relay_worker, k);
    instruction(&mut m, k);
    assert_eq!(m.cpu(k).unwrap().stack, [home.raw(), 0]);
    assert_eq!(m.contexts.state(relay_worker), Some(State::Terminated));

    let [survived, revoked, unaffected, empty, owner_dead] = probes[..] else {
        unreachable!()
    };
    let yield_to_manager = |m: &mut Machine<'_>, from| {
        assert_eq!(
            m.step().unwrap(),
            Step::Transition(Transition::Transferred { from, to: k })
        );
    };
    switch(&mut m, 0, k, survived);
    instruction(&mut m, survived);
    assert_eq!(m.cpu(survived).unwrap().stack, [42]);
    yield_to_manager(&mut m, survived);
    switch(&mut m, 0, k, rv);
    instruction(&mut m, rv);
    assert_eq!(m.cpu(rv).unwrap().stack, [0]);
    yield_to_manager(&mut m, rv);
    switch(&mut m, 0, k, revoked);
    let read_info = (1 << 32) | (2 << 41);
    fault(&mut m, revoked, 0x24, 0, read_info);
    switch(&mut m, 0, k, unaffected);
    instruction(&mut m, unaffected);
    assert_eq!(m.cpu(unaffected).unwrap().stack, [42]);
    yield_to_manager(&mut m, unaffected);

    switch(&mut m, 0, k, ctl);
    instruction(&mut m, ctl);
    assert_eq!(
        m.cpu(ctl).unwrap().stack,
        [window.raw(), 0, derived.raw(), 1]
    );
    instruction(&mut m, ctl);
    instruction(&mut m, ctl);
    assert_eq!(m.cpu(ctl).unwrap().stack, [0]);
    yield_to_manager(&mut m, ctl);
    switch(&mut m, 0, k, empty);
    fault(&mut m, empty, 0x22, 0, read_info);
    instruction(&mut m, k);
    instruction(&mut m, k);
    assert_eq!(m.cpu(k).unwrap().stack, [0]);
    assert_eq!(m.contexts.state(rv), Some(State::Terminated));
    switch(&mut m, 0, k, owner_dead);
    fault(&mut m, owner_dead, 0x24, PAGE, read_info);
}
