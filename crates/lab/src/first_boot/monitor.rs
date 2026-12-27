//! A paused system debugger. Inspecting a context never dispatches it.
use super::*;
use c1_platform::contexts::State;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

/// A stable debugger name, distinct from the machine's opaque context reference.
#[derive(Clone, Copy)]
struct Task<'a> {
    key: &'static str,
    label: &'static str,
    image: &'static str,
    code: &'a Code,
    id: ContextId,
    domain: u64,
}

impl<'a> Board<'a> {
    /// A and B intentionally share an executable, not a breakpoint namespace or CPU.
    fn tasks(&self) -> [Task<'a>; 5] {
        let [a, b, os] = self.domains;
        let images = self.images;
        [
            Task {
                key: "scheduler",
                label: "Scheduler",
                image: "scheduler",
                code: &images.scheduler,
                id: self.scheduler,
                domain: os,
            },
            Task {
                key: "a",
                label: "App A",
                image: "application",
                code: &images.application,
                id: self.apps[0],
                domain: a,
            },
            Task {
                key: "b",
                label: "App B",
                image: "application",
                code: &images.application,
                id: self.apps[1],
                domain: b,
            },
            Task {
                key: "handler",
                label: "IRQ handler",
                image: "handler",
                code: &images.handler,
                id: self.handler,
                domain: os,
            },
            Task {
                key: "idle",
                label: "Idle",
                image: "idle",
                code: &images.idle,
                id: self.idle,
                domain: os,
            },
        ]
    }
}

/// An interrupt can have the same tick as the preceding instruction. Seek by boundary.
#[derive(Serialize)]
pub(super) struct Event {
    boundary: u64,
    pub(super) tick: u64,
    kind: &'static str,
    pub(super) text: String,
    context: &'static str,
    pc: Option<u64>,
}

/// Commands never name a host path, supply code or pick the next runnable context.
#[derive(Deserialize)]
pub(crate) struct Command {
    mode: Mode,
    target: Option<u64>,
    #[serde(default)]
    breakpoints: Vec<Breakpoint>,
}

/// Byte addresses are only meaningful in the owning context.
#[derive(Deserialize)]
struct Breakpoint {
    context: String,
    pc: u64,
}

/// Stop policies applied to one stream of native boundaries.
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Isa,
    Wasm,
    Source,
    Event,
    Irq,
    Run,
    Reset,
    Back,
    Seek,
}

/// One live board per server, independent of the single-program editor.
pub(crate) struct Monitor<'a> {
    pub(super) board: Board<'a>,
    tick: u64,
    boundary: u64,
    interrupts: u64,
    started: HashSet<ContextId>,
    results: HashMap<ContextId, u64>,
    events: VecDeque<Event>,
    last: Option<(Task<'a>, Option<u64>)>,
    stop: &'static str,
    done: bool,
}

impl<'a> Monitor<'a> {
    /// Reuse sealed images but provision fresh CPUs, grants and device state.
    pub(crate) fn new(images: &'a Images) -> Result<Self> {
        Ok(Self {
            board: Board::provision(images)?,
            tick: 0,
            boundary: 0,
            interrupts: 0,
            started: HashSet::new(),
            results: HashMap::new(),
            events: VecDeque::new(),
            last: None,
            stop: "ready",
            done: false,
        })
    }

    /// Match the active context before issue, rather than attributing a switch to its target.
    fn current(&self) -> (Task<'a>, u64) {
        let m = &self.board.machine;
        let task = self
            .board
            .tasks()
            .into_iter()
            .find(|t| Some(t.id) == m.contexts.current(0))
            .expect("running First Boot context");
        (task, m.cpu(task.id).unwrap().pc)
    }

    /// Disassemble only the last issued instruction, never the interrupted word.
    fn last(&self) -> Option<Value> {
        let (task, pc) = self.last?;
        let image = &task.code.image;
        let text = pc.map_or_else(
            || "Timer IRQ accepted before fetch".into(),
            |pc| c1_isa::disassemble(image.words[pc as usize / 4], pc, &image.records),
        );
        Some(json!({"context":task.key,"pc":pc,"text":text}))
    }

