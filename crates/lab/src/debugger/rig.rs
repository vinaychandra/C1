//! Run the worker, interrupt handler and idle context on one simulated core.
//!
//! [`Rig::tick`] advances the machine. Only worker steps count toward the next
//! timer deadline. Otherwise a timer with a period of one could interrupt the
//! worker again before it had executed a single instruction.

use anyhow::{Result, anyhow, ensure};
use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{
    contexts::*,
    devices::{Bank, BankRights, Devices},
    machine::{Machine, Step},
};
use serde_json::{Value, json};
use std::sync::LazyLock;

/// Build a tiny native image with one exported `run` function and eight peak slots.
fn image(words: &[u32]) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Image::default()
    };
    image.functions.push(Function {
        peak: 8,
        ..Function::default()
    });
    image.exports.insert("run".into(), 0);
    image
}

/// Idle fallback that waits for work and branches back to its wait instruction.
static IDLE: LazyLock<Image> = LazyLock::new(|| image(&[0xe0000000, 0x10ffffff]));
// The bank token is a persistent local. IRQ.RETURN's status is consumed on the
// next episode, before branching back to the captured-source read.
/// Native IRQ loop that reads the captured source, completes it, and returns to the worker.
static HANDLER: LazyLock<Image> = LazyLock::new(|| {
    let mut code = image(&[
        0x20000000, 0x04000008, 0xe0320001, 0x02000001, 0xe0330006, 0x02000001, 0xe0310002,
        0x02000001, 0x10fffff8,
    ]);
    code.functions[0].sig.params.push(Ty::I64);
    code
});

mod system;
use system::SystemState;

/// Single-core platform fixture with retained worker identity and bounded IRQ diagnostics.
pub(super) struct Rig<'a> {
    /// Optional checked-request exercise, isolated from interrupt handling.
    system: Option<SystemState>,
    /// Authoritative contexts, CPUs, and devices used by every debugger execution mode.
    pub(super) machine: Machine<'a>,
    /// Parent or dispatched child, retained for inspection while interrupted.
    pub(super) worker: ContextId,
    /// Routed handler context with its own persistent operand stack.
    pub(super) irq: ContextId,
    /// Completed worker quanta, excluding IRQ and fault boundaries.
    ticks: u64,
    /// Domain owning the controller and timer assignments used by host controls.
    runtime_domain: DomainId,
    /// Protected interrupt-controller bank assignment.
    controller: u64,
    /// Protected timer bank assignment used to program deadlines.
    timer_bank: u64,
    /// Period between timer deadlines in worker quanta; zero disables periodic scheduling.
    timer: u64,
    /// Absolute worker tick of the next timer deadline, if enabled and representable.
    next_timer: Option<u64>,
    /// Number of committed interrupt entries.
    accepted: u64,
    /// Number of handler transfers back to the original worker.
    returned: u64,
    /// Completed handler instructions and transitions, independent of worker time.
    irq_steps: u64,
    /// Most recent 256 host-control, interrupt, timer, return, and fault observations.
    events: std::collections::VecDeque<Value>,
}

