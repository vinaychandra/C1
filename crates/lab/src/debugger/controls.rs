//! Rebuild a previous lab boundary by replaying deterministic inputs, never by
//! transplanting a saved PC, call frame or capability into a live Machine.
use super::{Debugger, Mode};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_BOUNDARIES: u64 = 100_000;
const MAX_CHANGES: usize = 1024;

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    pub features: u64,
    pub operand_bytes: usize,
    pub control_bytes: usize,
    pub memory_pages: u64,
    pub timer: u64,
}

impl Default for Settings {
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

    pub(super) fn cpu(self) -> c1_cpu::Config {
        c1_cpu::Config {
            features: self.features,
            operand_bytes: self.operand_bytes,
            control_bytes: self.control_bytes,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(tag = "command", rename_all = "lowercase")]
pub enum Control {
    Inject {
        value: u32,
    },
    Timer {
        value: u64,
    },
    Page {
        index: usize,
        offset: u64,
        value: u8,
    },
    Fault {
        value: u8,
    },
    Back,
}

#[derive(Clone)]
pub(super) enum Change {
    Control(Control),
    Edit(String, usize, usize, String),
}

#[derive(Default)]
pub(super) struct Trace {
    pub(super) boundaries: u64,
    pub(super) counts: BTreeMap<u64, u64>,
    pages: BTreeMap<(usize, u64), u8>,
    changes: Vec<(u64, Change)>,
}

impl Trace {
    fn can_replay(&self) -> bool {
        self.boundaries <= MAX_BOUNDARIES && self.changes.len() <= MAX_CHANGES
    }

    pub(super) fn record(&mut self, change: Change) {
        // Keep one extra entry as a permanent overflow marker until reset.
        if self.can_replay() {
            self.changes.push((self.boundaries, change));
        }
    }
}

impl Debugger<'_> {
    pub fn control(&mut self, command: Control) -> Result<Value> {
        if matches!(command, Control::Back) {
            self.back()?;
        } else {
            self.apply(command)?;
            self.trace.record(Change::Control(command));
        }
        Ok(self.state())
    }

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
                    self.trace.pages.remove(&(index, offset));
                } else {
                    self.trace.pages.insert((index, offset), value);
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
                .map(|(&(index, page), rights)| json!({"index":index,"page":page,"rights":rights}))
                .collect(),
        );
        state
    }
}
