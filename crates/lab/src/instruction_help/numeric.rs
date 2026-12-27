//! Numeric instruction explanations constrained by the ISA decoder's legal selectors.

use super::{Help, help};
use std::{collections::BTreeMap, sync::OnceLock};

/// Cache legal rendered numeric mnemonics and their operand arities from the decoder.
fn selectors() -> &'static BTreeMap<String, usize> {
    /// Shared allowlist so familiar-looking but illegal suffixes never receive invented help.
    static NAMES: OnceLock<BTreeMap<String, usize>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names = BTreeMap::new();
        for group in [8, 9, 10] {
            for selector in 0..=255 {
                let word = group << 24 | selector << 16;
                if let Some(arity) = c1_isa::numeric::arity(word) {
                    names.insert(c1_isa::disassemble(word, 0, &BTreeMap::new()), arity);
                }
            }
        }
        names
    })
}

/// Describe a legal numeric operation's signedness, rounding, traps, and stack result type.
pub(super) fn explain(name: &str) -> Option<Help> {
    let arity = *selectors().get(name)?;
    let (ty, op) = name.split_once('.')?;
    let int = ty.starts_with('i');
    let width = &ty[1..];
    let signed = if op.ends_with("_s") {
        "signed"
    } else {
        "unsigned"
    };
    let base = op
        .strip_suffix("_s")
        .or_else(|| op.strip_suffix("_u"))
        .unwrap_or(op);
    let (summary, note): (String, String) = match base {
        "eqz" => (
            "Test whether the value is zero.".into(),
            "Zero produces 1; every nonzero value produces 0.".into(),
        ),
        "eq" | "ne" | "lt" | "gt" | "le" | "ge" => {
            let relation = match base {
                "eq" => "equal to",
                "ne" => "not equal to",
                "lt" => "less than",
                "gt" => "greater than",
                "le" => "less than or equal to",
                _ => "greater than or equal to",
            };
            (
                format!("Test whether a is {relation} b."),
                if !int {
                    "Returns i32 0 or 1. With NaN, only not-equal is true.".into()
                } else if matches!(base, "eq" | "ne") {
                    "Returns i32 0 or 1; equality compares the same bits regardless of signedness."
                        .into()
                } else {
                    format!(
                        "Returns i32 0 or 1, interpreting both inputs as {signed} {width}-bit integers."
                    )
                },
            )
        }
        "add" | "sub" | "mul" => {
            let verb = match base {
                "add" => "Add a and b",
                "sub" => "Subtract b from a",
                _ => "Multiply a by b",
            };
            (
                format!("{verb} as {ty} values."),
                if int {
                    format!("Overflow wraps around at {width} bits; it does not trap.")
                } else {
                    format!(
                        "Rounds to {ty} precision; overflow can produce infinity and invalid arithmetic produces NaN."
                    )
                },
            )
        }
        "div" if int => (
            format!("Divide a by b as {signed} integers, rounding toward zero."),
            if signed == "signed" {
                "Traps on zero divisor or minimum signed integer divided by −1.".into()
            } else {
                "Traps on zero divisor; high-bit-set inputs are large positive integers.".into()
            },
        ),
        "rem" => (
            format!("Find the {signed} remainder of a divided by b."),
            if signed == "signed" {
                "Traps on zero divisor. The result has a's sign; minimum integer % −1 is 0, not overflow.".into()
            } else {
                "Traps on zero divisor. For example, 7 % 3 = 1.".into()
            },
        ),
        "div" => (
            "Divide floating-point a by b.".into(),
            "Does not trap on zero: 1 / 0 is infinity, while 0 / 0 is NaN.".into(),
        ),
        "clz" => (
            "Count zero bits from the most significant end.".into(),
            format!("A zero input returns {width}; a set top bit returns 0."),
        ),
        "ctz" => (
            "Count zero bits from the least significant end.".into(),
            format!("A zero input returns {width}; an odd input returns 0."),
        ),
        "popcnt" => (
            "Count the bits that are 1.".into(),
            "For example, binary 1011 has population count 3.".into(),
        ),
        "and" => (
            "Keep bits set in both a and b.".into(),
            "Useful for masking: a AND 255 keeps the lowest eight bits.".into(),
        ),
        "or" => (
            "Set each bit present in either a or b.".into(),
            "OR with a mask sets those bits without changing the others.".into(),
        ),
        "xor" => (
            "Set each bit where a and b differ.".into(),
            "XOR with a mask flips those bits; a XOR a is zero.".into(),
        ),
        "shl" | "shr" | "rotl" | "rotr" => {
            let action = match base {
                "shl" => "Shift a left",
                "shr" => "Shift a right",
                "rotl" => "Rotate a left",
                _ => "Rotate a right",
            };
            let fill = match (base, signed) {
                ("shr", "signed") => "Copies the sign bit into vacated positions.",
                ("rotl" | "rotr", _) => "Bits leaving one end re-enter at the other.",
                _ => "Fills vacated positions with zero.",
            };
            (
                format!("{action} by b bits."),
                format!("The count is modulo {width}. {fill}"),
            )
        }
        "abs" => (
            "Clear the floating-point sign bit.".into(),
            "Turns −0 into +0 and preserves a NaN's remaining bits.".into(),
        ),
        "neg" => (
            "Flip the floating-point sign bit.".into(),
            "Turns +0 into −0; NaN payload bits are preserved.".into(),
        ),
        "ceil" => (
            "Round upward to an integral floating-point value.".into(),
            "For example, ceil(−1.5) = −1.0; the result is still a float.".into(),
        ),
        "floor" => (
            "Round downward to an integral floating-point value.".into(),
            "For example, floor(−1.5) = −2.0; the result is still a float.".into(),
        ),
        "trunc" => (
            "Round toward zero, keeping a floating-point result.".into(),
            "For example, trunc(−1.9) = −1.0; this does not convert to an integer type.".into(),
        ),
        "nearest" => (
            "Round to the nearest integral floating-point value.".into(),
            "Ties go to the even integer: 2.5 → 2.0 and 3.5 → 4.0.".into(),
        ),
        "sqrt" => (
            "Take the floating-point square root.".into(),
            "A negative nonzero input produces NaN, not a trap; −0 remains −0.".into(),
        ),
        "min" | "max" => (
            format!(
                "Choose the {} floating-point value.",
                if base == "min" { "smaller" } else { "larger" }
            ),
            format!(
                "Either NaN input produces NaN. For ±0, {} wins.",
                if base == "min" { "−0" } else { "+0" }
            ),
        ),
        "copysign" => (
            "Combine a's magnitude bits with b's sign bit.".into(),
            "Only the sign bit changes, including for zeros and NaNs.".into(),
        ),
        "wrap_i64" => (
            "Keep the low 32 bits of a 64-bit integer.".into(),
            "High bits are discarded; this is not a checked conversion.".into(),
        ),
        "extend_i32" => (
            format!("Widen a {signed} 32-bit integer to 64 bits."),
            if signed == "signed" {
                "Copies bit 31 into the upper bits, so −1 stays −1.".into()
            } else {
                "Fills the upper bits with zero, so 0xffffffff becomes 4294967295.".into()
            },
        ),
        "extend8" | "extend16" | "extend32" => (
            format!("Sign-extend the low {} bits to {width} bits.", &base[6..]),
            "Discards the other input bits first; a low byte of 0xff becomes −1 for extend8_s."
                .into(),
        ),
        "demote_f64" => (
            "Convert a 64-bit float to a 32-bit float.".into(),
            "Rounds to f32 precision; large finite values may become infinity.".into(),
        ),
        "promote_f32" => (
            "Convert a 32-bit float to a 64-bit float.".into(),
            "Every finite f32 value is exactly representable in f64.".into(),
        ),
        _ if base.starts_with("trunc_sat_") => (
            format!(
                "Convert {} to a {signed} {width}-bit integer, rounding toward zero.",
                &base[10..]
            ),
            "Saturates at the integer limits instead of trapping; NaN becomes zero.".into(),
        ),
        _ if base.starts_with("trunc_") => (
            format!(
                "Convert {} to a {signed} {width}-bit integer, rounding toward zero.",
                &base[6..]
            ),
            "Traps on NaN, infinity, or an out-of-range truncated result.".into(),
        ),
        _ if base.starts_with("convert_") => (
            format!("Convert a {signed} {} integer to {ty}.", &base[8..]),
            "This converts the numeric value, not its bits. Rounding can lose integer precision."
                .into(),
        ),
        _ => return None,
    };
    let comparison = matches!(base, "eqz" | "eq" | "ne" | "lt" | "gt" | "le" | "ge");
    let out = if comparison { "i32" } else { ty };
    let stack = if arity == 1 {
        format!("[…, value] → […, result:{out}]")
    } else {
        format!("[…, a, b] → […, result:{out}]")
    };
    Some(help(summary, stack, note))
}
