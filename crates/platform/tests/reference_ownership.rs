//! Compare native memory views and grant lifetimes with a finite ownership oracle.
//!
//! In the seeded sequences, the owner issues a grant, a recipient delegates
//! narrower rights, and both recipients can map the same page. A store through
//! one alias changes the shared word; revoking its root invalidates descendants
//! but leaves independent grants usable. The model uses logical pages, integer
//! rights and grant ancestry from DRAFT2-ISA §§5.3–5.4; only the driver holds
//! production handles.
//!
//! Each transition checks all four read views and `SIZE`. Each prefix is also
//! replayed with a resident admitted before the transitions, then probed with
//! one native load and one native store in separate fixtures. That detects stale
//! bindings and incorrect fault fields even if management calls report success.
//! The fixture samples the first aligned `u32` of two pages across three domains
//! with two borrowed slots per recipient.
//!
//! Management events use the trusted ownership API, not guest request decoding.
//! The wait tests use the software runtime and a separate first-commit model
//! for serialized notify, revoke and timeout. Neither campaign covers hardware
//! races or coherence, termination, reclamation, growth, bulk or unaligned
//! access, allocation failure, or multiwaiter fairness.
//!
//! Run `cargo test -p c1-platform --test reference_ownership -- --nocapture`.
use c1_cpu::Config;
use c1_isa::{Function, Image, Memory, Ty};
use c1_platform::{
    contexts::{ContextSpec, Contexts, DomainId},
    devices::Devices,
    machine::{Machine, Step},
    ownership::{AddressWidth, BindingId, GrantId, MemoryId, Rights, Width, WindowId},
};

const PAGE: u64 = 65536;
const SEEDS: [u64; 8] = [
    1,
    7,
    42,
    0x12345678,
    0xdeadbeef,
    0x5eed,
    0xfeedface,
    u64::MAX,
];

/// Stimulus shared by the model and driver, expressed without native handles.
#[derive(Clone, Copy, Debug)]
enum Event {
    Issue {
        actor: usize,
        first: usize,
        count: usize,
        to: usize,
        rights: u8,
    },
    Delegate {
        actor: usize,
        grant: usize,
        first: usize,
        count: usize,
        to: usize,
        rights: u8,
    },
    Map {
        actor: usize,
        slot: usize,
        grant: usize,
        page: usize,
        rights: u8,
    },
    Release {
        actor: usize,
        slot: usize,
        grant: usize,
    },
    Revoke {
        actor: usize,
        grant: usize,
    },
    Surrender {
        actor: usize,
        page: usize,
    },
    Reacquire {
        actor: usize,
        page: usize,
    },
    Store {
        view: usize,
        page: usize,
        value: u32,
    },
}

/// Logical grant range and rights; all descendants consult the root's liveness.
#[derive(Clone, Debug)]
struct Grant {
    root: usize,
    holder: usize,
    first: usize,
    count: usize,
    rights: u8,
    live: bool,
}
/// Borrowed alias that keeps its grant identity even after revocation.
#[derive(Clone, Copy, Debug)]
struct Slot {
    grant: usize,
    page: usize,
    rights: u8,
}
/// Authoritative word per backed page, plus the grants and slots that expose it.
#[derive(Clone, Debug)]
struct Model {
    pages: [Option<u32>; 2],
    grants: Vec<Grant>,
    slots: [[Option<Slot>; 2]; 2],
}

/// Sampled word or fault `(cause, page reason)`; the driver supplies address and width.
type Access = Result<u32, (u16, u64)>;

