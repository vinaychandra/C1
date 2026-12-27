//! Compare native interrupt handling against independent transition tables.
//!
//! Start with `native_call_and_persistent_handler_match_each_boundary`. The native
//! fixture and model pend the same source; at acceptance the worker's byte PC and
//! private frames stay put while the handler takes over. The handler reads the
//! captured source, completes it, then returns to the worker. The comparison
//! checks both contexts and the controller before and after each step.
//!
//! Seeded schedules vary pending and enable bits for two equal-priority sources
//! and check the interrupt-enable (IE) and interrupt-active (IA) bits separately
//! from source servicing. A serialized second core probes remote migration
//! refusal. A separate case follows a handler fetch fault through repair,
//! resolution and retry to the next pending IRQ.
//!
//! The models never call the native decoder, stepper or arbiter. They cover the
//! fixture programs, not general ISA execution, physical interrupt sources,
//! concurrent cores, worker migration or stale returns. Host provisioning and
//! repair evidence are trusted; event capability allocation is not modeled.
#[path = "reference_irq/model.rs"]
mod model;
#[path = "reference_irq/recovery.rs"]
mod recovery;
use c1_cpu::Config;
use c1_isa::{Function, Image, Signature, Ty};
use c1_platform::{contexts::*, devices::*, machine::*};
use model::{Model, Outcome};

