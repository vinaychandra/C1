//! Compare native dispatch boundaries, not just the final CLI output.
use super::*;

/// Inspect the retained CPU only from the test, never from the scheduler.
fn continuation(cpu: &c1_cpu::Cpu<'_>) -> impl PartialEq + std::fmt::Debug + use<> {
    (
        cpu.pc,
        cpu.fp,
        cpu.function,
        cpu.stack.clone(),
        cpu.debug_frames().collect::<Vec<_>>(),
    )
}

/// Every preemption must have an ordered device completion and an exact later resume.
#[test]
fn the_guest_services_each_deadline_and_resumes_the_saved_frame() {
    let images = Images::build().unwrap();
    let mut monitor = Monitor::new(&images).unwrap();
    let mut saved = [None, None];
    let mut resumed = [0; 2];
    let mut writes = Vec::new();
    let mut claims = 0;
    let mut handoffs = 0;
    monitor
        .execute(
            |board, tick, step| {
                let machine = &board.machine;
                match *step {
                    Step::Interrupt { from, to, source } => {
                        claims += 1;
                        assert_eq!(tick, claims * 128);
                        assert_eq!((source, to), (0, board.handler));
                        assert!(machine.devices.ia());
                        let index = board.apps.iter().position(|&app| app == from).unwrap();
                        assert!(
                            saved[index]
                                .replace(continuation(machine.cpu(from).unwrap()))
                                .is_none()
                        );
                    }
                    Step::Instruction { context, pc } if context == board.handler => {
                        let word = images.handler.image.words[pc as usize / 4];
                        if matches!(word, 0xe0330007 | 0xe0330006) {
                            assert_eq!(machine.cpu(context).unwrap().stack.last(), Some(&0));
                            writes.push(word);
                        }
                    }
                    Step::Transition(Transition::Transferred { from, to })
                        if from == board.handler =>
                    {
                        assert_eq!(to, board.scheduler);
                        assert_eq!(writes, [0xe0330007, 0xe0330006]);
                        writes.clear();
                        assert!(!machine.devices.ia());
                        handoffs += 1;
                    }
                    Step::Transition(Transition::Transferred { from, to })
                        if from == board.scheduler =>
                    {
                        if let Some(i) = board.apps.iter().position(|&id| id == to)
                            && let Some(before) = saved[i].take()
                        {
                            assert_eq!(continuation(machine.cpu(to).unwrap()), before);
                            resumed[i] += 1;
                        }
                    }
                    _ => {}
                }
            },
            |_| {},
        )
        .unwrap();
    assert!(resumed.iter().all(|count| *count > 0));
    assert_eq!(resumed.iter().sum::<u64>(), claims);
    assert_eq!(handoffs, claims);
    assert!(
        monitor
            .board
            .apps
            .iter()
            .all(|&id| monitor.board.machine.contexts.state(id).is_none())
    );
}