impl<'a> Rig<'a> {
    /// Provision isolated program and runtime domains, route handlers, and enable interrupts.
    pub(super) fn new(program: &'a crate::Program, config: Config, timer: u64) -> Result<Self> {
        ensure!(timer <= 1_000_000, "timer exceeds 1000000 ticks");
        let mut contexts = Contexts::new([config.features]);
        let permission = Permission {
            power: Power::InterruptEnable,
            scope: Scope::Core(0),
        };
        let worker_domain = contexts
            .provision_domain([permission])
            .map_err(|e| anyhow!("{e:?}"))?;
        let runtime_domain = contexts
            .provision_domain([])
            .map_err(|e| anyhow!("{e:?}"))?;
        let mut machine = Machine::new(contexts, Devices::new(4, 0).unwrap());
        let controller = machine
            .devices
            .assign_bank(
                Bank::Controller,
                runtime_domain.raw(),
                0..machine.devices.bank_extent(Bank::Controller),
                BankRights::READ_WRITE,
            )
            .ok_or_else(|| anyhow!("controller assignment failed"))?;
        for source in 0..4 {
            machine
                .devices
                .write(
                    runtime_domain.raw(),
                    controller,
                    0x10008 + 16 * source,
                    4,
                    1,
                )
                .map_err(|e| anyhow!("{e:?}"))?;
        }
        let timer_bank = machine
            .devices
            .assign_bank(
                Bank::Timer,
                runtime_domain.raw(),
                0..24,
                BankRights::READ_WRITE,
            )
            .ok_or_else(|| anyhow!("timer assignment failed"))?;
        let next_timer = (timer != 0).then_some(timer);
        machine
            .devices
            .write(
                runtime_domain.raw(),
                timer_bank,
                8,
                8,
                next_timer.unwrap_or(u64::MAX),
            )
            .map_err(|e| anyhow!("{e:?}"))?;
        // The parent must exist before a launch can name it as the exit destination.
        let worker = machine
            .provision(
                worker_domain,
                ContextSpec::worker(1, 1, 1, config.features),
                &program.image,
                &program.entry,
                &program.args,
                config.clone(),
            )
            .map_err(anyhow::Error::msg)?;
        let system = program
            .system
            .map(|profile| {
                SystemState::prepare(
                    profile,
                    &mut machine,
                    worker_domain,
                    permission,
                    worker,
                    &program.image,
                    config,
                )
            })
            .transpose()?;
        let irq = machine
            .provision(
                runtime_domain,
                ContextSpec::worker(2, 2, 2, 0).with_role(Role::Irq(0)),
                &HANDLER,
                "run",
                &[controller],
                Config::default(),
            )
            .map_err(anyhow::Error::msg)?;
        let idle = machine
            .provision(
                runtime_domain,
                ContextSpec::worker(3, 3, 3, 0).with_role(Role::Idle(0)),
                &IDLE,
                "run",
                &[],
                Config::default(),
            )
            .map_err(anyhow::Error::msg)?;
        machine
            .contexts
            .provision_route(Route::Irq(0), irq)
            .map_err(|e| anyhow!("{e:?}"))?;
        machine
            .contexts
            .provision_route(Route::Idle(0), idle)
            .map_err(|e| anyhow!("{e:?}"))?;
        machine
            .contexts
            .bootstrap(0, worker)
            .map_err(|e| anyhow!("{e:?}"))?;
        // Fill only symbolic argument slots, before the first instruction can issue.
        if let Some(fixture) = &system
            && !program.handles.is_empty()
        {
            let args = machine
                .debug_stack(worker)
                .ok_or_else(|| anyhow!("missing initial argument slots"))?;
            fixture.bind_handles(&program.handles, args)?;
        }
        machine
            .contexts
            .exchange_ie(0, 1)
            .map_err(|e| anyhow!("{e:?}"))?;
        machine.contexts.drop_authority(0, &[permission]);
        machine.devices.exchange_ie(true, 1);
        Ok(Self {
            system,
            machine,
            worker,
            irq,
            ticks: 0,
            runtime_domain,
            controller,
            timer_bank,
            timer,
            next_timer,
            accepted: 0,
            returned: 0,
            irq_steps: 0,
            events: Default::default(),
        })
    }

    /// Record a checked worker instruction, never an interrupt-handler instruction.
    pub(super) fn observe_request(&mut self, word: u32) {
        if let Some(system) = &mut self.system {
            system.observe(&self.machine, self.worker, word);
            if self.pending_child().is_some() {
                self.event("child created", None);
            }
        }
    }

    /// Read target lifetimes from the machine at the current replay boundary.
    pub(super) fn system_state(&self) -> Option<Value> {
        self.system
            .as_ref()
            .map(|s| s.snapshot(&self.machine, self.worker))
    }