impl Model {
    /// Starts with two zeroed pages and no grants or borrowed mappings.
    fn new() -> Self {
        Self {
            pages: [Some(0); 2],
            grants: vec![],
            slots: [[None; 2]; 2],
        }
    }
    /// Treats unknown grants and every descendant of a revoked root as dead.
    fn live(&self, g: usize) -> bool {
        self.grants.get(g).is_some_and(|g| self.grants[g.root].live)
    }
    /// Resolves a binding view in fault order: bounds, rights or slot checks, then backing.
    fn access(&self, view: usize, page: usize, write: bool) -> Access {
        if page >= 2 {
            return Err((0x20, 0));
        }
        if view == 1 && write {
            return Err((0x21, 0));
        }
        let page = if view < 2 {
            page
        } else {
            let Some(s) = self.slots[view - 2][page] else {
                return Err((0x22, 0));
            };
            if !self.live(s.grant) {
                return Err((0x24, 0));
            }
            let required = if write { 2 } else { 1 };
            if s.rights & required == 0 {
                return Err((0x22, 1));
            }
            s.page
        };
        self.pages[page].ok_or((0x22, 0))
    }
    /// Predicts acceptance and updates logical state only on a successful event.
    fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Issue {
                actor,
                first,
                count,
                to,
                rights,
            } => {
                if actor != 0
                    || count == 0
                    || first + count > 2
                    || self.pages[first..first + count].iter().any(Option::is_none)
                {
                    return false;
                }
                self.grants.push(Grant {
                    root: self.grants.len(),
                    holder: to,
                    first,
                    count,
                    rights,
                    live: true,
                });
            }
            Event::Delegate {
                actor,
                grant,
                first,
                count,
                to,
                rights,
            } => {
                if !self.live(grant) {
                    return false;
                }
                let g = &self.grants[grant];
                if actor != g.holder
                    || count == 0
                    || first < g.first
                    || first + count > g.first + g.count
                    || rights & !g.rights != 0
                {
                    return false;
                }
                self.grants.push(Grant {
                    root: g.root,
                    holder: to,
                    first,
                    count,
                    rights,
                    live: true,
                });
            }
            Event::Map {
                actor,
                slot,
                grant,
                page,
                rights,
            } => {
                if actor == 0 || slot >= 2 || !self.live(grant) {
                    return false;
                }
                let g = &self.grants[grant];
                if actor != g.holder
                    || page < g.first
                    || page >= g.first + g.count
                    || rights & !g.rights != 0
                    || self.slots[actor - 1][slot].is_some()
                {
                    return false;
                }
                self.slots[actor - 1][slot] = Some(Slot {
                    grant,
                    page,
                    rights,
                });
            }
            Event::Release { actor, slot, grant } => {
                if actor == 0
                    || slot >= 2
                    || self.slots[actor - 1][slot].is_none_or(|s| s.grant != grant)
                {
                    return false;
                }
                self.slots[actor - 1][slot] = None;
            }
            Event::Revoke { actor, grant } => {
                if actor != 0 || !self.live(grant) || self.grants[grant].root != grant {
                    return false;
                }
                self.grants[grant].live = false;
            }
            Event::Surrender { actor, page } => {
                if actor != 0
                    || page >= 2
                    || self.pages[page].is_none()
                    || self.grants.iter().any(|g| {
                        self.grants[g.root].live && (g.first..g.first + g.count).contains(&page)
                    })
                {
                    return false;
                }
                self.pages[page] = None;
            }
            Event::Reacquire { actor, page } => {
                if actor != 0 || page >= 2 || self.pages[page].is_some() {
                    return false;
                }
                self.pages[page] = Some(0);
            }
            Event::Store { view, page, value } => {
                if self.access(view, page, true).is_err() {
                    return false;
                }
                let target = if view < 2 {
                    page
                } else {
                    self.slots[view - 2][page].unwrap().page
                };
                self.pages[target] = Some(value);
            }
        }
        true
    }
}

/// Translates logical indices into the fixture's actual domains, bindings and grants.
struct Driver<'a> {
    machine: Machine<'a>,
    domains: [DomainId; 3],
    actors: [u64; 3],
    memory: MemoryId,
    windows: [WindowId; 2],
    bindings: [BindingId; 4],
    grants: Vec<GrantId>,
}

/// Converts the oracle's nonempty read/write bitsets at the native API boundary.
fn rights(bits: u8) -> Rights {
    match bits {
        1 => Rights::READ,
        2 => Rights::WRITE,
        3 => Rights::RW,
        _ => panic!("test rights"),
    }
}
/// Assigns both direct views to the owner and one window view to each recipient.
fn actor_for(view: usize) -> usize {
    if view < 2 { 0 } else { view - 1 }
}

