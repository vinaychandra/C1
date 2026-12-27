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
    Isa,
    Wasm,
    Source,
    IsaOver,
    WasmOver,
    SourceOver,
    IsaOut,
    WasmOut,
    SourceOut,
    Over,
    Out,
    Run,
    Reset,
}

/// Read-only view of the original worker, even while the handler owns the core.
pub struct Worker<'p>(rig::Rig<'p>);

impl<'p> std::ops::Deref for Worker<'p> {
    type Target = Cpu<'p>;
    fn deref(&self) -> &Self::Target {
        self.0
            .machine
            .cpu(self.0.worker)
            .expect("retained lab worker")
    }
}

pub struct Debugger<'p> {
    pub cpu: Worker<'p>,
    pub program: &'p Program,
    pub steps: u64,
    pub fault: Option<Fault>,
    stop: &'static str,
    edited: bool,
    settings: Settings,
    trace: controls::Trace,
    pub error: Option<String>,
}

impl<'p> Debugger<'p> {
    pub fn new(program: &'p Program) -> Result<Self> {
        Self::configured(program, Settings::default())
    }

    pub fn configured(program: &'p Program, settings: Settings) -> Result<Self> {
        settings.validate()?;
        let pages = program
            .image
            .memories
            .iter()
            .try_fold(0u64, |total, m| total.checked_add(m.min));
        ensure!(
            pages.is_some_and(|n| n <= settings.memory_pages),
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

    pub fn finished(&self) -> bool {
        self.error.is_some() || self.fault.is_some() || self.cpu.result.is_some()
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// Bound even a single source step: a one-line loop may never change lines.
    pub fn advance(&mut self, mode: Mode, breakpoints: &[u64]) -> Result<Value> {
        if mode == Mode::Reset {
            *self = Self::configured(self.program, self.settings)?;
        } else if !self.finished() {
            self.execute(mode, breakpoints, 25_000);
        }
        Ok(self.state())
    }

    /// All three views advance the same CPU. Origins, source lines and call depth determine only
    /// where to stop.
    pub fn execute(&mut self, mode: Mode, breakpoints: &[u64], budget: usize) {
        if self.finished() {
            return;
        }
        // Only Run honors a fresh stop here. Resume must execute the stopped word
        // once; the post-step check below still catches a branch back to itself.
        let started_in_irq = self.cpu.0.active_irq();
        if mode == Mode::Run
            && !started_in_irq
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
            let event = self.cpu.0.tick();
            match event {
                Ok(Step::Fault { fault, .. }) => {
                    self.fault = Some(fault);
                    self.stop = "fault";
                    return;
                }
                Ok(Step::Interrupt { .. }) => {
                    if mode == Mode::Isa {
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
                        && mode == Mode::Run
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
            if breakpoints.contains(&self.cpu.pc) {
                self.stop = "breakpoint";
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
                Mode::Run => false,
                Mode::Reset => unreachable!("reset is handled before execution"),
            };
            if stop {
                self.stop = "step";
                return;
            }
        }
    }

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
        json!({"pc":c.pc,"sp":8*c.stack.len(),"fp":8*c.fp,"csp":24*c.depth,"depth":c.depth,"function":c.function,"steps":self.steps,"op":op,"line":line,
        "stack":slots(&c.stack[base..]),"stackBase":base,"globals":slots(&c.globals[..c.globals.len().min(PAGE_SIZE)]),"memory":memory,
        "edited":self.edited,"globalCount":c.globals.len(),"memorySizes":c.memories.iter().map(Vec::len).collect::<Vec<_>>(),
        "machine":self.machine_state(),"results":results,
        "fault":self.fault.as_ref().map(ToString::to_string).or_else(||self.error.clone()),"stop":self.stop})
    }
}
