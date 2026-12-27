//! Width-aware help for scalar loads, stores, and atomic read-modify-write operations.

use super::{Help, help};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

/// Recognize memory mnemonics emitted by the native decoder rather than guessing suffixes.
pub(super) fn known(name: &str) -> bool {
    /// Cached rendered names for scalar and atomic memory opcode ranges.
    static NAMES: OnceLock<BTreeSet<String>> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            (0x40..=0x56)
                .chain(0x80..=0xbe)
                .map(|op| {
                    c1_isa::disassemble(op << 24, 0, &BTreeMap::new())
                        .split_whitespace()
                        .next()
                        .unwrap()
                        .to_owned()
                })
                .collect()
        })
        .contains(name)
}

/// Explain access width, stack order, extension, and alignment for a known memory operation.
pub(super) fn explain(name: &str, native: bool) -> Option<Help> {
    if !known(name) {
        return None;
    }
    let (ty, op) = name.split_once('.')?;
    let atomic = op.starts_with("atomic.");
    let op = op.strip_prefix("atomic.").unwrap_or(op);
    let width = if op.contains("8") {
        "8"
    } else if op.contains("16") {
        "16"
    } else if op.contains("32") {
        "32"
    } else {
        &ty[1..]
    };
    let (summary, stack, detail) = if op.starts_with("load") {
        (
            format!("Read {width} bits from linear memory as {ty}."),
            format!("[…, address] → […, value:{ty}]"),
            if op.ends_with("_s") {
                "Sign-extends the loaded bits: a byte 0xff becomes −1."
            } else if op.ends_with("_u") {
                "Zero-extends the loaded bits: a byte 0xff becomes 255."
            } else {
                "Transfers the stored bits in little-endian byte order."
            },
        )
    } else if op.starts_with("store") {
        (
            format!("Write the low {width} bits of a {ty} value to linear memory."),
            "[…, address, value] → […]".into(),
            "The address is below the value; narrow stores discard high bits.",
        )
    } else {
        let action = op.split('.').nth(1)?.trim_end_matches("_u");
        let (verb, stack, detail) = match action {
            "add" => (
                "add the supplied value",
                "[…, address, value] → […, old]",
                "Addition wraps at the access width.",
            ),
            "sub" => (
                "subtract the supplied value",
                "[…, address, value] → […, old]",
                "Subtracts the supplied value from memory, not the other way around.",
            ),
            "and" => (
                "AND with the supplied mask",
                "[…, address, value] → […, old]",
                "A zero mask bit clears the corresponding memory bit.",
            ),
            "or" => (
                "OR with the supplied mask",
                "[…, address, value] → […, old]",
                "A set mask bit sets the corresponding memory bit.",
            ),
            "xor" => (
                "XOR with the supplied mask",
                "[…, address, value] → […, old]",
                "A set mask bit flips the corresponding memory bit.",
            ),
            "xchg" => (
                "replace with the supplied value",
                "[…, address, value] → […, old]",
                "Returns the old memory value, not the replacement.",
            ),
            "cmpxchg" => (
                "replace only if equal to expected",
                "[…, address, expected, replacement] → […, old]",
                "Compares at the access width; returns the old value even when no write occurs.",
            ),
            _ => return None,
        };
        (
            format!("Atomically read {width} bits and {verb}."),
            stack.into(),
            detail,
        )
    };
    let mut note = format!(
        "{detail} Effective address = address + static byte offset; out-of-bounds access traps."
    );
    if atomic {
        note.push_str(" Sequentially consistent; requires natural alignment. Narrow returned values zero-extend.");
    } else if !native {
        note.push_str(" The align operand is a hint, not a requirement for aligned addresses.");
    }
    Some(help(
        if atomic && !op.starts_with("rmw") {
            format!(
                "Atomically {}",
                summary[0..1].to_lowercase() + &summary[1..]
            )
        } else {
            summary
        },
        stack,
        note,
    ))
}