    /// Identify the issuing context and the effect that the machine actually committed.
    fn describe(
        &mut self,
        task: Task<'a>,
        pc: u64,
        step: &Step,
        operand: Option<u64>,
    ) -> Option<(&'static str, String)> {
        let board = &self.board;
        let m = &board.machine;
        match *step {
            Step::Interrupt { .. } => {
                self.interrupts += 1;
                Some((
                    "irq",
                    format!(
                        "timer interrupted {}  pc={pc:#x}",
                        task.label.trim_start_matches("App ")
                    ),
                ))
            }
            Step::Transition(Transition::Transferred { from, to }) => {
                if from == board.handler {
                    return Some(("schedule", "IRQ -> scheduler".into()));
                }
                if to == board.idle {
                    return Some(("dispatch", "scheduler -> idle".into()));
                }
                if from == board.scheduler {
                    let action = if self.started.insert(to) {
                        "start"
                    } else {
                        "resume"
                    };
                    let name = if to == board.apps[0] { "A" } else { "B" };
                    return Some((
                        action,
                        format!("scheduler -> {name} ({action})  pc={:#x}", m.cpu(to)?.pc),
                    ));
                }
                let result = *m.cpu(from)?.result.as_ref()?.first()?;
                self.results.insert(from, result);
                Some((
                    "exit",
                    format!(
                        "{} finished: {result} (debugger observation)",
                        task.label.trim_start_matches("App ")
                    ),
                ))
            }
            Step::Transition(Transition::Stayed(status)) => {
                Some(("status", format!("switch returned {status:?}")))
            }
            Step::Instruction { context, .. } => {
                let word = task.code.image.words[pc as usize / 4];
                if !matches!(word, 0xe0330006 | 0xe0330007 | 0xe0300021) {
                    return None;
                }
                let status = *m.cpu(context)?.stack.last()?;
                if status != 0 {
                    return Some(("status", format!("request refused: status {status}")));
                }
                match word {
                    0xe0300021 => {
                        let name = if operand? == board.apps[0].raw() {
                            "A"
                        } else {
                            "B"
                        };
                        Some(("release", format!("scheduler released {name}")))
                    }
                    0xe0330006 if context == board.handler => {
                        Some(("complete", "Handler completed IRQ 0".into()))
                    }
                    0xe0330006 => Some(("enable", "Scheduler enabled timer source 0".into())),
                    _ if operand? == u64::MAX => {
                        Some(("timer", format!("{} disarmed the timer", task.label)))
                    }
                    _ => Some(("timer", format!("Timer set for tick {}", operand?))),
                }
            }
            Step::Wait { ready: false, .. } => Some(("idle", "idle: WAIT".into())),
            _ => None,
        }
    }