    /// Execute one machine boundary, advancing worker time and rearming timers after claims.
    pub(super) fn tick(&mut self) -> Result<Step> {
        let current = self.machine.contexts.current(0);
        let source = self
            .machine
            .devices
            .irq_event(true)
            .map(|event| event.source());
        let step = self.machine.step().map_err(anyhow::Error::msg)?;
        if current == Some(self.worker)
            && matches!(step, Step::Instruction { .. } | Step::Transition(_))
        {
            self.ticks += 1;
            self.machine.devices.advance_ticks(1);
            if self.next_timer == Some(self.ticks) {
                self.event("timer", Some(0));
            }
        }
        if current == Some(self.irq)
            && matches!(step, Step::Instruction { .. } | Step::Transition(_))
        {
            self.irq_steps += 1;
        }
        match step {
            Step::Transition(Transition::Transferred { from, to })
                if from == self.worker
                    && self
                        .system
                        .as_ref()
                        .is_some_and(|system| system.is_child_exit(from, to)) =>
            {
                self.worker = to;
                self.event("parent resumed", None);
            }
            Step::Interrupt { source, .. } => {
                // Deassert the real level timer only after its claim is committed.
                // Handler instructions consume no time, so period 1 still leaves
                // one worker quantum before the next deadline.
                if source == 0
                    && self
                        .next_timer
                        .is_some_and(|deadline| deadline <= self.ticks)
                {
                    self.next_timer = self
                        .ticks
                        .checked_add(self.timer)
                        .filter(|&deadline| deadline != u64::MAX);
                    self.machine
                        .devices
                        .write(
                            self.runtime_domain.raw(),
                            self.timer_bank,
                            8,
                            8,
                            self.next_timer.unwrap_or(u64::MAX),
                        )
                        .map_err(|e| anyhow!("{e:?}"))?;
                }
                self.accepted += 1;
                self.event("interrupt", Some(source));
            }
            Step::Transition(Transition::Transferred { from, to })
                if from == self.irq && to == self.worker =>
            {
                self.returned += 1;
                self.event("return", source);
            }
            Step::Fault { .. } => self.event("fault", source),
            _ => {}
        }
        Ok(step)
    }

    /// Report whether the routed IRQ handler currently owns core zero.
    pub(super) fn active_irq(&self) -> bool {
        self.machine.contexts.current(0) == Some(self.irq)
    }

    /// Pend a supported controller source and record the host action without advancing time.
    pub(super) fn inject(&mut self, source: u32) -> Result<()> {
        ensure!(source <= 3, "IRQ source must be 0..3");
        ensure!(self.machine.devices.pend(source), "IRQ source unavailable");
        self.event("inject", Some(source));
        Ok(())
    }

    /// Reconfiguration schedules from worker time and never cancels an already
    /// pending request, including a level timer that has not yet been claimed.
    pub(super) fn set_timer(&mut self, period: u64) -> Result<()> {
        ensure!(period <= 1_000_000, "timer exceeds 1000000 ticks");
        let next = if period == 0 {
            None
        } else {
            Some(
                self.ticks
                    .checked_add(period)
                    .filter(|&deadline| deadline != u64::MAX)
                    .ok_or_else(|| anyhow!("timer deadline overflow"))?,
            )
        };
        let pending = self
            .machine
            .devices
            .read(self.runtime_domain.raw(), self.controller, 0x10004, 4)
            .map_err(|e| anyhow!("{e:?}"))?
            & 2
            != 0;
        self.machine
            .devices
            .write(
                self.runtime_domain.raw(),
                self.timer_bank,
                8,
                8,
                next.unwrap_or(u64::MAX),
            )
            .map_err(|e| anyhow!("{e:?}"))?;
        if pending {
            self.machine.devices.pend(0);
        }
        self.timer = period;
        self.next_timer = next;
        self.event("timer-set", None);
        Ok(())
    }

    /// Append a worker-PC-stamped observation, evicting the oldest event at capacity.
    fn event(&mut self, kind: &str, source: Option<u32>) {
        if self.events.len() == 256 {
            self.events.pop_front();
        }
        self.events.push_back(json!({"tick": self.ticks, "kind": kind, "source": source, "pc": self.machine.cpu(self.worker).unwrap().pc}));
    }