/// The OS, not the trace driver, must decide what to do with a failed SWITCH.
#[test]
fn a_bad_boot_handle_reaches_the_schedulers_refusal_path() {
    let images = Images::build().unwrap();
    let mut monitor = Monitor::new(&images).unwrap();
    // Zero denotes an empty queue slot. Supply a nonzero, unresolvable target instead.
    monitor
        .board
        .machine
        .debug_stack(monitor.board.scheduler)
        .unwrap()[0] = u64::MAX;
    let mut refused = false;
    let mut trapped = false;
    let result = monitor.execute(
        |board, _, step| match *step {
            Step::Transition(Transition::Stayed(Status::Unavailable)) => refused = true,
            Step::Fault { context, .. } if context == board.scheduler => trapped = true,
            Step::Transition(Transition::Transferred { to, .. }) if board.apps.contains(&to) => {
                panic!("unexpected activation")
            }
            _ => {}
        },
        |_| {},
    );
    assert!(
        result.is_err() && refused && trapped,
        "{result:?}, refused={refused}, trapped={trapped}"
    );
}
/// A failure after dispatch belongs to the failing worker, not the caller of Run.
#[test]
fn a_worker_fetch_failure_keeps_the_last_inspectable_stop() {
    let images = Images::build().unwrap();
    let mut monitor = Monitor::new(&images).unwrap();
    let app = monitor.board.apps[0];
    let pc = monitor.board.machine.cpu(app).unwrap().pc;
    monitor.board.machine.inject_fetch_failure(app, pc).unwrap();
    let run = serde_json::from_value(json!({"mode":"run"})).unwrap();
    let state = monitor.advance(run).unwrap();
    assert_eq!(state["stop"], "fault");
    let event = state["events"].as_array().unwrap().last().unwrap();
    assert_eq!(event["context"], "a");
    assert_eq!(event["pc"], pc);
    // No domain fault handler: the machine retires A and dispatches its scheduler.
    assert_eq!(state["active"], "scheduler");
    assert_eq!(state["contexts"][1]["status"], "terminated");
    assert_eq!(state["last"]["text"], "context.switch");
    assert!(state["done"].as_bool().unwrap());
}
/// The live fixture must reuse B's actual dirty allocation and preserve A across the handoff.
#[test]
fn phase_one_reuses_the_dirty_page_and_resumes_each_saved_stack() {
    let images = Images::for_scenario(true).unwrap();
    let mut monitor = Monitor::new(&images).unwrap();
    let [a, b] = monitor.board.apps;
    let c = monitor.board.successor.unwrap().root;
    let mut dirty = None;
    let mut saved = std::collections::HashMap::new();
    let mut resumed = std::collections::HashSet::new();
    let mut saw_clean = false;
    let mut observe = |board: &Board<'_>, _: u64, step: &Step| {
        let cpu = |id| board.machine.cpu(id).unwrap();
        match *step {
            Step::Fault { context, .. } if context == b => {
                let page = &cpu(b).memories[0];
                assert!(page.windows(4).any(|bytes| bytes == [0xa5; 4]));
                dirty = Some(page.as_ptr());
            }
            Step::Interrupt { from, .. } => {
                assert!(saved.insert(from, continuation(cpu(from))).is_none());
            }
            Step::Transition(Transition::Transferred { to, .. }) if to == a || to == c => {
                if let Some(old) = saved.remove(&to) {
                    assert_eq!(old, continuation(cpu(to)));
                    resumed.insert(to);
                }
                if to == c && !saw_clean {
                    let page = &cpu(c).memories[0];
                    assert_eq!(Some(page.as_ptr()), dirty);
                    assert!(page.iter().all(|b| *b == 0));
                    saw_clean = true;
                }
            }
            _ => {}
        }
    };
    monitor.execute(&mut observe, |_| {}).unwrap();
    assert!(monitor.board.machine.cpu(b).is_none() && monitor.board.machine.cpu(c).is_none());
    monitor.load(SAMPLE).unwrap();
    assert!(monitor.board.machine.cpu(c).is_none());
    monitor.execute(observe, |_| {}).unwrap();
    assert!(saw_clean && resumed.contains(&a) && resumed.contains(&c));
    assert!(saved.is_empty());
    for id in [a, b, c] {
        assert!(monitor.board.machine.cpu(id).is_none());
    }
}

/// A looping program must not prevent cleanup; a fault must not produce a made-up result.
#[test]
fn phase_one_bounds_uncooperative_and_faulting_replacements() {
    for (source, outcome) in [
        ("pub fn run() -> u32 {loop {}}", "lease expired"),
        (
            "pub fn run() -> u32 {core::arch::wasm32::unreachable()}",
            "C fault",
        ),
    ] {
        let images = Images::for_scenario(true).unwrap();
        let mut monitor = Monitor::new(&images).unwrap();
        monitor.execute(|_, _, _| {}, |_| {}).unwrap();
        monitor.load(source).unwrap();
        let mut log = Vec::new();
        monitor
            .execute(|_, _, _| {}, |event| log.push(event.text.clone()))
            .unwrap();
        assert!(log.iter().any(|s| s.contains(outcome)), "missing {outcome}");
        assert!(!log.iter().any(|s| s.contains("C finished")));
        assert!(log.iter().any(|s| s.contains("released C")));
        assert_eq!(log.last().unwrap(), "idle: WAIT");
    }
}

