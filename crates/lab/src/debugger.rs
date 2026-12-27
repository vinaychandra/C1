//! Step one machine by C1 instruction, Wasm operation or source line.
//!
//! Start with [`Debugger::configured`]. [`Debugger::advance`] uses the source map
//! and call depth to decide when to pause. [`Debugger::state`] reports the worker's
//! position even while the interrupt handler owns the core.
//!
//! Follow [`rig`] to see an interrupt enter and return, [`data`] to inspect or
//! change a value, and [`controls`] to see how stepping back rebuilds the machine.

use crate::{Program, program::display};
use anyhow::{Result, ensure};
use c1_cpu::Cpu;
use c1_isa::Fault;
use c1_platform::machine::Step;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt::Write;

mod controls;
pub use controls::{Control, Settings};
mod data;
mod rig;
use data::{PAGE_SIZE, format_slot};

/// Plain `isa`, `wasm`, and `source` step into calls. The suffixed modes
/// select the same granularity for Over and Out; `over` and `out` are legacy.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Stop after one machine boundary, including interrupt entry or handler work.
    Isa,
    /// Enter calls and stop at the next mapped Wasm operation or back edge.
    Wasm,
    /// Stop on a line or function change or a back edge. Without line data, use Wasm steps.
    Source,
    /// Cross calls before stopping at a native boundary in the original frame or caller.
    IsaOver,
    /// Cross calls before stopping at a mapped Wasm boundary in the original frame or caller.
    WasmOver,
    /// Cross calls before stopping at a source boundary in the original frame or caller.
    SourceOver,
    /// Run until an ordinary caller is reached, or return from an active IRQ handler.
    IsaOut,
    /// Run until a mapped Wasm operation in an ordinary caller is reached.
    WasmOut,
    /// Run until a mapped source position in an ordinary caller is reached.
    SourceOut,
    /// Legacy source-level over mode, retaining its depth-based stopping behavior.
    Over,
    /// Legacy ordinary-frame exit mode, without source-map filtering.
    Out,
    /// Continue until a breakpoint, terminal state, or boundary budget is reached.
    Run,
    /// Like Run, but pause on the next accepted IRQ before the handler executes.
    RunToIrq,
    /// Restore the original settings, including the compile-time timer. Discard edits and history.
    Reset,
}

/// Read-only view of the selected parent or child, retained across interrupts.
pub struct Worker<'p>(/** Machine retaining the worker during IRQ execution. */ rig::Rig<'p>);

impl<'p> std::ops::Deref for Worker<'p> {
    /// Inspect the worker, not the IRQ handler that may have interrupted it.
    type Target = Cpu<'p>;
    /// Borrow the original worker without granting mutable machine access.
    fn deref(&self) -> &Self::Target {
        self.0
            .machine
            .cpu(self.0.worker)
            .expect("retained lab worker")
    }
}

/// Interactive execution state and deterministic input history for one program.
pub struct Debugger<'p> {
    /// Read-only worker view, including when an IRQ handler owns the core.
    pub cpu: Worker<'p>,
    /// Immutable translation, source map, entry point, and original arguments.
    pub program: &'p Program,
    /// Completed worker instructions and transitions; excludes handler work and IRQ entry.
    pub steps: u64,
    /// Last synchronous machine fault, which stops further forward execution.
    pub fault: Option<Fault>,
    /// UI stop reason, such as a breakpoint, exhausted budget, or completed result.
    stop: &'static str,
    /// Whether data or fault controls have diverged from the original program instance.
    edited: bool,
    /// Validated construction settings retained across resets and replay.
    settings: Settings,
    /// Boundary count, heat map, and user inputs needed for deterministic step-back.
    trace: controls::Trace,
    /// Machine failure or unexpected scheduling outcome not represented by a CPU fault.
    pub error: Option<String>,
}

impl<'p> Debugger<'p> {
    /// Instantiate a worker with the default CPU limits and no periodic timer.
    pub fn new(program: &'p Program) -> Result<Self> {
        Self::configured(program, Settings::default())
    }

    /// Validate resource limits and provision a fresh worker, IRQ handler, and idle context.
    pub fn configured(program: &'p Program, settings: Settings) -> Result<Self> {
        settings.validate()?;
        let pages = program
            .image
            .memories
            .iter()
            .try_fold(0u64, |total, m| total.checked_add(m.min));
        let instances = if program.system == Some(crate::SystemProfile::Dispatch) {
            2
        } else {
            1
        };
        ensure!(
            pages
                .and_then(|n| n.checked_mul(instances))
                .is_some_and(|n| n <= settings.memory_pages),
            "Module exceeds the configured memory budget"
        );
        let cpu = Worker(rig::Rig::new(program, settings.cpu(), settings.timer)?);
        Ok(Self {
            cpu,
            settings,
            trace: controls::Trace::default(),
            error: None,
            program,
            steps: 0,
            fault: None,
            stop: "ready",
            edited: false,
        })
    }