    /// The same boundary driver serves the CLI, tests and interactive stepping.
    fn next(&mut self, observe: impl FnOnce(&Board<'a>, u64, &Step)) -> Result<bool> {
        ensure!(
            self.boundary < 100_000,
            "First Boot exceeded 100000 boundaries"
        );
        let (task, pc) = self.current();
        let operand = self
            .board
            .machine
            .cpu(task.id)
            .unwrap()
            .stack
            .last()
            .copied();
        let step = self.board.advance()?;
        self.boundary += 1;
        let issued = !matches!(step, Step::Interrupt { .. });
        self.tick += u64::from(issued);
        observe(&self.board, self.tick, &step);
        self.done = self.board.halted(&step)?;
        // A fault can dispatch another context without executing the faulting word.
        self.last = Some((task, issued.then_some(pc)));
        if let Some((kind, text)) = self.describe(task, pc, &step, operand) {
            if self.events.len() == 256 {
                self.events.pop_front();
            }
            self.events.push_back(Event {
                boundary: self.boundary,
                tick: self.tick,
                kind,
                text,
                context: task.key,
                pc: Some(pc),
            });
            return Ok(true);
        }
        Ok(false)
    }

    /// Stream events without retaining a transcript of every instruction.
    pub(super) fn execute(
        &mut self,
        mut observe: impl FnMut(&Board<'a>, u64, &Step),
        mut emit: impl FnMut(&Event),
    ) -> Result<()> {
        while !self.done {
            if self.next(&mut observe)? {
                emit(self.events.back().unwrap());
            }
        }
        Ok(())
    }

    /// Restore a pause by executing the immutable boot plan, never by writing saved PCs.
    fn rewind(&mut self, target: u64) -> Result<Value> {
        ensure!(target <= self.boundary, "Choose a boundary already reached");
        let mut replay = Self::new(self.board.images)?;
        for _ in 0..target {
            replay.next(|_, _, _| {})?;
        }
        replay.stop = if replay.done {
            "idle"
        } else if target == 0 {
            "ready"
        } else {
            "rewound"
        };
        *self = replay;
        Ok(self.state())
    }

    /// Skip unmapped prologues; a context change always stops a source or Wasm step.
    fn location(task: Task<'_>, pc: u64, mode: &Mode) -> Option<(usize, usize)> {
        let code = task.code;
        let op = code.image.origins.get(pc as usize / 4).copied().flatten()?;
        let function = code.image.wasm[op].function;
        if *mode == Mode::Source && code.lines.iter().any(|&l| l > 0) {
            let line = code.lines[op];
            (line > 0).then_some((function, line as usize))
        } else {
            Some((function, op))
        }
    }

    /// Validate every requested stop before changing the machine or its revision.
    pub(crate) fn advance(&mut self, cmd: Command) -> Result<Value> {
        let tasks = self.board.tasks();
        ensure!(cmd.breakpoints.len() <= 256, "Too many breakpoints");
        for bp in &cmd.breakpoints {
            let valid = tasks
                .iter()
                .any(|t| t.key == bp.context && bp.pc / 4 < t.code.image.words.len() as u64);
            ensure!(bp.pc.is_multiple_of(4) && valid, "Invalid context or PC");
        }
        match cmd.mode {
            Mode::Back => return self.rewind(self.boundary.saturating_sub(1)),
            Mode::Reset => return self.rewind(0),
            Mode::Seek => return self.rewind(cmd.target.context("Missing boundary")?),
            _ => {}
        }
        ensure!(!self.done, "Already stopped; rewind or reset");
        let (start, pc) = self.current();
        let origin = Self::location(start, pc, &cmd.mode);
        let hit = |task: Task<'_>, pc| {
            cmd.breakpoints
                .iter()
                .any(|bp| bp.context == task.key && bp.pc == pc)
        };
        let running = matches!(cmd.mode, Mode::Event | Mode::Irq | Mode::Run);
        if running && self.stop != "breakpoint" && hit(start, pc) {
            self.stop = "breakpoint";
            return Ok(self.state());
        }
        let mut previous = (start, pc);
        self.stop = loop {
            let event = match self.next(|_, _, _| {}) {
                Ok(event) => event,
                Err(error) => {
                    // An unexpected machine failure may already have moved the CPU. Publish
                    // a terminal pause, never leave a live board under its old revision.
                    self.done = true;
                    self.events.push_back(Event {
                        boundary: self.boundary,
                        tick: self.tick,
                        kind: "fault",
                        text: error.to_string(),
                        context: previous.0.key,
                        pc: Some(previous.1),
                    });
                    break "fault";
                }
            };
            if self.done {
                break "idle";
            }
            let (task, pc) = self.current();
            if hit(task, pc) {
                break "breakpoint";
            }
            if matches!(self.last, Some((_, None))) && cmd.mode != Mode::Run {
                break "irq";
            }
            if event && cmd.mode == Mode::Event {
                break "event";
            }
            if !running {
                if cmd.mode == Mode::Isa || task.id != start.id {
                    break "step";
                }
                let next = Self::location(task, pc, &cmd.mode);
                if next.is_some() && (next != origin || pc <= previous.1) {
                    break "step";
                }
            }
            previous = (task, pc);
        };
        Ok(self.state())
    }

    /// Send immutable code only once per session, separately from the pause token.
    pub(crate) fn listing(&self, id: &str, state: Value) -> Value {
        let images = self.board.images;
        json!({"id": id, "state":state,"images":{
            "scheduler":images.scheduler.listing(),"application":images.application.listing(),
            "handler":images.handler.listing(),"idle":images.idle.listing()}})
    }

    /// Expose private data to the development client only, never to a guest.
    fn snapshot(&self, task: Task<'_>) -> Value {
        let machine = &self.board.machine;
        let status = match machine.contexts.state(task.id) {
            Some(State::Running) => "running",
            Some(State::Suspended) => "suspended",
            Some(State::Terminated) => "terminated",
            None => "released",
        };
        let mut row = json!({"key":task.key,"label":task.label,"image":task.image,
            "id":task.id.raw().to_string(),"domain":task.domain.to_string(),"status":status,
            "pc":null,"fp":null,"stack":[],"frames":[],"globals":[],"memory":"","result":self.results.get(&task.id).map(u64::to_string)});
        if let Some(cpu) = machine.cpu(task.id) {
            let slots = |s: &[u64]| s.iter().map(u64::to_string).collect::<Vec<_>>();
            if status != "terminated" {
                row["pc"] = json!(cpu.pc);
            }
            row["fp"] = json!(cpu.fp * 8);
            row["stack"] = json!(slots(&cpu.stack));
            row["globals"] = json!(slots(&cpu.globals));
            row["frames"] = Value::Array(
                cpu.debug_frames()
                    .map(|(pc, fp, function)| json!({"pc":pc,"fp":fp,"function":function}))
                    .collect(),
            );
            if let Some(bytes) = cpu.memories.first() {
                row["memory"] = json!(
                    bytes
                        .iter()
                        .take(64)
                        .map(|x| format!("{x:02X}"))
                        .collect::<String>()
                );
            }
        }
        row
    }

    /// Keep task identity alongside every PC, including when two images have the same address.
    pub(crate) fn state(&self) -> Value {
        let m = &self.board.machine;
        let tasks = self.board.tasks();
        let active = tasks
            .iter()
            .find(|task| Some(task.id) == m.contexts.current(0))
            .map(|t| t.key);
        json!({"active":active,"stop":self.stop,"done":self.done,"tick":self.tick,"boundary":self.boundary,
            "ie":m.devices.ie(),"ia":m.devices.ia(),"interrupts":self.interrupts,"last":self.last(),"events":self.events,
            "contexts":tasks.map(|task|self.snapshot(task))})
    }
}
