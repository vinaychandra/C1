//! Rewind a session by replaying the inputs that led to a pause.
//!
//! [`Trace`] records edits and controls between steps. [`Debugger::back`] starts
//! from the original program and replays those inputs up to the previous boundary.
//! This also restores private call frames and pending interrupts, which setting
//! the program counter alone would miss.

use super::{Debugger, Mode};
use anyhow::{Context, Result, bail, ensure};
use c1_platform::contexts::ContextId;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Largest machine-boundary count for which rebuilding a prior state is allowed.
const MAX_BOUNDARIES: u64 = 100_000;
/// Maximum retained user inputs before step-back is disabled until reset.
const MAX_CHANGES: usize = 1024;

/// CPU resource limits and worker-time interrupt cadence for a lab session.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    /// Enabled ISA feature bits used by both translation and the worker CPU.
    pub features: u64,
    /// Operand-stack capacity in bytes, aligned to eight-byte slots.
    pub operand_bytes: usize,
    /// Control-stack capacity in bytes, validated in eight-byte increments.
    pub control_bytes: usize,
    /// Maximum aggregate initial linear-memory size in 64-KiB pages.
    pub memory_pages: u64,
    /// Period in completed worker quanta; zero disables future periodic deadlines.
    pub timer: u64,
}

impl Default for Settings {
    /// Use CPU defaults, a 1024-page initial-memory budget, and no periodic interrupts.
    fn default() -> Self {
        let config = c1_cpu::Config::default();
        Self {
            features: config.features,
            operand_bytes: config.operand_bytes,
            control_bytes: config.control_bytes,
            memory_pages: 1024,
            timer: 0,
        }
    }
}

impl Settings {
    /// Reject unknown features and limits outside the bounded interactive configuration.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.features & !c1_isa::DEFAULT_FEATURES == 0,
            "Unknown CPU feature"
        );
        for bytes in [self.operand_bytes, self.control_bytes] {
            ensure!(
                (8..=8_388_608).contains(&bytes) && bytes.is_multiple_of(8),
                "Stack limits must be multiples of 8 between 8 and 8388608 bytes"
            );
        }
        ensure!(
            self.memory_pages <= 1024,
            "Memory budget exceeds 1024 pages"
        );
        ensure!(self.timer <= 1_000_000, "Timer exceeds 1000000 ticks");
        Ok(())
    }

    /// Copy worker CPU limits while leaving machine-level memory and timer settings separate.
    pub(super) fn cpu(self) -> c1_cpu::Config {
        c1_cpu::Config {
            features: self.features,
            operand_bytes: self.operand_bytes,
            control_bytes: self.control_bytes,
            ..Default::default()
        }
    }
}

/// Host controls applied at paused machine boundaries and recorded for replay.
#[derive(Clone, Copy, Deserialize)]
#[serde(tag = "command", rename_all = "lowercase")]
pub enum Control {
    /// Pend a controller source without advancing execution.
    Inject {
        /// Source number from zero through three; zero is also the timer source.
        value: u32,
    },
    /// Reschedule periodic interrupts relative to the current worker time.
    Timer {
        /// Worker-quanta period; zero stops future deadlines without clearing pending work.
        value: u64,
    },
    /// Change a private page's access rights for fault exploration without replacing its bytes.
    Page {
        /// Worker linear-memory index.
        index: usize,
        /// Page coordinate within the selected memory, not a byte offset.
        offset: u64,
        /// Allowed rights: 0 denies access, 1 permits reads, and 3 permits reads and writes.
        value: u8,
    },
    /// Inject a physical fetch failure at the paused worker PC.
    Fault {
        /// Fault selector; only 1 (fetch failure) is supported.
        value: u8,
    },
    /// Rebuild the preceding machine boundary, discarding the abandoned future.
    Back,
}

/// Replayable input with its original values, independent of the resulting CPU state.
#[derive(Clone)]
pub(super) enum Change {
    /// A host command other than step-back.
    Control(/** Forward host control to apply again. */ Control),
    /// A data edit as target, absolute index, byte offset, and original input text.
    Edit(
        /// Data pane name.
        String,
        /// Slot or memory-bank index.
        usize,
        /// Byte offset, zero for slot panes.
        usize,
        /// Original slot or byte input text.
        String,
    ),
}

/// Bounded input history and derived diagnostics for a single forward timeline.
#[derive(Default)]
pub(super) struct Trace {
    /// Attempted machine boundaries, including IRQ entry and fault boundaries.
    pub(super) boundaries: u64,
    /// Completed worker instructions or transitions counted by their starting byte PC.
    pub(super) counts: BTreeMap<u64, u64>,
    /// Each worker has its own memory banks, even when both run the same image.
    pages: BTreeMap<(ContextId, usize, u64), u8>,
    /// Ordered inputs paired with the boundary count at which they were applied.
    changes: Vec<(u64, Change)>,
}