    /// Serialize interrupt state, worker time, and the native handler's code and stack.
    pub(super) fn state(&self) -> Value {
        let c = self.machine.cpu(self.irq).unwrap();
        let pending: Vec<_> = (0..4)
            .filter(|source| {
                self.machine
                    .devices
                    .read(
                        self.runtime_domain.raw(),
                        self.controller,
                        0x10004 + 16 * source,
                        4,
                    )
                    .is_ok_and(|state| state & 2 != 0)
            })
            .collect();
        let code: Vec<_> = HANDLER
            .words
            .iter()
            .enumerate()
            .map(|(i, &word)| {
                let pc = i as u64 * 4;
                let text = c1_isa::disassemble(word, pc, &HANDLER.records);
                let help = crate::instruction_help::explain(true, &text);
                json!({"pc": pc, "word": format!("{word:08X}"), "text": text, "help": help})
            })
            .collect();
        json!({"active": if self.active_irq() { "irq" } else { "worker" },
            "ie": self.machine.devices.ie(), "ia": self.machine.devices.ia(),
            "source": self.machine.devices.irq_event(true).map(|event| event.source()),
            "pending": pending, "ticks": self.ticks, "timer": self.timer, "nextTimer": self.next_timer, "accepted": self.accepted,
            "returned": self.returned, "irqSteps": self.irq_steps, "events": self.events,
            "irq": {"pc": c.pc, "sp": c.stack.len() * 8, "fp": c.fp * 8,
                "csp": c.depth * 24, "depth": c.depth, "frames": [], "code": code,
                "stack": c.stack.iter().map(|value| format!("{value:016X}")).collect::<Vec<_>>()}})
    }
}

/// Real-machine checks for IRQ preservation, deterministic timing, and bounded diagnostics.
#[cfg(test)]
mod tests {
    use super::*;

    /// Load a short arithmetic worker whose result remains observable after root return.
    fn program() -> crate::Program {
        crate::Program::load(
            "wat",
            "(module (func (export \"run\") (result i32) i32.const 7 i32.const 5 i32.add))",
            false,
            "run",
            &[],
        )
        .unwrap()
    }

    /// Repeated IRQ episodes complete their captured source without disturbing worker state.
    #[test]
    fn captured_source_is_completed_by_native_handler_with_persistent_balanced_stack() {
        let program = program();
        let mut rig = Rig::new(&program, Config::default(), 0).unwrap();
        for source in [0, 3, 1, 2, 0] {
            let before = (
                rig.machine.cpu(rig.worker).unwrap().pc,
                rig.machine.cpu(rig.worker).unwrap().stack.clone(),
            );
            rig.inject(source).unwrap();
            assert!(
                matches!(rig.tick().unwrap(), Step::Interrupt { source: s, .. } if s == source)
            );
            assert!(rig.active_irq());
            assert_eq!(rig.state()["source"], source);
            let mut steps = 0;
            let mut saw_source = false;
            let mut saw_device_write = false;
            while rig.active_irq() {
                assert!(steps < 30);
                let pc = rig.machine.cpu(rig.irq).unwrap().pc;
                let word = HANDLER.words[pc as usize / 4];
                rig.tick().unwrap();
                if word == 0xe0320001 {
                    assert!(
                        rig.machine
                            .cpu(rig.irq)
                            .unwrap()
                            .stack
                            .ends_with(&[u64::from(source), 0])
                    );
                    saw_source = true;
                }
                if word == 0xe0330006 {
                    assert_eq!(rig.machine.cpu(rig.irq).unwrap().stack.last(), Some(&0));
                    saw_device_write = true;
                }
                steps += 1;
            }
            assert!(saw_source && saw_device_write);
            assert_eq!(rig.machine.cpu(rig.irq).unwrap().stack.len(), 2); // bank local and return status
            assert_eq!(rig.machine.cpu(rig.irq).unwrap().depth, 0);
            assert_eq!(
                (
                    rig.machine.cpu(rig.worker).unwrap().pc,
                    rig.machine.cpu(rig.worker).unwrap().stack.clone()
                ),
                before
            );
            assert_eq!(rig.state()["ticks"], 0);
            assert_eq!(rig.state()["pending"], json!([]));
        }
        assert_eq!(rig.state()["accepted"], 5);
        assert_eq!(rig.state()["returned"], 5);
    }