impl<'a> Driver<'a> {
    /// Provisions shared owner backing, a read-only owner alias and two empty recipient windows.
    fn new() -> Self {
        let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let domains = std::array::from_fn(|_| contexts.provision_domain([]).unwrap());
        let mut machine = Machine::with_memory(contexts, Devices::new(1, 0).unwrap(), 2);
        let actors = domains.map(|d| machine.memory_domain(d).unwrap());
        let o = machine.ownership_mut();
        let memory = o
            .create_memory(actors[0], AddressWidth::I32, 2, 2, true)
            .unwrap();
        let windows = [1, 2].map(|a| o.create_window(actors[a], AddressWidth::I32, 2).unwrap());
        let bindings = [
            o.bind_memory(actors[0], memory, Rights::RW).unwrap(),
            o.bind_memory(actors[0], memory, Rights::READ).unwrap(),
            o.bind_window(actors[1], windows[0], Rights::RW).unwrap(),
            o.bind_window(actors[2], windows[1], Rights::RW).unwrap(),
        ];
        Self {
            machine,
            domains,
            actors,
            memory,
            windows,
            bindings,
            grants: vec![],
        }
    }
    /// Submits an event through the ownership API and records handles only for successful grants.
    fn apply(&mut self, event: Event) -> bool {
        let o = self.machine.ownership_mut();
        match event {
            Event::Issue {
                actor,
                first,
                count,
                to,
                rights: r,
            } => {
                match o.issue(
                    self.actors[actor],
                    self.memory,
                    first as u64,
                    count as u64,
                    self.actors[to],
                    rights(r),
                ) {
                    Ok(g) => {
                        self.grants.push(g);
                        true
                    }
                    Err(_) => false,
                }
            }
            Event::Delegate {
                actor,
                grant,
                first,
                count,
                to,
                rights: r,
            } => {
                let g = self.grants[grant];
                match o.delegate(
                    self.actors[actor],
                    g,
                    first as u64,
                    count as u64,
                    self.actors[to],
                    rights(r),
                ) {
                    Ok(g) => {
                        self.grants.push(g);
                        true
                    }
                    Err(_) => false,
                }
            }
            Event::Map {
                actor,
                slot,
                grant,
                page,
                rights: r,
            } => {
                let g = self.grants[grant];
                // Actor 0 deliberately attempts to manage another domain's window.
                o.map_window(
                    self.actors[actor],
                    self.windows[actor.saturating_sub(1)],
                    slot as u64,
                    g,
                    page as u64,
                    1,
                    rights(r),
                )
                .is_ok()
            }
            Event::Release { actor, slot, grant } => {
                let g = self.grants[grant];
                o.release_slot(
                    self.actors[actor],
                    self.windows[actor.saturating_sub(1)],
                    slot as u64,
                    g,
                )
                .is_ok()
            }
            Event::Revoke { actor, grant } => {
                let g = self.grants[grant];
                o.revoke(self.actors[actor], g).is_ok()
            }
            Event::Surrender { actor, page } => o
                .surrender(self.actors[actor], self.memory, page as u64)
                .is_ok(),
            Event::Reacquire { actor, page } => o
                .reacquire(self.actors[actor], self.memory, page as u64)
                .is_ok(),
            Event::Store { view, page, value } => o
                .store(
                    self.actors[actor_for(view)],
                    self.bindings[view],
                    page as u64 * PAGE,
                    0,
                    Width::B4,
                    false,
                    value.into(),
                )
                .is_ok(),
        }
    }
    /// Checks binding sizes and reads both pages plus the first out-of-bounds page in each view.
    fn snapshot(&mut self) -> Vec<Access> {
        let mut result = vec![];
        for view in 0..4 {
            let o = self.machine.ownership_mut();
            assert_eq!(
                o.size(self.actors[actor_for(view)], self.bindings[view]),
                Ok(2)
            );
            for page in 0..3 {
                result.push(
                    o.load(
                        self.actors[actor_for(view)],
                        self.bindings[view],
                        page * PAGE,
                        0,
                        Width::B4,
                        false,
                    )
                    .map(|v| v as u32)
                    .map_err(|f| {
                        assert_eq!(f.address, page * PAGE);
                        (f.cause, (f.info1(0) >> 34) & 7)
                    }),
                );
            }
        }
        result
    }
}

/// Predicts the four views' read results in binding order, then ascending page order.
fn expected_snapshot(m: &Model) -> Vec<Access> {
    (0..4)
        .flat_map(|v| (0..3).map(move |p| m.access(v, p, false)))
        .collect()
}
/// Retains both read snapshots in the error so a replay can identify the divergent view.
fn compare(actual: &[Access], expected: &[Access]) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "snapshot mismatch: actual={actual:?}, expected={expected:?}"
        ))
    }
}

