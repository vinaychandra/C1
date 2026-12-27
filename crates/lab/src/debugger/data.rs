use super::Debugger;
use anyhow::{Context, Result, bail, ensure};

pub(super) const PAGE_SIZE: usize = 256;

pub(super) fn format_slot(value: &u64) -> String {
    format!("0x{value:016X}")
}

enum Location {
    Stack(usize),
    Global(usize),
    Memory { index: usize, offset: usize },
}

impl Location {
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

fn page<T>(values: &[T], start: usize) -> Result<&[T]> {
    let tail = values.get(start..).context("Page start out of bounds")?;
    Ok(&tail[..tail.len().min(PAGE_SIZE)])
}

impl Debugger<'_> {
    pub fn edited(&self) -> bool {
        self.edited
    }

    /// Edit only the live CPU's existing data, without advancing execution.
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

    /// Read a window starting at an absolute data index, including at EOF.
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
