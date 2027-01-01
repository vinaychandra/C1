//! A paused system debugger. Inspecting a context never dispatches it.
use super::*;
use c1_platform::contexts::State;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

/// Show a short debugger sample in increasing byte-address order.
fn preview(bytes: &[u8]) -> String {
    bytes.iter().take(64).map(|x| format!("{x:02X}")).collect()
}

/// Compare against initialized memory, including active data segments. Keep only a
/// short sample at the first difference; a restored byte does not count as changed.
fn memory_delta(code: &Code, bytes: &[u8]) -> Option<Value> {
    let memory = code.image.memories.first()?;
    let mut initial = vec![0; bytes.len()];
    for (offset, data) in &memory.data {
        let start = usize::try_from(*offset).ok()?;
        initial
            .get_mut(start..start.checked_add(data.len())?)?
            .copy_from_slice(data);
    }
    let mut changes = bytes
        .iter()
        .zip(&initial)
        .enumerate()
        .filter(|(_, (a, b))| a != b);
    let Some((offset, _)) = changes.next() else {
        return Some(json!({"count":0}));
    };
    let sample = &bytes[offset..bytes.len().min(offset + 16)];
    Some(json!({"count":1 + changes.count(), "offset":offset, "bytes":preview(sample)}))
}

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
    /// Stable debugger names identify lifetimes, even after a context slot is reused.
    fn tasks(&self) -> impl Iterator<Item = Task<'a>> + use<'a> {
        let [a, b, os] = self.domains;
        let images = self.images;
        let third = self
            .third
            .zip(images.workspace.as_ref().and_then(|w| w.third.as_ref()))
            .map(|((domain, id), code)| Task {
                key: "c",
                label: "App C",
                image: "third",
                code,
                id,
                domain: domain.raw(),
            });
        let replacement = self
            .successor
            .zip(images.replacement.get())
            .map(|(slot, code)| Task {
                key: "c",
                label: "App C",
                image: "replacement",
                code,
                id: slot.root,
                domain: slot.domain.raw(),
            });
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
                image: if images.workspace.is_some() {
                    "second"
                } else if images.service.is_some() {
                    "service"
                } else if images.faulting.is_some() {
                    "faulting"
                } else {
                    "application"
                },
                code: images
                    .service
                    .as_ref()
                    .map(|(_, code)| code)
                    .or_else(|| images.workspace.as_ref().map(|w| &w.second))
                    .or(images.faulting.as_ref())
                    .unwrap_or(&images.application),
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
        .into_iter()
        .chain(replacement)
        .chain(third)
    }
}

/// An interrupt can have the same tick as the preceding instruction. Seek by boundary.
#[derive(Serialize)]
pub(crate) struct Event {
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
    Message,
    Irq,
    Run,
    Reset,
    Back,
    Seek,
}

/// Host-only evidence of the handoff. Never serialize a host address or pass it to the OS.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reuse {
    #[serde(skip)]
    address: usize,
    offset: usize,
    before: String,
    after: Option<String>,
    same_page: Option<bool>,
}

impl Reuse {
    /// Locate the demonstration marker dynamically; compiler versions may lay it out differently.
    fn capture(page: &[u8]) -> Option<Self> {
        let offset = page.windows(4).position(|word| word == [0xa5; 4])?;
        Some(Self {
            address: page.as_ptr().addr(),
            offset,
            before: Self::word(page, offset),
            after: None,
            same_page: None,
        })
    }

    /// Render bytes in memory order rather than assuming a numeric type.
    fn word(page: &[u8], offset: usize) -> String {
        page[offset..offset + 4]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect()
    }

    /// Sample C at publication, before scheduling it. Active initializers are already visible.
    fn observe(&mut self, page: &[u8]) {
        self.after = Some(Self::word(page, self.offset));
        self.same_page = Some(self.address == page.as_ptr().addr());
    }
}