impl Trace {
    /// Check that both reconstruction work and retained input history remain within limits.
    fn can_replay(&self) -> bool {
        self.boundaries <= MAX_BOUNDARIES && self.changes.len() <= MAX_CHANGES
    }

    /// Retain an input at the current boundary, allowing one overflow marker before stopping.
    pub(super) fn record(&mut self, change: Change) {
        // Keep one extra entry as a permanent overflow marker until reset.
        if self.can_replay() {
            self.changes.push((self.boundaries, change));
        }
    }
}

impl Debugger<'_> {
    /// Apply and record a host control, or rebuild the preceding boundary for step-back.
    pub fn control(&mut self, command: Control) -> Result<Value> {
        if matches!(command, Control::Back) {
            self.back()?;
        } else {
            self.apply(command)?;
            self.trace.record(Change::Control(command));
        }
        Ok(self.state())
    }

    /// Apply a forward control without recording it, rejecting terminal sessions first.
    fn apply(&mut self, command: Control) -> Result<()> {
        ensure!(!self.finished(), "Reset or step back before continuing");
        let rig = &mut self.cpu.0;
        match command {
            Control::Inject { value } => rig.inject(value)?,
            Control::Timer { value } => rig.set_timer(value)?,
            Control::Page {
                index,
                offset,
                value,
            } => {
                rig.machine
                    .debug_page(rig.worker, index, offset, value)
                    .map_err(anyhow::Error::msg)?;
                if value == 3 {
                    self.trace.pages.remove(&(rig.worker, index, offset));
                } else {
                    self.trace.pages.insert((rig.worker, index, offset), value);
                }
                self.edited = true;
            }
            Control::Fault { value: 1 } => {
                ensure!(!rig.active_irq(), "Worker is not active");
                let pc = rig.machine.cpu(rig.worker).context("Missing worker")?.pc;
                rig.machine
                    .inject_fetch_failure(rig.worker, pc)
                    .map_err(anyhow::Error::msg)?;
                self.edited = true;
            }
            Control::Fault { .. } => bail!("Unknown fault source"),
            Control::Back => unreachable!("handled by control"),
        }
        Ok(())
    }

    /// Restore all inputs made before the last boundary, dropping the abandoned future.
    fn back(&mut self) -> Result<()> {
        ensure!(
            self.trace.can_replay(),
            "Replay limit reached. Reset to record again."
        );
        let target = self
            .trace
            .boundaries
            .checked_sub(1)
            .context("At the beginning")?;
        let mut previous = Self::configured(self.program, self.settings)?;
        for (at, change) in &self.trace.changes {
            if *at > target {
                break;
            }
            previous.replay_to(*at)?;
            match change {
                Change::Control(c) => {
                    previous.apply(*c)?;
                    previous.trace.record(change.clone());
                }
                Change::Edit(target, index, offset, value) => {
                    previous.edit(target, *index, *offset, value)?;
                }
            }
        }
        previous.replay_to(target)?;
        *self = previous;
        Ok(())
    }

    /// Re-execute single machine boundaries without breakpoints until the target count is reached.
    fn replay_to(&mut self, target: u64) -> Result<()> {
        while self.trace.boundaries < target {
            ensure!(
                !self.finished(),
                "Replay terminated before the requested boundary"
            );
            self.execute(Mode::Isa, &[], 1);
        }
        Ok(())
    }

    /// Extend machine diagnostics with bounded frame and hot-PC views plus replay availability.
    pub(super) fn machine_state(&self) -> Value {
        let mut state = self.cpu.0.state();
        let s = self.settings;
        let mut frames: Vec<_> = self
            .cpu
            .debug_frames()
            .rev()
            .take(256)
            .map(|(pc, fp, function)| json!({"pc":pc,"fp":fp,"function":function}))
            .collect();
        frames.reverse();
        let mut hot: Vec<_> = self
            .trace
            .counts
            .iter()
            .map(|(&pc, &count)| (std::cmp::Reverse(count), pc))
            .collect();
        if hot.len() > 10 {
            hot.select_nth_unstable(10);
            hot.truncate(10);
        }
        hot.sort_unstable();
        state["hot"] = Value::Array(
            hot.into_iter()
                .map(|(count, pc)| json!({"pc":pc,"count":count.0}))
                .collect(),
        );
        state["frames"] = Value::Array(frames);
        state["back"] = json!(self.trace.boundaries > 0 && self.trace.can_replay());
        state["replayLimit"] = json!(!self.trace.can_replay());
        state["features"] = json!(s.features);
        state["operandBytes"] = json!(s.operand_bytes);
        state["controlBytes"] = json!(s.control_bytes);
        state["memoryPages"] = json!(s.memory_pages);
        state["pages"] = Value::Array(
            self.trace
                .pages
                .iter()
                .filter(|((worker, ..), _)| *worker == self.cpu.0.worker)
                .map(|(&(_, index, page), rights)| json!({"index":index,"page":page,"rights":rights}))
                .collect(),
        );
        state
    }
}