/// Wraps literal instruction words in an image with a `run` entry at byte PC zero.
fn image(words: &[u32]) -> Image {
    let mut code = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    code.functions.push(Function {
        peak: 16,
        ..Default::default()
    });
    code.exports.insert("run".into(), 0);
    code
}
/// Builds the worker that toggles IE, calls an increment callee, and tries a null dispatch.
fn worker() -> Image {
    let mut code = image(&[
        0x04000001, 0xe0010000, 0x02000001, 0x04000063, 0x04000029, 0x18000001, 0x02000001,
        0x02000001, 0x04000000, 0xe0010000, 0x02000001, 0x04000000, 0xe0030000, 0x02000001,
        0x04000001, 0xe0010000, 0x02000001, 0x10fffff2, 0x20000000, 0x04000001, 0x086a0000,
        0x16000001,
    ]);
    code.functions.push(Function {
        entry: 72,
        peak: 4,
        sig: Signature {
            params: vec![Ty::I64],
            results: vec![Ty::I64],
        },
        ..Default::default()
    });
    code
}
/// Builds the handler that reads and completes the captured source, returns, and loops on reentry.
fn handler() -> Image {
    image(&[
        0x04000001, 0x04000008, 0xe0320001, 0x02000001, 0xe0330006, 0x02000001, 0xe0310002,
        0x02000001, 0x10fffff8,
    ])
}
/// Native fixture whose worker and handler indices match the reference CPU slots.
struct Native<'a> {
    m: Machine<'a>,
    ids: [ContextId; 2],
    domain: DomainId,
    ctl: u64,
}
impl<'a> Native<'a> {
    /// Boots the worker on core zero and routes two enabled controller sources to its handler.
    fn new(worker: &'a Image, handler: &'a Image) -> Self {
        let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES; 2]);
        let domain = contexts
            .provision_domain([
                Permission {
                    power: Power::InterruptEnable,
                    scope: Scope::Core(0),
                },
                Permission {
                    power: Power::Schedule,
                    scope: Scope::AllDomains,
                },
            ])
            .unwrap();
        let mut m = Machine::new(contexts, Devices::new(2, 0).unwrap());
        let mut provision = |code, n, role| {
            m.provision(
                domain,
                ContextSpec::worker(n, n, n, 0).with_role(role),
                code,
                "run",
                &[],
                Config::default(),
            )
            .unwrap()
        };
        let ids = [
            provision(worker, 1, Role::Worker),
            provision(handler, 2, Role::Irq(0)),
        ];
        m.contexts.provision_route(Route::Irq(0), ids[1]).unwrap();
        m.contexts.bootstrap(0, ids[0]).unwrap();
        let ctl = m
            .devices
            .assign_bank(
                Bank::Controller,
                domain.raw(),
                0..0x20000,
                BankRights::READ_WRITE,
            )
            .unwrap();
        assert_eq!(ctl, 1, "fixture's encoded controller token");
        for source in 0..2 {
            m.devices
                .write(domain.raw(), ctl, 0x10008 + source * 16, 4, 1)
                .unwrap();
        }
        Self {
            m,
            ids,
            domain,
            ctl,
        }
    }
    /// Samples both CPUs, controller bits and masks; also checks the native frame count.
    fn observed(&self) -> Snapshot {
        Snapshot {
            cpus: self.ids.map(|id| {
                let c = self.m.cpu(id).unwrap();
                assert_eq!(c.depth, c.debug_frames().count());
                model::Cpu {
                    pc: c.pc,
                    stack: c.stack.clone(),
                    fp: c.fp,
                    function: c.function,
                    frames: c.debug_frames().collect(),
                }
            }),
            active: self
                .ids
                .iter()
                .position(|&id| self.m.contexts.current(0) == Some(id))
                .unwrap_or(2),
            masks: self.m.contexts.masks(0).unwrap(),
            device_masks: (self.m.devices.ie(), self.m.devices.ia()),
            source: self.m.devices.irq_event(true).map(|e| e.source() as usize),
            bits: [0, 1].map(|s| {
                self.m
                    .devices
                    .read(self.domain.raw(), self.ctl, 0x10004 + s * 16, 4)
                    .unwrap()
            }),
        }
    }
    /// Reduces a native step to the reference outcome, checking transfer direction.
    fn step(&mut self) -> Outcome {
        match self.m.step().unwrap() {
            Step::Instruction { .. } => Outcome::Instruction,
            Step::Interrupt { from, to, source } => {
                assert_eq!([from, to], self.ids);
                Outcome::Interrupt(source as usize)
            }
            Step::Transition(Transition::Transferred { from, to }) => {
                assert_eq!([to, from], self.ids);
                Outcome::Return
            }
            Step::Transition(Transition::Stayed(Status::Unavailable)) => Outcome::Refused,
            other => panic!("unexpected native transition: {other:?}"),
        }
    }
}
/// State compared at a boundary; active index two means neither modeled CPU runs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    cpus: [model::Cpu; 2],
    active: usize,
    masks: (bool, bool),
    device_masks: (bool, bool),
    source: Option<usize>,
    bits: [u64; 2],
}
/// Packs the oracle's source flags into controller register bits and derives IA from capture.
fn expected(m: &Model) -> Snapshot {
    let masks = (m.ie, m.source.is_some());
    Snapshot {
        cpus: m.cpus.clone(),
        active: m.active,
        masks,
        device_masks: masks,
        source: m.source,
        bits: [0, 1].map(|s| {
            u64::from(m.enabled[s])
                | (u64::from(m.pending[s]) << 1)
                | (u64::from(m.servicing[s]) << 2)
        }),
    }
}
/// Checks boundary state, context residency and that repeated event reads do not consume the source.
fn compare(native: &Native<'_>, model: &Model, label: &str) {
    assert_eq!(native.observed(), expected(model), "{label}");
    if let Some(source) = model.source {
        for _ in 0..2 {
            assert_eq!(
                native.m.contexts.event_read(0, EventField::Info0),
                EventRead::success(source as u64),
                "{label}"
            );
            assert_eq!(
                native.m.contexts.event_read(0, EventField::Cause),
                EventRead::success(1 << 63),
                "{label}"
            );
        }
    }
    for (i, id) in native.ids.iter().enumerate() {
        assert_eq!(
            native.m.contexts.state(*id),
            Some(if model.active == i {
                State::Running
            } else {
                State::Suspended
            }),
            "{label}"
        );
    }
}