/// Restoring only the model's revoked grant must turn a matching snapshot into a mismatch.
#[test]
fn negative_control_detects_resurrected_revoked_alias() {
    let mut model = Model::new();
    let mut driver = Driver::new();
    for event in [
        Event::Issue {
            actor: 0,
            first: 0,
            count: 1,
            to: 1,
            rights: 3,
        },
        Event::Map {
            actor: 1,
            slot: 0,
            grant: 0,
            page: 0,
            rights: 3,
        },
        Event::Revoke { actor: 0, grant: 0 },
    ] {
        assert!(model.apply(event));
        assert!(driver.apply(event));
    }
    let actual = driver.snapshot();
    compare(&actual, &expected_snapshot(&model)).unwrap();
    model.grants[0].live = true; // mutation on the reference side only
    assert!(compare(&actual, &expected_snapshot(&model)).is_err());
}

struct Random(u64);
impl Random {
    /// Advances the fixture's xorshift state so a failed seed can be replayed exactly.
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Picks an index below `n` from the deterministic stream.
    fn pick(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Starts with a fixed alias lifecycle, then selects grants for seeded events from model state alone.
fn sequence(seed: u64) -> Vec<Event> {
    use Event::*;
    let mut random = Random(seed);
    let page = random.pick(2);
    let value = random.next() as u32 | 1;
    // A lifecycle spine guarantees useful transitions, independent grants,
    // duplicate aliases, exact stale release, and zeroing for every seed.
    let mut events = vec![
        Issue {
            actor: 0,
            first: 0,
            count: 2,
            to: 1,
            rights: 3,
        },
        Delegate {
            actor: 1,
            grant: 0,
            first: page,
            count: 1,
            to: 2,
            rights: 1,
        },
        Issue {
            actor: 0,
            first: page,
            count: 1,
            to: 2,
            rights: 3,
        },
        Map {
            actor: 1,
            slot: 0,
            grant: 0,
            page,
            rights: 3,
        },
        Map {
            actor: 1,
            slot: 1,
            grant: 0,
            page,
            rights: 1,
        },
        Map {
            actor: 2,
            slot: 0,
            grant: 1,
            page,
            rights: 1,
        },
        Map {
            actor: 2,
            slot: 1,
            grant: 2,
            page,
            rights: 3,
        },
        Store {
            view: 2,
            page: 0,
            value,
        },
        Store {
            view: 3,
            page: 0,
            value: !value,
        },
        Surrender { actor: 0, page },
        Revoke { actor: 0, grant: 1 },
        Revoke { actor: 0, grant: 0 },
        Store {
            view: 2,
            page: 0,
            value: !value,
        },
        Store {
            view: 3,
            page: 1,
            value: value.wrapping_add(1),
        },
        Surrender { actor: 0, page }, // independent root still pins it
        Release {
            actor: 2,
            slot: 0,
            grant: 2,
        },
        Revoke { actor: 0, grant: 2 },
        Surrender { actor: 0, page }, // revoked slots do not pin backing
        Issue {
            actor: 0,
            first: page,
            count: 1,
            to: 2,
            rights: 3,
        },
        Reacquire { actor: 0, page },
        Store {
            view: 0,
            page,
            value: !value,
        },
        Release {
            actor: 2,
            slot: 0,
            grant: 1,
        },
        Issue {
            actor: 0,
            first: page,
            count: 1,
            to: 2,
            rights: 3,
        },
        Map {
            actor: 2,
            slot: 0,
            grant: 3,
            page,
            rights: 3,
        },
        Release {
            actor: 2,
            slot: 0,
            grant: 1,
        }, // cannot release replacement
        Delegate {
            actor: 2,
            grant: 1,
            first: page,
            count: 1,
            to: 1,
            rights: 1,
        },
        Reacquire { actor: 0, page },
    ];
    let mut model = Model::new();
    for &event in &events {
        model.apply(event);
    }
    for _ in 0..96 {
        let actor = random.pick(3);
        let page = random.pick(3);
        let grant = random.pick(model.grants.len());
        let rights = random.pick(3) as u8 + 1;
        let to = random.pick(2) + 1;
        let event = match random.pick(8) {
            0 => Issue {
                actor,
                first: page,
                count: random.pick(3),
                to,
                rights,
            },
            1 => Delegate {
                actor,
                grant,
                first: page,
                count: random.pick(3),
                to,
                rights,
            },
            2 => Map {
                actor,
                slot: random.pick(3),
                grant,
                page,
                rights,
            },
            3 => Release {
                actor,
                slot: random.pick(3),
                grant,
            },
            4 => Revoke { actor, grant },
            5 => Surrender { actor, page },
            6 => Reacquire { actor, page },
            _ => Store {
                view: random.pick(4),
                page,
                value: random.next() as u32,
            },
        };
        model.apply(event);
        events.push(event);
    }
    events
}

/// Builds one native word load or store against memory binding zero.
fn image(store: bool) -> Image {
    let mut code = Image {
        words: vec![if store { 0x4e000000 } else { 0x40000000 }],
        ..Default::default()
    };
    let mut function = Function {
        peak: 8,
        ..Default::default()
    };
    function.sig.params = vec![Ty::I64; if store { 2 } else { 1 }];
    code.functions.push(function);
    code.exports.insert("run".into(), 0);
    code.memories.push(Memory {
        min: 2,
        ..Default::default()
    });
    code
}

/// Replays a prefix under an admitted resident, then checks exact fault fields or shared bytes.
fn native_probe(events: &[Event], model: &Model, view: usize, page: usize, store: bool) {
    let code = image(store);
    let mut driver = Driver::new();
    let expected = model.access(view, page, store);
    let mut args = vec![page as u64 * PAGE];
    let value = 0xa5b6c7d8;
    if store {
        args.push(value as u64);
    }
    let who = actor_for(view);
    let worker = driver
        .machine
        .provision_mapped(
            driver.domains[who],
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &args,
            Config::default(),
            &[driver.bindings[view]],
        )
        .unwrap();
    // Keep the admitted resident and bindings alive across every transition.
    for &event in events {
        driver.apply(event);
    }
    compare(&driver.snapshot(), &expected_snapshot(model)).unwrap();
    driver.machine.contexts.bootstrap(0, worker).unwrap();
    let step = driver.machine.step().unwrap();
    let cpu = driver.machine.cpu(worker).unwrap();
    assert!(
        cpu.memories.is_empty(),
        "native access must not use private fallback RAM"
    );
    match expected {
        Ok(old) => {
            assert_eq!(
                step,
                Step::Instruction {
                    context: worker,
                    pc: 0
                }
            );
            assert_eq!(cpu.pc, 4);
            assert_eq!(cpu.stack, if store { vec![] } else { vec![u64::from(old)] });
        }
        Err((cause, reason)) => {
            let Step::Fault { context, fault, .. } = step else {
                panic!("expected native fault, got {step:?}");
            };
            assert_eq!(context, worker);
            assert_eq!(
                (fault.pc, fault.cause, fault.info0, fault.info1),
                (
                    0,
                    cause,
                    page as u64 * PAGE,
                    ((if store { 2 } else { 1 }) << 32) | (reason << 34) | (2 << 41)
                )
            );
            assert_eq!(cpu.pc, 0);
            assert_eq!(cpu.stack, args, "fault must preserve operands");
        }
    }
    let mut after = model.clone();
    if store {
        after.apply(Event::Store { view, page, value });
    }
    compare(&driver.snapshot(), &expected_snapshot(&after)).unwrap();
}

/// Indexes coverage by operation, independently of acceptance or refusal.
fn kind(event: Event) -> usize {
    match event {
        Event::Issue { .. } => 0,
        Event::Delegate { .. } => 1,
        Event::Map { .. } => 2,
        Event::Release { .. } => 3,
        Event::Revoke { .. } => 4,
        Event::Surrender { .. } => 5,
        Event::Reacquire { .. } => 6,
        Event::Store { .. } => 7,
    }
}

/// Checks every prefix for view and endpoint agreement, requiring both outcomes for each operation.
#[test]
fn deterministic_ownership_sequences_match_after_every_commit() {
    let mut coverage = [[0usize; 2]; 8];
    for seed in SEEDS {
        let events = sequence(seed);
        let mut driver = Driver::new();
        let mut model = Model::new();
        for (index, &event) in events.iter().enumerate() {
            let expected = model.apply(event);
            coverage[kind(event)][usize::from(expected)] += 1;
            assert_eq!(
                driver.apply(event),
                expected,
                "seed={seed:#x} event={index} {event:?}"
            );
            compare(&driver.snapshot(), &expected_snapshot(&model))
                .unwrap_or_else(|error| panic!("seed={seed:#x} event={index} {event:?}: {error}"));
            // Every prefix receives native read AND write probes, rotating all
            // four bindings and both valid pages plus an out-of-bounds page.
            for store in [false, true] {
                let result = std::panic::catch_unwind(|| {
                    native_probe(&events[..=index], &model, index % 4, (index / 4) % 3, store)
                });
                assert!(
                    result.is_ok(),
                    "native replay: seed={seed:#x}, prefix={}, view={}, page={}, store={store}, events={:?}",
                    index + 1,
                    index % 4,
                    (index / 4) % 3,
                    &events[..=index]
                );
            }
        }
    }
    for (kind, [refused, accepted]) in coverage.into_iter().enumerate() {
        assert!(
            refused > 0 && accepted > 0,
            "operation {kind}: refused={refused}, accepted={accepted}"
        );
    }
    println!(
        "seeds={}, transitions={}, native endpoint probes={}, coverage [refused,accepted]={coverage:?}",
        SEEDS.len(),
        SEEDS.iter().map(|&s| sequence(s).len()).sum::<usize>(),
        2 * SEEDS.iter().map(|&s| sequence(s).len()).sum::<usize>()
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Commit {
    Notify,
    Revoke,
    Timeout,
}

/// Latches the first serialized wait commitment without reading native wait records.
#[derive(Default)]
struct WaitModel {
    winner: Option<Commit>,
}
impl WaitModel {
    /// Records the first outcome and counts a notify match only if no event has won yet.
    fn apply(&mut self, event: Commit) -> u32 {
        let matches = u32::from(self.winner.is_none() && event == Commit::Notify);
        if self.winner.is_none() {
            self.winner = Some(event);
        }
        matches
    }
}

/// Checks delivery to a waiter parked on a borrowed slot after the chosen prefix.
/// Prefix four runs all three events and then installs a replacement mapping.
fn wait_prefix(order: [Commit; 3], prefix: usize, mutate_to_last_commit: bool) {
    use c1_platform::contexts::{Route, Transition};
    use c1_platform::ownership::WaitWidth;
    let code = image(false);
    let mut driver = Driver::new();
    let mut memory = Model::new();
    for event in [
        Event::Issue {
            actor: 0,
            first: 0,
            count: 1,
            to: 1,
            rights: 3,
        },
        Event::Map {
            actor: 1,
            slot: 1,
            grant: 0,
            page: 0,
            rights: 3,
        },
    ] {
        assert!(memory.apply(event));
        assert!(driver.apply(event));
        compare(&driver.snapshot(), &expected_snapshot(&memory)).unwrap();
    }
    let mut provision = |who: usize, view: usize, addr: u64| {
        driver
            .machine
            .provision_mapped(
                driver.domains[who],
                ContextSpec::worker(who as u64 + 1, who as u64 + 1, who as u64 + 1, 0),
                &code,
                "run",
                &[addr],
                Config::default(),
                &[driver.bindings[view]],
            )
            .unwrap()
    };
    let sender = provision(0, 0, 0);
    let waiter = provision(1, 2, PAGE);
    for (from, to) in [(sender, waiter), (waiter, sender)] {
        driver
            .machine
            .contexts
            .provision_route(Route::Scheduler(from), to)
            .unwrap();
    }
    driver.machine.contexts.bootstrap(0, waiter).unwrap();
    assert_eq!(
        driver
            .machine
            .runtime_wait(0, PAGE, WaitWidth::I32, 0, 10)
            .unwrap(),
        Step::Waiting { context: waiter }
    );
    assert_eq!(
        driver.machine.contexts.yield_now(0),
        Transition::Transferred {
            from: waiter,
            to: sender
        }
    );
    let mut model = WaitModel::default();
    for &event in order.iter().take(prefix.min(3)) {
        let matches = model.apply(event);
        match event {
            Commit::Notify => assert_eq!(
                driver.machine.runtime_notify(0, 0, 1).unwrap(),
                Step::WaitResult {
                    context: sender,
                    result: matches
                }
            ),
            Commit::Revoke => {
                let event = Event::Revoke { actor: 0, grant: 0 };
                assert!(memory.apply(event));
                assert!(driver.apply(event));
            }
            Commit::Timeout => driver.machine.runtime_advance_time(10).unwrap(),
        }
        assert_eq!(
            driver.machine.ownership_mut().ready_waits().count(),
            usize::from(model.winner.is_some())
        );
        compare(&driver.snapshot(), &expected_snapshot(&memory)).unwrap();
        assert_eq!(driver.machine.cpu(waiter).unwrap().pc, 0);
        assert_eq!(driver.machine.cpu(waiter).unwrap().stack, [PAGE]);
    }
    if prefix == 4 {
        // A usable replacement mapping cannot rewrite the old wait's result.
        for event in [
            Event::Release {
                actor: 1,
                slot: 1,
                grant: 0,
            },
            Event::Issue {
                actor: 0,
                first: 0,
                count: 1,
                to: 1,
                rights: 3,
            },
            Event::Map {
                actor: 1,
                slot: 1,
                grant: 1,
                page: 0,
                rights: 3,
            },
        ] {
            assert!(memory.apply(event));
            assert!(driver.apply(event));
            compare(&driver.snapshot(), &expected_snapshot(&memory)).unwrap();
            assert_eq!(driver.machine.ownership_mut().ready_waits().count(), 1);
        }
    }
    assert_eq!(
        driver.machine.contexts.yield_now(0),
        Transition::Transferred {
            from: sender,
            to: waiter
        }
    );
    if mutate_to_last_commit {
        model.winner = order[..prefix.min(3)].last().copied();
    }
    let actual = driver.machine.step().unwrap();
    match model.winner {
        None => assert_eq!(actual, Step::Waiting { context: waiter }),
        Some(Commit::Notify | Commit::Timeout) => {
            assert_eq!(
                actual,
                Step::WaitResult {
                    context: waiter,
                    result: if model.winner == Some(Commit::Notify) {
                        0
                    } else {
                        2
                    }
                }
            );
        }
        Some(Commit::Revoke) => {
            let Step::Fault { context, fault, .. } = actual else {
                panic!("cancelled wait: {actual:?}");
            };
            assert_eq!(context, waiter);
            assert_eq!(
                (fault.pc, fault.cause, fault.info0, fault.info1),
                (0, 0x24, PAGE, (1 << 32) | (2 << 41))
            );
        }
    }
    assert_eq!(driver.machine.cpu(waiter).unwrap().pc, 0);
    assert_eq!(driver.machine.cpu(waiter).unwrap().stack, [PAGE]);
    if matches!(model.winner, Some(Commit::Notify | Commit::Timeout)) {
        let actual = driver.machine.step().unwrap();
        match memory.access(2, 1, false) {
            Ok(value) => {
                assert_eq!(
                    actual,
                    Step::Instruction {
                        context: waiter,
                        pc: 0
                    }
                );
                assert_eq!(
                    driver.machine.cpu(waiter).unwrap().stack,
                    [u64::from(value)]
                );
            }
            Err((cause, reason)) => {
                let Step::Fault { fault, .. } = actual else {
                    panic!("post-wait native load: {actual:?}");
                };
                assert_eq!(
                    (fault.pc, fault.cause, fault.info0, fault.info1),
                    (0, cause, PAGE, (1 << 32) | (reason << 34) | (2 << 41))
                );
                assert_eq!(driver.machine.cpu(waiter).unwrap().stack, [PAGE]);
            }
        }
    }
}

/// Checks all six event orders and verifies that replacing a mapping cannot rewrite the outcome.
#[test]
fn all_serialized_wait_commit_orders_match_every_prefix() {
    let mut cases = 0;
    for a in [Commit::Notify, Commit::Revoke, Commit::Timeout] {
        for b in [Commit::Notify, Commit::Revoke, Commit::Timeout] {
            for c in [Commit::Notify, Commit::Revoke, Commit::Timeout] {
                if a == b || a == c || b == c {
                    continue;
                }
                for prefix in 0..=4 {
                    assert!(
                        std::panic::catch_unwind(|| wait_prefix([a, b, c], prefix, false)).is_ok(),
                        "order={:?}, prefix={prefix}",
                        [a, b, c]
                    );
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 30);
    println!("wait order/prefix cases={cases}");
}

/// A faulty last-wins reference expects cancellation where native delivery still reports notification.
#[test]
#[should_panic(expected = "cancelled wait: WaitResult")]
fn negative_control_detects_last_commit_wins_wait_mutation() {
    wait_prefix([Commit::Notify, Commit::Revoke, Commit::Timeout], 2, true);
}