    /// Resolve the worker's byte PC to a Wasm operation and source line; zero means no line.
    fn position(&self) -> (Option<usize>, u32) {
        let op = self
            .program
            .image
            .origins
            .get((self.cpu.pc / 4) as usize)
            .copied()
            .flatten();
        (op, op.map_or(0, |i| self.program.lines[i]))
    }

    /// Report a result, CPU fault, or machine error that prevents forward execution.
    pub fn finished(&self) -> bool {
        self.error.is_some() || self.fault.is_some() || self.cpu.result.is_some()
    }

    /// Copy the settings used to construct this session and its replay instances.
    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// Run to the selected stop or reset the session, then return the worker and handler state.
    /// A `budget` stop means the step used all 25,000 machine boundaries.
    pub fn advance(&mut self, mode: Mode, breakpoints: &[u64]) -> Result<Value> {
        if mode == Mode::Reset {
            *self = Self::configured(self.program, self.settings)?;
        } else if !self.finished() {
            self.execute(mode, breakpoints, 25_000);
        }
        Ok(self.state())
    }

    /// Advance at most `budget` machine boundaries, using mappings and call depth only to stop.
    /// Breakpoints are worker byte PCs; use [`Self::advance`] rather than passing [`Mode::Reset`].
    pub fn execute(&mut self, mode: Mode, breakpoints: &[u64], budget: usize) {
        if self.finished() {
            return;
        }
        // Both run modes honor a fresh stop here. Resume must execute the stopped word
        // once; the post-step check below still catches a branch back to itself.
        let started_in_irq = self.cpu.0.active_irq();
        let running = matches!(mode, Mode::Run | Mode::RunToIrq);
        if running
            && !started_in_irq
            && self.cpu.0.pending_child().is_none()
            && self.stop != "breakpoint"
            && breakpoints.contains(&self.cpu.pc)
        {
            self.stop = "breakpoint";
            return;
        }
        let (op, line) = self.position();
        let depth = self.cpu.depth;
        let function = self.cpu.function;
        let use_lines = self.program.lines.iter().any(|&l| l != 0);
        let mut frame_exited = false;
        self.stop = "budget";
        for _ in 0..budget {
            let prev_pc = self.cpu.pc;
            let in_irq = self.cpu.0.active_irq();
            self.trace.boundaries += 1;
            let worker = self.cpu.0.worker;
            match self.cpu.0.dispatch_child() {
                Ok(true) => {
                    if breakpoints.contains(&self.cpu.pc) {
                        self.stop = "breakpoint";
                        return;
                    }
                    if !running {
                        self.stop = "step";
                        return;
                    }
                    continue;
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    self.stop = "fault";
                    return;
                }
                Ok(false) => {}
            }
            let event = self.cpu.0.tick();
            match event {
                Ok(Step::Fault { fault, .. }) => {
                    self.fault = Some(fault);
                    self.stop = "fault";
                    return;
                }
                Ok(Step::Interrupt { .. }) => {
                    if matches!(mode, Mode::Isa | Mode::RunToIrq) {
                        self.stop = "interrupt";
                        return;
                    }
                    continue;
                }
                Ok(Step::Instruction { .. } | Step::Transition(_)) if in_irq => {
                    let returned = !self.cpu.0.active_irq();
                    // A Run started in the handler has not tested the worker PC yet.
                    if returned
                        && started_in_irq
                        && running
                        && self.cpu.0.pending_child().is_none()
                        && breakpoints.contains(&self.cpu.pc)
                    {
                        self.stop = "breakpoint";
                        return;
                    }
                    if mode == Mode::Isa
                        || (returned && matches!(mode, Mode::IsaOver | Mode::IsaOut))
                    {
                        self.stop = if returned { "return" } else { "step" };
                        return;
                    }
                    continue;
                }
                Ok(Step::Instruction { pc, .. }) if self.program.system.is_some() => {
                    if let Some(&word) = self.program.image.words.get((pc / 4) as usize) {
                        self.cpu.0.observe_request(word);
                    }
                }
                Ok(Step::Instruction { .. } | Step::Transition(_)) => {}
                other => {
                    self.error = Some(format!("Lab machine stopped: {other:?}"));
                    self.stop = "fault";
                    return;
                }
            }
            self.steps += 1;
            *self.trace.counts.entry(prev_pc).or_default() += 1;
            if self.cpu.result.is_some() {
                self.stop = "done";
                return;
            }
            if self.cpu.0.pending_child().is_none() && breakpoints.contains(&self.cpu.pc) {
                self.stop = "breakpoint";
                return;
            }
            // Frame depths and source positions belong to one worker only.
            if !running && (self.cpu.0.worker != worker || self.cpu.0.pending_child().is_some()) {
                self.stop = "step";
                return;
            }
            let (next_op, next_line) = self.position();
            let opcode = self.program.image.words[(prev_pc / 4) as usize] >> 24;
            // An indirect call returns to a native jump inside its own lowering.
            // Only native steps or an explicit breakpoint should stop there.
            if matches!(opcode, 0x16 | 0x17 | 0x2f)
                && matches!(
                    mode,
                    Mode::Wasm
                        | Mode::WasmOut
                        | Mode::WasmOver
                        | Mode::Source
                        | Mode::SourceOver
                        | Mode::SourceOut
                )
                && next_op.is_some()
                && let Some(call) = (self.cpu.pc / 4).checked_sub(1)
                && self.program.image.origins[call as usize] == next_op
            {
                frame_exited |= self.cpu.depth < depth;
                continue;
            }
            // Preserve old Into/Over stops. Explicit Over treats only branches
            // as back edges: a backward return can land on the current line.
            let back_edge = self.cpu.pc <= prev_pc
                && match mode {
                    Mode::Wasm | Mode::Source | Mode::Over => !matches!(opcode, 0xc1..=0xc6),
                    _ => matches!(opcode, 0x10..=0x13),
                };
            let in_caller = self.cpu.depth < depth;
            // Depth alone cannot identify the original frame after it returns
            // or is replaced by TAIL (which can target the same function).
            frame_exited |= in_caller || (self.cpu.depth == depth && matches!(opcode, 0x5a..=0x5c));
            let in_same_frame = self.cpu.depth == depth && !frame_exited;
            let mapped_op = next_op.is_some();
            // As with Source Into, use Wasm granularity if there is no line map.
            let mapped_source = if use_lines { next_line != 0 } else { mapped_op };
            let wasm_boundary = mapped_op && (next_op != op || back_edge);
            let source_boundary = if use_lines {
                mapped_source && (next_line != line || self.cpu.function != function || back_edge)
            } else {
                wasm_boundary
            };
            let stop = match mode {
                Mode::Isa => true,
                Mode::Wasm => wasm_boundary,
                Mode::Source => source_boundary,
                Mode::IsaOver => in_caller || in_same_frame,
                Mode::WasmOver => (in_caller && mapped_op) || (in_same_frame && wasm_boundary),
                Mode::SourceOver => {
                    (in_caller && mapped_source) || (in_same_frame && source_boundary)
                }
                Mode::IsaOut | Mode::Out => in_caller,
                Mode::WasmOut => in_caller && mapped_op,
                Mode::SourceOut => in_caller && mapped_source,
                Mode::Over => in_caller || (self.cpu.depth == depth && source_boundary),
                Mode::Run | Mode::RunToIrq => false,
                Mode::Reset => unreachable!("reset is handled before execution"),
            };
            if stop {
                self.stop = "step";
                return;
            }
        }
    }