/// Finds the first divergent step even if a later return would hide the bad PC, frame or stack.
#[test]
fn native_call_and_persistent_handler_match_each_boundary() {
    let w = worker();
    let h = handler();
    let mut n = Native::new(&w, &h);
    let mut r = Model::default();
    for boundary in 0..200 {
        if [0, 15, 29, 60, 61, 99].contains(&boundary) {
            let source = boundary % 2;
            n.m.devices.pend(source as u32);
            r.pend(source);
        }
        compare(&n, &r, &format!("before {boundary}"));
        assert_eq!(n.step(), r.step(), "boundary {boundary}");
        compare(&n, &r, &format!("after {boundary}"));
    }
}

/// Requires IRQs at worker call boundaries, including under varied masks and re-pends.
/// Serialized remote dispatch must leave the IRQ role on core zero.
#[test]
fn seeded_adversarial_schedules_and_remote_migration_refusal() {
    use std::collections::BTreeSet;
    let w = worker();
    let h = handler();
    let mut visited = BTreeSet::new();
    let mut interrupted = BTreeSet::new();
    let mut returns = 0;
    let mut covered = [false; 5];
    let mut remote_refusals = 0;
    for seed in [1_u64, 0x531c, 0xdead_beef, u64::MAX] {
        let mut rng = seed;
        let mut n = Native::new(&w, &h);
        let mut r = Model::default();
        let reference = u32::try_from(n.ids[1].raw()).unwrap();
        assert!(reference < 0x800000);
        let remote = image(&[0x04000000 | reference, 0xe0030000, 0x02000001].repeat(200));
        let remote_id =
            n.m.provision(
                n.domain,
                ContextSpec::worker(3, 3, 3, 0),
                &remote,
                "run",
                &[],
                Config::default(),
            )
            .unwrap();
        n.m.contexts.bootstrap(1, remote_id).unwrap();
        for boundary in 0..3000 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            // Identical external stimuli, never native output, drive the oracle.
            if rng % 7 == 0 {
                let s = (rng >> 32) as usize % 2;
                assert!(n.m.devices.pend(s as u32));
                r.pend(s);
                assert!(n.m.devices.pend(s as u32));
                r.pend(s); // coalescing
            }
            if rng % 31 == 0 {
                let s = (rng >> 24) as usize % 2;
                let enabled = rng & 0x100 != 0;
                n.m.devices
                    .write(
                        n.domain.raw(),
                        n.ctl,
                        0x10000 + s as u64 * 16 + if enabled { 8 } else { 12 },
                        4,
                        1,
                    )
                    .unwrap();
                r.enabled[s] = enabled;
            }
            let label = format!("seed {seed:x} boundary {boundary}");
            compare(&n, &r, &label);
            covered[0] |= !r.ie && r.pending.iter().any(|p| *p);
            covered[1] |= (0..2).any(|s| r.pending[s] && r.servicing[s]);
            covered[2] |= r.active == 1 && r.cpus[1].pc == 24 && r.pending.iter().any(|p| *p);
            covered[3] |= r.active == 1 && r.cpus[1].pc == 28 && r.cpus[1].stack == [0];
            covered[4] |= (0..2).any(|s| r.pending[s] && !r.enabled[s]);
            visited.insert((r.active, r.cpus[r.active].pc));
            let worker_pc = r.cpus[0].pc;
            let predicted = r.step();
            assert_eq!(n.step(), predicted, "{label}");
            if matches!(predicted, Outcome::Interrupt(_)) {
                interrupted.insert(worker_pc);
            }
            if predicted == Outcome::Return {
                returns += 1;
            }
            compare(&n, &r, &label);
            if boundary % 19 == 0 {
                // A real E003 on another serialized core cannot migrate a core-0 IRQ role.
                for (offset, suffix) in [(4, vec![n.ids[1].raw()]), (8, vec![1]), (12, vec![])] {
                    let step = n.m.step_remote(1).unwrap();
                    if offset == 8 {
                        assert_eq!(
                            step,
                            Step::Transition(Transition::Stayed(Status::Unavailable))
                        );
                        remote_refusals += 1;
                    } else {
                        assert!(matches!(step, Step::Instruction { .. }));
                    }
                    let cpu = n.m.cpu(remote_id).unwrap();
                    assert_eq!(cpu.pc, (boundary / 19 * 12 + offset) as u64);
                    assert_eq!(cpu.stack, suffix);
                    assert_eq!(n.m.contexts.current(1), Some(remote_id));
                    assert_eq!(n.m.contexts.masks(1), Some((false, false)));
                    compare(&n, &r, &label);
                }
            }
        }
    }
    for pc in (0..=84).step_by(4) {
        assert!(visited.contains(&(0, pc)), "worker coverage {pc}");
    }
    for pc in (0..=32).step_by(4) {
        assert!(visited.contains(&(1, pc)), "handler coverage {pc}");
    }
    for pc in [20, 24, 72, 76, 80, 84] {
        assert!(interrupted.contains(&pc), "call boundary IRQ coverage {pc}");
    }
    assert!(returns > 100, "must exercise repeated persistent episodes");
    assert_eq!(covered, [true; 5], "adversarial state coverage");
    eprintln!(
        "seeded coverage: {returns} native IRQ returns, {remote_refusals} native remote refusals, interrupted PCs {interrupted:?}"
    );
}