    /// Handler time is excluded so the shortest timer period preserves worker progress and results.
    #[test]
    fn period_one_timer_never_starves_worker_and_matches_uninterrupted_execution() {
        let program = program();
        let mut baseline = Rig::new(&program, Config::default(), 0).unwrap();
        while baseline
            .machine
            .cpu(baseline.worker)
            .unwrap()
            .result
            .is_none()
        {
            baseline.tick().unwrap();
        }
        let mut rig = Rig::new(&program, Config::default(), 1).unwrap();
        let mut calls = 0;
        while rig.machine.cpu(rig.worker).unwrap().result.is_none() {
            assert!(calls < 200, "timer storm starved worker");
            let ticks = rig.state()["ticks"].as_u64().unwrap();
            let irq = rig.active_irq();
            rig.tick().unwrap();
            if irq {
                assert_eq!(rig.state()["ticks"], ticks);
            }
            calls += 1;
        }
        assert!(rig.state()["accepted"].as_u64().unwrap() > 0);
        assert_eq!(rig.state()["accepted"], rig.state()["returned"]);
        assert_eq!(rig.state()["ticks"], baseline.state()["ticks"]);
        assert_eq!(
            rig.machine.cpu(rig.worker).unwrap().result,
            baseline.machine.cpu(baseline.worker).unwrap().result
        );
        assert_eq!(
            rig.machine
                .devices
                .read(rig.runtime_domain.raw(), rig.controller, 12, 4)
                .unwrap(),
            0
        );
    }

    /// Pending IRQs survive timer changes, while duplicate injections coalesce and invalid inputs do nothing.
    #[test]
    fn timer_reconfiguration_and_injection_inside_irq_preserve_pending_work() {
        let program = program();
        let mut rig = Rig::new(&program, Config::default(), 1).unwrap();
        rig.tick().unwrap(); // deadline reached
        rig.set_timer(0).unwrap(); // stop future deadlines, not the existing request
        assert_eq!(rig.state()["nextTimer"], Value::Null);
        assert_eq!(rig.state()["pending"], json!([0]));
        assert!(matches!(
            rig.tick().unwrap(),
            Step::Interrupt { source: 0, .. }
        ));
        rig.inject(3).unwrap();
        rig.inject(3).unwrap(); // coalesces through the controller
        rig.set_timer(2).unwrap();
        let before = rig.state();
        assert!(rig.inject(4).is_err());
        assert!(rig.set_timer(1_000_001).is_err());
        assert_eq!(rig.state(), before);
        assert_eq!(rig.state()["source"], 0);
        assert_eq!(rig.state()["nextTimer"], 3);
        for _ in 0..30 {
            if !rig.active_irq() {
                break;
            }
            rig.tick().unwrap();
        }
        assert!(!rig.active_irq());
        assert!(matches!(
            rig.tick().unwrap(),
            Step::Interrupt { source: 3, .. }
        ));
        for _ in 0..30 {
            if !rig.active_irq() {
                break;
            }
            rig.tick().unwrap();
        }
        assert_eq!(rig.state()["accepted"], 2);
        assert_eq!(rig.state()["returned"], 2);
        assert!(
            matches!(rig.tick().unwrap(), Step::Instruction { context, .. } if context == rig.worker)
        );
        assert_eq!(rig.state()["ticks"], 2);
        assert_eq!(rig.state()["pending"], json!([]));
    }

    /// A failed fetch records a fault without consuming operands, moving the PC, or ticking time.
    #[test]
    fn fault_retains_worker_pc_and_operands_without_advancing_time() {
        let program = program();
        let mut rig = Rig::new(&program, Config::default(), 0).unwrap();
        rig.tick().unwrap();
        let c = rig.machine.cpu(rig.worker).unwrap();
        let before = (c.pc, c.stack.clone(), c.depth);
        let ticks = rig.state()["ticks"].clone();
        rig.machine
            .inject_fetch_failure(rig.worker, before.0)
            .unwrap();
        assert!(
            matches!(rig.tick().unwrap(), Step::Fault { context, fault, .. } if context == rig.worker && fault.pc == before.0 && fault.cause == 0x60)
        );
        let c = rig.machine.cpu(rig.worker).unwrap();
        assert_eq!((c.pc, c.stack.clone(), c.depth), before);
        assert_eq!(rig.state()["ticks"], ticks);
        assert_eq!(
            rig.state()["events"].as_array().unwrap().last().unwrap()["kind"],
            "fault"
        );
        assert!(rig.machine.devices.stop().is_none());
    }