/// One live board per server, independent of the single-program editor.
pub(crate) struct Monitor<'a> {
    pub(super) board: Board<'a>,
    tick: u64,
    boundary: u64,
    interrupts: u64,
    /// Protected lifecycle effects observed by the host, never fed back to the scheduler.
    retired: HashSet<u64>,
    pending_input: bool,
    created: bool,
    reuse: Option<Reuse>,
    faulted: HashMap<ContextId, u16>,
    started: HashSet<ContextId>,
    results: HashMap<ContextId, u64>,
    deltas: HashMap<ContextId, Value>,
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
            retired: HashSet::new(),
            pending_input: false,
            created: false,
            reuse: None,
            faulted: HashMap::new(),
            started: HashSet::new(),
            results: HashMap::new(),
            deltas: HashMap::new(),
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
        if board.images.workspace.is_some()
            && board.mailbox.is_none()
            && matches!(task.key, "a" | "b" | "c")
            && matches!(
                step,
                Step::Fault { .. } | Step::Transition(Transition::Transferred { .. })
            )
            && let Some(cpu) = m.cpu(task.id)
            && (cpu.result.is_some() || matches!(step, Step::Fault { .. }))
            && let Some(bytes) = cpu.memories.first()
            && let Some(delta) = memory_delta(task.code, bytes)
        {
            self.deltas.insert(task.id, delta);
        }
        match *step {
            Step::Fault { ref fault, .. } => {
                self.faulted.insert(task.id, fault.cause);
                if task.id == board.apps[1] && board.successor.is_some() {
                    self.reuse = Reuse::capture(&m.cpu(task.id)?.memories[0]);
                }
                Some((
                    "fault",
                    format!(
                        "{} fault {:#x} at {pc:#x} · worker terminated; scheduler resumed",
                        task.label.trim_start_matches("App "),
                        fault.cause
                    ),
                ))
            }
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
                    let name = board
                        .tasks()
                        .find(|t| t.id == to)?
                        .label
                        .trim_start_matches("App ");
                    return Some((
                        action,
                        format!("scheduler -> {name} ({action})  pc={:#x}", m.cpu(to)?.pc),
                    ));
                }
                if (board.ipc.is_some() || board.images.workspace.is_some())
                    && m.cpu(from)?.result.is_none()
                {
                    return Some(("yield", format!("{} yielded to the scheduler", task.label)));
                }
                let result = *m.cpu(from)?.result.as_ref()?.first()?;
                self.results.insert(from, result);
                if board.ipc.is_some()
                    && from == board.apps[0]
                    && let Some(outcome) = ipc::Trace::outcome(result)
                {
                    return Some(("exit", format!("A finished: {outcome} · no second product")));
                }
                Some((
                    "exit",
                    format!(
                        "{} finished: {result} (debugger observation)",
                        task.label.trim_start_matches("App ")
                    ),
                ))
            }
            Step::Transition(Transition::Stayed(Status::Unavailable))
                if self.created && operand == Some(board.apps[1].raw()) =>
            {
                Some((
                    "stale",
                    "Rejected stale B handle · C remains suspended".into(),
                ))
            }
            Step::Transition(Transition::Stayed(status)) => {
                Some(("status", format!("switch returned {status:?}")))
            }
            Step::Instruction { context, .. } => {
                let word = task.code.image.words[pc as usize / 4];
                if !matches!(
                    word,
                    0xe0330006 | 0xe0330007 | 0xe0300021 | 0xe0300001 | 0xe0300004
                ) {
                    return None;
                }
                let status = *m.cpu(context)?.stack.last()?;
                if status != 0 {
                    return Some(("status", format!("request refused: status {status}")));
                }
                match word {
                    0xe0300001 => {
                        let slot = board.successor?;
                        self.created = true;
                        if let Some(reuse) = &mut self.reuse {
                            reuse.observe(&m.cpu(slot.root)?.memories[0]);
                        }
                        Some((
                            "create",
                            format!(
                                "scheduler created C · domain {}, context {} · B’s slot, fresh generation",
                                slot.domain.raw(),
                                slot.root.raw()
                            ),
                        ))
                    }
                    0xe0300004 => {
                        let domain = operand?;
                        self.retired.insert(domain);
                        let task = board.tasks().find(|t| t.domain == domain)?;
                        let name = task.label.trim_start_matches("App ");
                        let expiry = if (board.images.workspace.is_some() || task.key == "c")
                            && !self.results.contains_key(&task.id)
                            && !self.faulted.contains_key(&task.id)
                        {
                            " · turn lease expired"
                        } else {
                            ""
                        };
                        Some((
                            "retire",
                            format!("scheduler retired {name} · domain {domain}{expiry}"),
                        ))
                    }
                    0xe0300021 => {
                        let raw = operand?;
                        let worker = board.tasks().find(|t| t.id.raw() == raw)?;
                        let name = worker.label.trim_start_matches("App ");
                        if worker.id == board.apps[1] && board.successor.is_some() {
                            self.pending_input = true;
                        }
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

    /// A release opens the input port once. Replay supplies the already accepted module.
    fn awaiting_program(&self) -> bool {
        self.pending_input && self.board.images.replacement.get().is_none()
    }

    /// Compile untrusted input only at the loader pause, without transferring control.
    pub(crate) fn load(&mut self, source: &str) -> Result<&Event> {
        ensure!(
            self.awaiting_program() && !self.done,
            "Not at the replacement prompt"
        );
        let code = Code::replacement(source)?;
        self.board
            .images
            .replacement
            .set(code)
            .map_err(|_| anyhow!("Program already loaded"))?;
        self.admit()?;
        self.stop = "admitted";
        Ok(self.events.back().unwrap())
    }

    /// Admission is an external input boundary, not a guest instruction or a dispatch.
    fn admit(&mut self) -> Result<()> {
        let board = &mut self.board;
        let slot = board.successor.context("Missing launch slot")?;
        let code = board
            .images
            .replacement
            .get()
            .context("Missing replacement")?;
        board
            .machine
            .approve_successor(slot.launch, board.scheduler, &code.image, board_config())
            .map_err(anyhow::Error::msg)?;
        self.pending_input = false;
        self.boundary += 1;
        self.last = None;
        self.events.push_back(Event {
            boundary: self.boundary,
            tick: self.tick,
            kind: "admit",
            text: "Loader admitted C · cleared B’s page; awaiting DOMAIN.CREATE".into(),
            context: "scheduler",
            pc: None,
        });
        Ok(())
    }

    /// The same boundary driver serves the CLI, tests and interactive stepping.
    fn next(&mut self, observe: impl FnOnce(&Board<'a>, u64, &Step)) -> Result<bool> {
        ensure!(
            self.boundary < 100_000,
            "First Boot exceeded 100000 boundaries"
        );
        if self.pending_input {
            self.admit()?;
            return Ok(true);
        }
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
        if self.done && self.board.successor.is_some() {
            ensure!(
                self.created && self.retired.len() == 3,
                "idle before all three domains retired"
            );
        }
        // A fault can dispatch another context without executing the faulting word.
        self.last = Some((task, issued.then_some(pc)));
        let note = if let Some(view) = &mut self.board.mailbox
            && let Some(slot) = self.board.apps.iter().position(|id| *id == task.id)
            && matches!(step, Step::Instruction { .. })
            && task.code.image.words[pc as usize / 4] >> 24 >= 0x40
        {
            view.observe(&mut self.board.machine, slot)?
                .map(|text| ("mail", text))
        } else if let Some(trace) = &mut self.board.ipc {
            trace.observe(
                &mut self.board.machine,
                task.id,
                task.code.image.words[pc as usize / 4],
                operand,
                &step,
            )
        } else {
            None
        };
        if let Some((kind, text)) = note.or_else(|| self.describe(task, pc, &step, operand)) {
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
        while !self.done && !self.awaiting_program() {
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
        replay.stop = if replay.awaiting_program() {
            "loader"
        } else if replay.done {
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
        ensure!(cmd.breakpoints.len() <= 256, "Too many breakpoints");
        for bp in &cmd.breakpoints {
            let valid = self
                .board
                .tasks()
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
        ensure!(!self.awaiting_program(), "Admit a Rust program to continue");
        let (start, pc) = self.current();
        let origin = Self::location(start, pc, &cmd.mode);
        let hit = |task: Task<'_>, pc| {
            cmd.breakpoints
                .iter()
                .any(|bp| bp.context == task.key && bp.pc == pc)
        };
        ensure!(
            cmd.mode != Mode::Message || self.board.ipc.is_some(),
            "Next message requires an IPC board"
        );
        let running = matches!(
            cmd.mode,
            Mode::Event | Mode::Message | Mode::Irq | Mode::Run
        );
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
            if self.awaiting_program() {
                break "loader";
            }
            if self.done {
                break "idle";
            }
            let (task, pc) = self.current();
            if hit(task, pc) {
                break "breakpoint";
            }
            if cmd.mode == Mode::Message {
                // Show the first premature wake, not every retry of the same wait.
                if event
                    && self.events.back().is_some_and(|e| match e.kind {
                        "request" | "reply" | "accept" | "stale" | "cancel" | "fault"
                        | "refused" => true,
                        "early" => self.events.iter().filter(|e| e.kind == "early").count() == 1,
                        _ => false,
                    })
                {
                    break "message";
                }
            } else if matches!(self.last, Some((_, None))) && cmd.mode != Mode::Run {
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

    /// Send the listings at boot and when admission adds a new image, not on each step.
    pub(crate) fn listing(&self, id: &str, state: Value) -> Value {
        let images = self.board.images;
        let mut listing = json!({"id": id, "state":state,"images":{
            "scheduler":images.scheduler.listing(),"application":images.application.listing(),
            "handler":images.handler.listing(),"idle":images.idle.listing()}});
        if let Some(w) = &images.workspace {
            listing["images"]["second"] = w.second.listing();
            if let Some(code) = &w.third {
                listing["images"]["third"] = code.listing();
            }
        }
        if let Some((_, service)) = &images.service {
            listing["images"]["service"] = service.listing();
        }
        if let Some(worker) = &images.faulting {
            listing["sample"] = json!(SAMPLE);
            listing["images"]["faulting"] = worker.listing();
        }
        if let Some(worker) = images.replacement.get() {
            listing["images"]["replacement"] = worker.listing();
        }
        listing
    }

    /// Expose private data to the development client only, never to a guest.
    fn snapshot(&self, task: Task<'_>) -> Value {
        let machine = &self.board.machine;
        let status = match machine.contexts.state(task.id) {
            Some(State::Running) => "running",
            Some(State::Suspended) => "suspended",
            Some(State::Terminated) => "terminated",
            None if task.key == "c" && self.board.successor.is_some() && !self.created => {
                "reserved"
            }
            None => "released",
        };
        let mut row = json!({"key":task.key,"label":task.label,"image":task.image,
            "id":task.id.raw().to_string(),"domain":task.domain.to_string(),"status":status,"retired":self.retired.contains(&task.domain),"faulted":self.faulted.contains_key(&task.id),"trap":self.faulted.get(&task.id),
            "pc":null,"fp":null,"stack":[],"frames":[],"globals":[],"memory":"","result":self.results.get(&task.id).map(u64::to_string)});
        if let Some(delta) = self.deltas.get(&task.id) {
            row["delta"] = delta.clone();
        }
        if self.board.ipc.is_some()
            && task.key == "a"
            && let Some(result) = self.results.get(&task.id)
        {
            row["outcome"] = json!(ipc::Trace::outcome(*result));
        }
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
            if let Some(view) = &self.board.mailbox
                && let Some(slot) = self.board.apps.iter().position(|id| *id == task.id)
            {
                row["memory"] = json!(preview(&view.private[slot]));
            } else if let Some(bytes) = cpu.memories.first() {
                row["memory"] = json!(preview(bytes));
            }
        }
        row
    }

    /// Compare the compiled inputs, not an editor draft or an interrupted CPU.
    pub(crate) fn compare_apps(&self) -> Result<Value> {
        self.board
            .images
            .workspace
            .as_ref()
            .context("Not an apps board")?
            .compare()
    }

    /// Keep task identity alongside every PC, including when two images have the same address.
    pub(crate) fn state(&self) -> Value {
        let m = &self.board.machine;
        let active = self
            .board
            .tasks()
            .find(|task| Some(task.id) == m.contexts.current(0))
            .map(|t| t.key);
        json!({"active":active,"stop":self.stop,"done":self.done,"tick":self.tick,"boundary":self.boundary,
            "apps": self.board.images.workspace.as_ref().map(|w| json!({"profile":w.profile,"shared":w.shared,"count":if w.third.is_some(){3}else{2},"mailbox":self.board.mailbox.as_ref().map(|v| preview(&v.shared))})),
            "ie":m.devices.ie(),"ia":m.devices.ia(),"interrupts":self.interrupts,"last":self.last(),"events":self.events,
            "ipc":self.board.ipc.as_ref().map(ipc::Trace::state),"reuse":self.reuse,"awaitingProgram":self.awaiting_program(),"contexts":self.board.tasks().map(|task|self.snapshot(task)).collect::<Vec<_>>()})
    }
}