/// A changed native operand must disagree even when the step outcome matches.
/// Isolated mutations also check that each sampled dimension affects equality.
#[test]
fn negative_control_rejects_native_operand_and_snapshot_corruption() {
    let mut w = worker();
    let h = handler();
    w.words[3] = 0x04000062; // one-sided mutation: 98 instead of the specified 99
    let mut n = Native::new(&w, &h);
    let mut r = Model::default();
    for _ in 0..3 {
        assert_eq!(n.step(), r.step());
        compare(&n, &r, "before mutation");
    }
    assert_eq!(n.step(), r.step());
    assert_ne!(
        n.observed(),
        expected(&r),
        "comparator must catch native mutation"
    );
    assert_eq!(n.observed().cpus[0].stack, [98]);
    assert_eq!(r.cpus[0].stack, [99]);
    // Each observed dimension participates in equality, not merely the final result.
    let original = expected(&r);
    let mut mutations = vec![original.clone(); 6];
    mutations[0].cpus[0].pc += 4;
    mutations[1].cpus[0].frames.push((24, 0, 0));
    mutations[2].bits[0] ^= 2;
    mutations[3].source = Some(0);
    mutations[4].device_masks.1 = true;
    mutations[5].cpus[1].stack.push(0);
    for changed in mutations {
        assert_ne!(original, changed);
    }
}