    /// IRQ entry at every call boundary preserves execution, and identical inputs reproduce the trace.
    #[test]
    fn every_native_call_boundary_survives_irq_and_replay_is_identical() {
        let program = crate::Program::load("wat", "(module (func $double (param i32) (result i32) local.get 0 i32.const 2 i32.mul) (func (export \"run\") (result i32) i32.const 7 call $double i32.const 3 i32.add))", false, "run", &[]).unwrap();
        let mut baseline = Rig::new(&program, Config::default(), 0).unwrap();
        let mut boundaries = Vec::new();
        while baseline
            .machine
            .cpu(baseline.worker)
            .unwrap()
            .result
            .is_none()
        {
            let c = baseline.machine.cpu(baseline.worker).unwrap();
            boundaries.push((c.pc, c.stack.clone(), c.depth));
            baseline.tick().unwrap();
        }
        assert!(boundaries.iter().any(|(_, _, depth)| *depth > 0));
        for boundary in 0..boundaries.len() {
            let mut rig = Rig::new(&program, Config::default(), 0).unwrap();
            for _ in 0..boundary {
                rig.tick().unwrap();
            }
            rig.inject((boundary % 4) as u32).unwrap();
            assert!(matches!(rig.tick().unwrap(), Step::Interrupt { .. }));
            for _ in 0..30 {
                if !rig.active_irq() {
                    break;
                }
                rig.tick().unwrap();
            }
            let c = rig.machine.cpu(rig.worker).unwrap();
            assert_eq!((c.pc, c.stack.clone(), c.depth), boundaries[boundary]);
            for _ in boundary..boundaries.len() {
                rig.tick().unwrap();
            }
            assert_eq!(rig.machine.cpu(rig.worker).unwrap().result, Some(vec![17]));
        }
        let trace = || {
            let mut rig = Rig::new(&program, Config::default(), 1).unwrap();
            let mut trace = Vec::new();
            for n in 0..500 {
                if n == 3 {
                    rig.inject(2).unwrap();
                }
                if n == 9 {
                    rig.set_timer(2).unwrap();
                }
                if rig.machine.cpu(rig.worker).unwrap().result.is_some() {
                    return trace;
                }
                let step = rig.tick().unwrap();
                trace.push((step, rig.state()));
            }
            panic!("execution did not finish")
        };
        assert_eq!(trace(), trace());
    }

    /// Event retention stays bounded and displayed handler addresses match native instruction bytes.
    #[test]
    fn events_are_bounded_and_irq_listing_uses_real_byte_pcs() {
        let program = program();
        let mut rig = Rig::new(&program, Config::default(), 0).unwrap();
        assert!(Rig::new(&program, Config::default(), 1_000_001).is_err());
        for _ in 0..300 {
            rig.inject(1).unwrap();
        }
        let state = rig.state();
        assert_eq!(state["events"].as_array().unwrap().len(), 256);
        assert_eq!(state["pending"], json!([1]));
        assert_eq!(state["accepted"], 0);
        for (index, row) in state["irq"]["code"].as_array().unwrap().iter().enumerate() {
            assert_eq!(row["pc"], index * 4);
            assert_eq!(row["word"], format!("{:08X}", HANDLER.words[index]));
            assert_eq!(
                row["text"],
                c1_isa::disassemble(HANDLER.words[index], index as u64 * 4, &HANDLER.records)
            );
        }
    }

    /// Root return retains the worker result and counts as a completed quantum without stopping the device.
    #[test]
    fn worker_root_return_keeps_result_and_counts_terminal_quantum() {
        let program = program();
        let mut rig = Rig::new(&program, c1_cpu::Config::default(), 0).unwrap();
        let mut count = 0;
        while rig.machine.cpu(rig.worker).unwrap().result.is_none() {
            assert!(count < 100);
            rig.tick().unwrap();
            count += 1;
        }
        assert_eq!(rig.machine.cpu(rig.worker).unwrap().result, Some(vec![12]));
        assert_eq!(rig.state()["ticks"], count);
        assert!(rig.machine.devices.stop().is_none());
        assert_eq!(rig.state()["accepted"], 0);
    }
}