    /// Serialize a bounded worker snapshot plus machine, interrupt, and replay diagnostics.
    /// Stack pointers are bytes; stack values preserve all bits as hexadecimal strings.
    pub fn state(&self) -> Value {
        let c = &self.cpu;
        let (op, line) = self.position();
        let slots = |values: &[u64]| values.iter().map(format_slot).collect::<Vec<_>>();
        let mut memory = String::new();
        for (i, bytes) in c.memories.iter().take(4).enumerate() {
            writeln!(memory, "Memory {i} · {} bytes", bytes.len()).unwrap();
            for (row, data) in bytes.chunks(16).take(16).enumerate() {
                write!(memory, "{:08X}  ", row * 16).unwrap();
                for byte in data {
                    write!(memory, "{byte:02X} ").unwrap();
                }
                memory.push('\n');
            }
        }
        let results = c.result.as_ref().map(|v| {
            self.program
                .signature()
                .results
                .iter()
                .zip(v)
                .map(|(&ty, &bits)| display(ty, bits))
                .collect::<Vec<_>>()
        });
        let base = c.stack.len().saturating_sub(PAGE_SIZE);
        let mut state = json!({"pc":c.pc,"sp":8*c.stack.len(),"fp":8*c.fp,"csp":24*c.depth,"depth":c.depth,"function":c.function,"steps":self.steps,"op":op,"line":line,
        "stack":slots(&c.stack[base..]),"stackBase":base,"globals":slots(&c.globals[..c.globals.len().min(PAGE_SIZE)]),"memory":memory,
        "edited":self.edited,"globalCount":c.globals.len(),"memorySizes":c.memories.iter().map(Vec::len).collect::<Vec<_>>(),
        "machine":self.machine_state(),"results":results,
        "fault":self.fault.as_ref().map(ToString::to_string).or_else(||self.error.clone()),"stop":self.stop});
        if let Some(system) = c.0.system_state() {
            state["system"] = system;
        }
        state
    }
}