/// Worker and handler stay frozen until repair and resolution permit retry.
/// The retried handler returns before the preserved pending IRQ is delivered.
#[test]
fn precise_irq_fetch_fault_requires_repair_resolve_and_retry() {
    let w = worker();
    let h = handler();
    let rec = image(&[
        0xe0320003, 0x02000001, 0x04000001, 0xe0300051, 0x02000001, 0xe0310004, 0x02000001,
        0xe0320003, 0x02000001, 0x04000001, 0xe0300051, 0x02000001, 0xe0310004,
    ]);
    let mut n = Native::new(&w, &h);
    let mut r = Model::default();
    let recovery_id =
        n.m.provision(
            n.domain,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &rec,
            "run",
            &[],
            Config::default(),
        )
        .unwrap();
    n.m.contexts
        .provision_route(Route::Fault(n.domain), recovery_id)
        .unwrap();
    for _ in 0..6 {
        assert_eq!(n.step(), r.step());
        compare(&n, &r, "worker prefix");
    }
    assert_eq!(r.cpus[0].frames, [(24, 0, 0)]);
    n.m.devices.pend(0);
    r.pend(0);
    for _ in 0..3 {
        assert_eq!(n.step(), r.step());
        compare(&n, &r, "IRQ prefix");
    }
    assert_eq!(r.cpus[1].pc, 8);
    n.m.inject_fetch_failure(n.ids[1], 8).unwrap();
    let Step::Fault {
        context,
        fault,
        transition,
    } = n.m.step().unwrap()
    else {
        panic!("expected precise fetch fault")
    };
    assert_eq!(context, n.ids[1]);
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (8, 0x60, 0, 0x30155)
    );
    assert_eq!(
        transition,
        Transition::Transferred {
            from: n.ids[1],
            to: recovery_id
        }
    );
    let event = n.m.contexts.event_read(0, EventField::Occurrence);
    assert_eq!(event.status, Status::Success);
    assert_ne!(event.value, 0);
    assert!(!n.ids.iter().any(|id| id.raw() == event.value));
    let mut recovery = recovery::Recovery::new(event.value);
    n.m.devices.pend(0);
    r.pend(0);
    n.m.devices.pend(1);
    r.pend(1);
    for boundary in 0..13 {
        if boundary == 7 {
            assert!(n.m.confirm_fetch_repair(0).is_err());
            n.m.confirm_fetch_repair(event.value).unwrap();
            recovery.repaired = true;
        }
        recovery.step();
        let actual = n.m.step().unwrap();
        if recovery.returned {
            assert_eq!(
                actual,
                Step::Transition(Transition::Transferred {
                    from: recovery_id,
                    to: n.ids[1]
                })
            );
        } else if boundary == 5 {
            assert_eq!(
                actual,
                Step::Transition(Transition::Stayed(Status::Unavailable))
            );
        } else {
            assert!(matches!(actual, Step::Instruction { .. }));
        }
        let cpu = n.m.cpu(recovery_id).unwrap();
        assert_eq!(
            (cpu.pc, &cpu.stack),
            (recovery.pc, &recovery.stack),
            "recovery boundary {boundary}"
        );
        assert_eq!((cpu.fp, cpu.depth, cpu.function), (0, 0, 0));
        assert_eq!(cpu.debug_frames().count(), 0);
        let mut wanted = expected(&r);
        if !recovery.returned {
            wanted.active = 2;
        }
        assert_eq!(
            n.observed(),
            wanted,
            "frozen worker and IRQ at recovery boundary {boundary}"
        );
        assert_eq!(
            n.m.contexts.current(0),
            Some(if recovery.returned {
                n.ids[1]
            } else {
                recovery_id
            })
        );
        assert_eq!(n.m.contexts.state(n.ids[0]), Some(State::Suspended));
        assert_eq!(
            n.m.contexts.event_read(0, EventField::Occurrence).status,
            if recovery.resolved {
                Status::Unavailable
            } else {
                Status::Success
            }
        );
    }
    assert!(recovery.returned);
    assert!(n.m.confirm_fetch_repair(event.value).is_err());
    // Pending requests survive the entire fault episode. Retry resumes the exact
    // handler instruction, completes source 0, and then arbitration selects 1.
    for _ in 0..5 {
        assert_eq!(n.step(), r.step());
        compare(&n, &r, "recovered handler");
    }
    assert_eq!(r.active, 0);
    assert_eq!(r.step(), Outcome::Interrupt(1));
    assert_eq!(n.step(), Outcome::Interrupt(1));
    compare(&n, &r, "pending after recovery");
}

/// A pending source survives disabled IE and is claimed without advancing the newly enabled worker.
#[test]
fn reference_claim_waits_for_enable_and_preserves_interrupted_pc() {
    let mut m = Model::default();
    m.pend(0);
    assert_eq!(m.step(), Outcome::Instruction);
    assert_eq!(m.cpus[0].pc, 4);
    assert_eq!(m.pending, [true, false]);
    assert_eq!(m.step(), Outcome::Instruction);
    assert!(m.ie);
    assert_eq!(m.step(), Outcome::Interrupt(0));
    assert_eq!(m.cpus[0].pc, 8);
    assert_eq!(m.pending, [false, false]);
    assert_eq!(m.servicing, [true, false]);
}
