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
