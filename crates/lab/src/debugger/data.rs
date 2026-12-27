//! Bounded reads and transactional edits of the worker's existing data.
//! Slot strings preserve all 64 bits; byte edits are fully decoded before RAM changes.

use super::Debugger;
use anyhow::{Context, Result, bail, ensure};

/// Maximum number of slots or bytes returned by one inspection, or bytes written by one edit.
pub(super) const PAGE_SIZE: usize = 256;

/// Render one raw slot without losing high bits through JSON number conversion.
pub(super) fn format_slot(value: &u64) -> String {
    format!("0x{value:016X}")
}

/// Validated address in the debugger's data panes, not a CPU address capability.
enum Location {
    /// Absolute operand-stack slot index, including locals.
    Stack(/** Absolute stack-slot index. */ usize),
    /// Module-global slot index.
    Global(/** Module-global slot index. */ usize),
    /// Byte position within one linear memory.
    Memory {
        /// Linear-memory index in the worker instance.
        index: usize,
        /// Byte offset from the start of that memory.
        offset: usize,
    },
}

impl Location {
    /// Reject unknown panes and nonzero byte offsets on slot-addressed panes.
    fn parse(target: &str, index: usize, offset: usize) -> Result<Self> {
        match target {
            "stack" | "global" => {
                ensure!(offset == 0, "Slot offset must be zero");
                Ok(if target == "stack" {
                    Self::Stack(index)
                } else {
                    Self::Global(index)
                })
            }
            "memory" => Ok(Self::Memory { index, offset }),
            _ => bail!("Unknown data target"),
        }
    }
}

/// Parse raw slots as integers so signed inputs and high bits survive without a floating-point
/// round trip.
fn parse_slot(value: &str) -> Result<u64> {
    if let Some(hex) = value.strip_prefix("0x") {
        ensure!(
            hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid hexadecimal slot"
        );
        u64::from_str_radix(hex, 16).context("Expected a 64-bit hexadecimal slot")
    } else if value.starts_with('-') {
        Ok(value
            .parse::<i64>()
            .context("Expected a signed 64-bit decimal slot")? as u64)
    } else {
        value
            .parse::<u64>()
            .context("Expected an unsigned 64-bit decimal slot")
    }
}

/// Decode the entire write before touching RAM so a malformed final pair cannot leave a partial
/// edit.
fn parse_bytes(value: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for group in value.as_bytes().split(|&b| b == b' ') {
        for pair in group.chunks(2) {
            ensure!(
                bytes.len() < PAGE_SIZE,
                "Memory edit exceeds {PAGE_SIZE} bytes"
            );
            let [high, low] = pair else {
                bail!("Expected pairs of hexadecimal digits")
            };
            let digit = |b| {
                char::from(b)
                    .to_digit(16)
                    .context("Expected hexadecimal digits")
            };
            bytes.push((digit(*high)? * 16 + digit(*low)?) as u8);
        }
    }
    ensure!(
        !bytes.is_empty(),
        "Memory edit must contain at least one byte"
    );
    Ok(bytes)
}

/// Return at most one page from an absolute index; the exact end yields an empty slice.
fn page<T>(values: &[T], start: usize) -> Result<&[T]> {
    let tail = values.get(start..).context("Page start out of bounds")?;
    Ok(&tail[..tail.len().min(PAGE_SIZE)])
}

impl Debugger<'_> {
    /// Report whether edits or fault controls make comparison with the pristine oracle invalid.
    pub fn edited(&self) -> bool {
        self.edited
    }

    /// Change the paused worker's data without executing an instruction.
    ///
    /// For `"stack"` and `"global"`, `index` selects a slot and `offset` must be zero.
    /// Pass a decimal integer or a `0x` bit pattern. For `"memory"`, `index` selects
    /// a linear memory and `offset` is a byte address. Supply up to 256 hex pairs in
    /// address order. The entire write must fit, and the worker must be active.
    ///
    /// Here the CPU has pushed the address but hasn't loaded the value yet.
    /// The next `i32.load` reads the four bytes as one little-endian integer.
    ///
    /// ```
    /// use c1_lab::{Debugger, Mode, Program};
    ///
    /// let wat = r#"(module (memory 1)
    ///     (func (export "run") (result i32) i32.const 16 i32.load))"#;
    /// let program = Program::load("wat", wat, false, "run", &[])?;
    /// let mut lab = Debugger::new(&program)?;
    /// lab.advance(Mode::Isa, &[])?;
    /// lab.edit("memory", 0, 16, "D2 04 00 00")?;
    /// assert_eq!(lab.advance(Mode::Run, &[])?["results"][0], "1234");
    /// # Ok::<(), anyhow::Error>(())
    /// ```
    pub fn edit(&mut self, target: &str, index: usize, offset: usize, value: &str) -> Result<()> {
        ensure!(
            !self.finished(),
            "Cannot edit a terminal session; reset first"
        );
        // Replay retains the input string. Bound padding as well as decoded bytes.
        ensure!(value.len() <= 3 * PAGE_SIZE, "Edit text exceeds 768 bytes");
        let location = Location::parse(target, index, offset)?;
        let rig = &mut self.cpu.0;
        match location {
            Location::Stack(index) | Location::Global(index) => {
                let slots = match location {
                    Location::Stack(_) => rig.machine.debug_stack(rig.worker),
                    _ => rig.machine.debug_globals(rig.worker),
                }
                .context("Worker is not active")?;
                let slot = slots.get_mut(index).context("Slot index out of bounds")?;
                *slot = parse_slot(value)?;
            }
            Location::Memory { index, offset } => {
                let bytes = parse_bytes(value)?;
                let memory = rig
                    .machine
                    .debug_memory(rig.worker, index)
                    .context("Worker is not active or memory index out of bounds")?;
                let end = offset
                    .checked_add(bytes.len())
                    .context("Memory edit extent overflow")?;
                memory
                    .get_mut(offset..end)
                    .context("Memory edit out of bounds")?
                    .copy_from_slice(&bytes);
            }
        }
        self.edited = true;
        self.trace.record(super::controls::Change::Edit(
            target.to_owned(),
            index,
            offset,
            value.to_owned(),
        ));
        Ok(())
    }

    /// Read up to 256 slots or bytes as hex strings, using the addresses from [`Self::edit`].
    /// Starting exactly at the end returns an empty page. Starting beyond it is an error.
    pub fn inspect(&self, target: &str, index: usize, offset: usize) -> Result<Vec<String>> {
        let values = match Location::parse(target, index, offset)? {
            Location::Stack(index) => page(&self.cpu.stack, index)?,
            Location::Global(index) => page(&self.cpu.globals, index)?,
            Location::Memory { index, offset } => {
                let memory = self
                    .cpu
                    .memories
                    .get(index)
                    .context("Memory index out of bounds")?;
                return Ok(page(memory, offset)?
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect());
            }
        };
        Ok(values.iter().map(format_slot).collect())
    }
}