/// With the debugger entirely absent, changing only B's posted word must change A's return.
#[test]
fn ipc_reply_comes_from_the_service_not_a_host_or_client_calculation() {
    let mut images = Images::build_board(false, Some(ipc::Options::default())).unwrap();
    let (_, service) = images.service.as_mut().unwrap();
    let changed = service.source.replace("| answer as u64;", "| 13579_u64;");
    assert_ne!(changed, service.source);
    *service = Code::compile(&changed, &["context_yield", "window_map", "window_release"]).unwrap();
    let mut board = Board::provision(&images).unwrap();
    let [a, b] = board.apps;
    let mut results = [None; 2];
    for _ in 0..10000 {
        let step = board.advance().unwrap();
        if let Step::Transition(Transition::Transferred { from, .. }) = step {
            for (id, result) in [a, b].into_iter().zip(&mut results) {
                if from == id
                    && let Some(values) = &board.machine.cpu(id).unwrap().result
                {
                    *result = Some(values[0]);
                }
            }
        }
        if board.halted(&step).unwrap() {
            assert_eq!(results, [Some(13579), Some(2)]);
            return;
        }
    }
    panic!("The unobserved board never reached idle");
}

/// Interrupt immediately before and after the publication store, checking the full continuation.
#[test]
fn ipc_survives_preemption_at_the_reply_boundary() {
    let images = Images::build_board(false, Some(ipc::Options::default())).unwrap();
    for after in [false, true] {
        let mut board = Board::provision(&images).unwrap();
        let [a, b] = board.apps;
        let mut saved = None;
        let mut interrupted = false;
        let mut target = None;
        let mut resumed = false;
        let mut answer = None;
        for _ in 0..10000 {
            let cpu = board.machine.cpu(b);
            // Select the actual tagged store by its value and opcode, never a version-specific PC.
            let publish = !interrupted
                && board.machine.contexts.current(0) == Some(b)
                && cpu.is_some_and(|cpu| {
                    let word = images.service.as_ref().unwrap().1.image.words[cpu.pc as usize / 4];
                    matches!(word >> 24, 0x4f | 0x6f)
                        && cpu.stack.last() == Some(&((1_u64 << 32) | 42))
                });
            if publish && !after {
                target = Some(cpu.unwrap().pc);
                assert!(board.machine.devices.pend(0));
            }
            let step = board.advance().unwrap();
            if let Some(pc) = target.take() {
                assert!(matches!(step,Step::Interrupt{from,..} if from==b));
                let cpu = board.machine.cpu(b).unwrap();
                assert_eq!(pc, cpu.pc);
                interrupted = true;
                saved = Some(continuation(cpu));
            }
            if publish
                && after
                && let Step::Instruction { pc, .. } = step
            {
                target = Some(pc + 4);
                assert!(board.machine.devices.pend(0));
            }
            if let Step::Transition(Transition::Transferred { from, to }) = step {
                if to == b
                    && let Some(saved) = saved.take()
                {
                    assert_eq!(saved, continuation(board.machine.cpu(b).unwrap()));
                    resumed = true;
                }
                if from == a
                    && let Some(values) = &board.machine.cpu(a).unwrap().result
                {
                    answer = Some(values[0]);
                }
            }
            if board.halted(&step).unwrap() {
                break;
            }
        }
        assert!(interrupted && resumed && saved.is_none());
        assert_eq!(answer, Some(49));
    }
}
/// Replace one *guest* instruction at a time: the native window must enforce direction on access.
#[test]
fn ipc_service_cannot_read_replies_or_write_requests_or_control() {
    let mut images = Images::build_board(false, Some(ipc::Options::default())).unwrap();
    let original = images.service.as_ref().unwrap().1.source.clone();
    for (probe, address) in [
        ("write(REQUEST,99);", 131072),
        ("write(0,99);", 65536),
        ("let _ = read(REPLY);", 196608),
    ] {
        let changed = original.replace(
            "let operands = read(REQUEST);",
            &format!("{probe} let operands = read(REQUEST);"),
        );
        assert_ne!(changed, original);
        images.service.as_mut().unwrap().1 =
            Code::compile(&changed, &["context_yield", "window_map", "window_release"]).unwrap();
        let mut board = Board::provision(&images).unwrap();
        let mut denied = false;
        for _ in 0..2000 {
            if let Step::Fault { context, fault, .. } = board.advance().unwrap() {
                assert_eq!(context, board.apps[1]);
                assert_eq!((fault.cause, fault.info0), (0x22, address));
                denied = true;
                break;
            }
        }
        assert!(denied, "unexpected access: {probe}");
    }
}
