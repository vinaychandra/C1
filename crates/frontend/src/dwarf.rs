//! Recover snippet line ranges from LLVM/LLD's Wasm DWARF sections.
//!
//! [`lines`] rebases code-payload-relative addresses into module byte offsets.
//! Direct snippet rows win over inlined call-site fallbacks, while zero rows
//! stop a previous source location from leaking into unmapped code.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use gimli::{AttributeValue, Dwarf, EndianSlice, LineProgramHeader, LittleEndian, Unit};
use wasmparser::{Encoding, Parser, Payload};

use crate::{PRELUDE_LINES, SNIPPET_FILE};

/// Borrowed little-endian DWARF section data from the input Wasm module.
type Reader<'a> = EndianSlice<'a, LittleEndian>;

/// Map absolute Wasm byte offsets to pasted Rust lines; zero ends a range.
/// Modules without snippet DWARF return an empty map.
///
/// Look up the last entry at or before an instruction's byte offset. Positive
/// values are one-based lines with the injected prelude removed; zero means
/// unmapped. Inlined library code can inherit a snippet call-site line.
/// Malformed Wasm or DWARF, components, and duplicate debug sections are errors.
/// This extracts locations rather than validating the module's instructions.
pub fn lines(wasm: &[u8]) -> Result<BTreeMap<usize, u32>> {
    let mut sections = BTreeMap::new();
    let mut code = None;
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.context("parsing Wasm for line information")? {
            Payload::Version { encoding, .. } => {
                ensure!(encoding == Encoding::Module, "expected a core Wasm module");
            }
            // LLVM/LLD's Wasm DWARF addresses are relative to the start of the
            // code section *payload*, including its function-count immediate.
            Payload::CodeSectionStart {
                unchecked_range, ..
            } => {
                code = Some(
                    usize::try_from(unchecked_range.start)?..usize::try_from(unchecked_range.end)?,
                );
            }
            Payload::CustomSection(section) if section.name().starts_with(".debug_") => {
                ensure!(
                    sections.insert(section.name(), section.data()).is_none(),
                    "duplicate DWARF section {}",
                    section.name()
                );
            }
            _ => {}
        }
    }
    let mut map = BTreeMap::new();
    let Some(code) = code.filter(|_| sections.contains_key(".debug_line")) else {
        return Ok(map);
    };
    let dwarf = Dwarf::load(|id| {
        Ok::<_, gimli::Error>(EndianSlice::new(
            sections.get(id.name()).copied().unwrap_or_default(),
            LittleEndian,
        ))
    })?;
    let mut units = dwarf.units();
    while let Some(header) = units.next()? {
        let unit = dwarf.unit(header)?;
        let Some(program) = unit.line_program.clone() else {
            continue;
        };
        let call_sites = inline_call_sites(&dwarf, &unit, program.header(), code.len() as u64)?;
        let mut rows = program.rows();
        // A linked-out function may have a zero/tombstone start. Drop the
        // entire sequence rather than mapping its following relative rows.
        let mut live_sequence = None;
        while let Some((header, row)) = rows.next_row()? {
            let offset = usize::try_from(row.address())
                .ok()
                .and_then(|a| code.start.checked_add(a));
            if row.end_sequence() {
                if live_sequence.take() == Some(true)
                    && let Some(offset) = offset.filter(|&offset| offset <= code.end)
                {
                    map.entry(offset).or_insert(0);
                }
                continue;
            }
            let in_code = offset.filter(|&offset| offset > code.start && offset < code.end);
            if !*live_sequence.get_or_insert(in_code.is_some()) {
                continue;
            }
            let Some(offset) = in_code else { continue };
            let direct = pasted_line(
                &dwarf,
                &unit,
                header,
                row.file_index(),
                row.line().map_or(0, |n| n.get()),
            )?;
            let line = if direct != 0 {
                direct
            } else {
                call_sites
                    .range(..=row.address())
                    .next_back()
                    .map_or(0, |(_, &line)| line)
            };
            map.insert(offset, line);
        }
    }
    // A compiler may emit foreign-source-only sequences. Do not expose a
    // synthetic line table if there is nothing to step through.
    if map.values().all(|&line| line == 0) {
        map.clear();
    }
    Ok(map)
}

/// Remove the prelude from a snippet-file line, returning zero for foreign files.
/// Missing file entries and line numbers outside `u32` also remain unmapped.
fn pasted_line<'a>(
    dwarf: &Dwarf<Reader<'a>>,
    unit: &Unit<Reader<'a>>,
    header: &LineProgramHeader<Reader<'a>>,
    file: u64,
    line: u64,
) -> gimli::Result<u32> {
    let Some(file) = header.file(file) else {
        return Ok(0);
    };
    let path = dwarf.attr_string(unit, file.path_name())?;
    let line = if path.slice().rsplit(|&b| b == b'/').next() == Some(SNIPPET_FILE.as_bytes()) {
        u32::try_from(line)
            .unwrap_or(0)
            .saturating_sub(PRELUDE_LINES)
    } else {
        0
    };
    Ok(line)
}

/// Build code-relative fallback ranges from inlined snippet call sites.
/// LLVM may attribute wrapping arithmetic to `core`; nested snippet sites take
/// precedence over enclosing sites, with zero marking the end of coverage.
fn inline_call_sites<'a>(
    dwarf: &Dwarf<Reader<'a>>,
    unit: &Unit<Reader<'a>>,
    header: &LineProgramHeader<Reader<'a>>,
    code_len: u64,
) -> gimli::Result<BTreeMap<u64, u32>> {
    let mut events: BTreeMap<u64, Vec<(usize, Option<u32>)>> = BTreeMap::new();
    let mut entries = unit.entries();
    let mut order = 0;
    while let Some(die) = entries.next_dfs()? {
        if die.tag() != gimli::DW_TAG_inlined_subroutine {
            continue;
        }
        let Some(AttributeValue::FileIndex(file)) = die.attr_value(gimli::DW_AT_call_file) else {
            continue;
        };
        let Some(line) = die
            .attr_value(gimli::DW_AT_call_line)
            .and_then(|a| a.udata_value())
        else {
            continue;
        };
        let line = pasted_line(dwarf, unit, header, file, line)?;
        if line == 0 {
            continue;
        }
        let mut ranges = dwarf.die_ranges(unit, die)?;
        while let Some(range) = ranges.next()? {
            if range.begin == 0 || range.begin >= range.end || range.end > code_len {
                continue;
            }
            order += 1;
            events
                .entry(range.begin)
                .or_default()
                .push((order, Some(line)));
            events.entry(range.end).or_default().push((order, None));
        }
    }
    let mut active = BTreeMap::new();
    let mut sites = BTreeMap::new();
    for (address, changes) in events {
        for (id, line) in changes {
            if let Some(line) = line {
                active.insert(id, line);
            } else {
                active.remove(&id);
            }
        }
        sites.insert(
            address,
            active.last_key_value().map_or(0, |(_, &line)| line),
        );
    }
    Ok(sites)
}
