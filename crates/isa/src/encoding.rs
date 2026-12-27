//! Word transport, candidate encoding checks and record-aware disassembly.
//!
//! [`decode_words_le`] only unpacks bytes; [`validate_word`] checks selectors and
//! feature bits before operand access. [`validate_encoding`] additionally checks
//! producer-owned records, while [`disassemble`] renders them for inspection.
//! PCs and record keys are byte addresses: branch displacements scale by four,
//! whereas P24 record displacements scale by eight from the PC rounded down to eight.

use std::collections::BTreeMap;

/// Format a raw word as eight lowercase hex digits with a `0x` prefix.
pub fn encode_hex_word(word: u32) -> String {
    format!("{word:#010x}")
}

/// Parse exactly eight ASCII hex digits (optional `0x`/`0X`), without ISA validation.
pub fn decode_hex_word(hex: &str) -> Option<u32> {
    let hex = hex
        .strip_prefix("0x")
        .or_else(|| hex.strip_prefix("0X"))
        .unwrap_or(hex);
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// Serialize raw instruction words, excluding records.
pub fn encode_words_le(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Parse a stream of whole little-endian words, without ISA validation.
pub fn decode_words_le(bytes: &[u8]) -> Option<Vec<u32>> {
    let (words, remainder) = bytes.as_chunks::<4>();
    remainder
        .is_empty()
        .then(|| words.iter().copied().map(u32::from_le_bytes).collect())
}

/// Build contiguous mnemonic tables with a shared type prefix.
macro_rules! family {
    ($ty:literal; $($op:ident),+ $(,)?) => {
        &[$(concat!($ty, ".", stringify!($op))),+]
    };
}

/// List integer comparisons in their assigned selector order.
macro_rules! comparisons {
    ($ty:literal) => { family!($ty; eqz, eq, ne, lt_s, lt_u, gt_s, gt_u, le_s, le_u, ge_s, ge_u) };
}
/// List integer arithmetic and bit operations in selector order.
macro_rules! integer_ops {
    ($ty:literal) => { family!($ty; clz, ctz, popcnt, add, sub, mul, div_s, div_u, rem_s, rem_u, and, or, xor, shl, shr_s, shr_u, rotl, rotr) };
}
/// List floating-point operations in selector order for either precision.
macro_rules! float_ops {
    ($ty:literal) => { family!($ty; abs, neg, ceil, floor, trunc, nearest, sqrt, add, sub, mul, div, min, max, copysign) };
}
/// List trapping conversions by source precision, then signedness.
macro_rules! truncs {
    ($ty:literal) => { family!($ty; trunc_f32_s, trunc_f32_u, trunc_f64_s, trunc_f64_u) };
}
/// List saturating conversions in the same source order as trapping conversions.
macro_rules! saturating_truncs {
    ($ty:literal) => { family!($ty; trunc_sat_f32_s, trunc_sat_f32_u, trunc_sat_f64_s, trunc_sat_f64_u) };
}

/// Resolve a contiguous selector table without admitting values below its base.
/// These tables are allowlists; gaps do not inherit WebAssembly opcodes.
fn lookup(value: u16, first: u16, names: &[&'static str]) -> Option<&'static str> {
    names.get(usize::from(value.checked_sub(first)?)).copied()
}

/// Resolve an assigned numeric selector only when its required features are enabled.
fn numeric_name(op: u16, selector: u16, features: u64) -> Option<&'static str> {
    if op != 8 && features & crate::FP == 0 {
        return None;
    }
    match op {
        8 => match selector {
            0x45..=0x4f => lookup(selector, 0x45, comparisons!("i32")),
            0x50..=0x5a => lookup(selector, 0x50, comparisons!("i64")),
            0x6d..=0x70 | 0x7f..=0x82 if features & crate::DIV == 0 => None,
            0x67..=0x78 => lookup(selector, 0x67, integer_ops!("i32")),
            0x79..=0x8a => lookup(selector, 0x79, integer_ops!("i64")),
            0xa7 => Some("i32.wrap_i64"),
            0xac..=0xad => lookup(selector, 0xac, family!("i64"; extend_i32_s, extend_i32_u)),
            0xc0..=0xc1 => lookup(selector, 0xc0, family!("i32"; extend8_s, extend16_s)),
            0xc2..=0xc4 => lookup(
                selector,
                0xc2,
                family!("i64"; extend8_s, extend16_s, extend32_s),
            ),
            _ => None,
        },
        9 => match selector {
            0x5b..=0x60 => lookup(selector, 0x5b, family!("f32"; eq, ne, lt, gt, le, ge)),
            0x61..=0x66 => lookup(selector, 0x61, family!("f64"; eq, ne, lt, gt, le, ge)),
            0x8b..=0x98 => lookup(selector, 0x8b, float_ops!("f32")),
            0x99..=0xa6 => lookup(selector, 0x99, float_ops!("f64")),
            0xa8..=0xab => lookup(selector, 0xa8, truncs!("i32")),
            0xae..=0xb1 => lookup(selector, 0xae, truncs!("i64")),
            0xb2..=0xb6 => lookup(
                selector,
                0xb2,
                family!("f32"; convert_i32_s, convert_i32_u, convert_i64_s, convert_i64_u, demote_f64),
            ),
            0xb7..=0xbb => lookup(
                selector,
                0xb7,
                family!("f64"; convert_i32_s, convert_i32_u, convert_i64_s, convert_i64_u, promote_f32),
            ),
            _ => None,
        },
        10 => match selector {
            0..=3 => lookup(selector, 0, saturating_truncs!("i32")),
            4..=7 => lookup(selector, 4, saturating_truncs!("i64")),
            _ => None,
        },
        _ => None,
    }
}

/// Name assigned checked-request forms without accepting reserved gaps.
fn request_name(form: u16) -> Option<&'static str> {
    match form {
        0x01..=0x04 => lookup(
            form,
            0x01,
            &["domain.create", "auth.grant", "auth.drop", "domain.retire"],
        ),
        0x10..=0x13 => lookup(
            form,
            0x10,
            &[
                "image.seal",
                "instance.bind",
                "bind.replace",
                "object.retire",
            ],
        ),
        0x20..=0x23 => lookup(
            form,
            0x20,
            &[
                "context.create",
                "context.release",
                "stack.extend",
                "route.bind",
            ],
        ),
        0x30..=0x34 => lookup(
            form,
            0x30,
            &[
                "memory.publish",
                "table.back",
                "page.surrender",
                "page.reacquire",
                "map.publish",
            ],
        ),
        0x40..=0x44 => lookup(
            form,
            0x40,
            &[
                "grant.issue",
                "grant.delegate",
                "window.map",
                "window.release",
                "grant.revoke",
            ],
        ),
        0x50..=0x51 => lookup(form, 0x50, &["fault.accept", "fault.resolve"]),
        0x60..=0x61 => lookup(form, 0x60, &["device.assign", "device.withdraw"]),
        _ => None,
    }
}

/// Resolve system selectors together with their permitted low-word forms.
fn system_name(selector: u16, form: u16) -> Option<&'static str> {
    match (selector, form) {
        (0, 0) => Some("wait"),
        (1, 0) => Some("ie.exchange"),
        (3, 0) => Some("context.switch"),
        (0x14, 0) => Some("cpu.info"),
        (0x30, _) => request_name(form),
        (0x31, _) => lookup(
            form,
            0,
            &["yield", "exit", "irq.return", "irq.schedule", "irq.retry"],
        ),
        (0x32, _) => lookup(
            form,
            0,
            &[
                "event.read cause",
                "event.read info_0",
                "event.read info_1",
                "event.read occurrence",
                "event.read worker",
                "event.read instance",
            ],
        ),
        (0x33, _) => lookup(
            form,
            0,
            &[
                "device.read8",
                "device.read16",
                "device.read32",
                "device.read64",
                "device.write8",
                "device.write16",
                "device.write32",
                "device.write64",
            ],
        ),
        _ => None,
    }
}

/// Binding-operation order shared by inline and record-based encodings.
const BINDINGS: &[&str] = &[
    "local.get",
    "local.set",
    "local.tee",
    "binding.get",
    "global.get.direct",
    "global.set.direct",
    "global.get.indirect",
    "global.set.indirect",
    "table.get",
    "table.set",
    "table.size",
    "memory.size",
];
/// Scalar load/store order shared by inline and extended memory operands.
const SCALAR: &[&str] = &[
    "i32.load",
    "i64.load",
    "f32.load",
    "f64.load",
    "i32.load8_s",
    "i32.load8_u",
    "i32.load16_s",
    "i32.load16_u",
    "i64.load8_s",
    "i64.load8_u",
    "i64.load16_s",
    "i64.load16_u",
    "i64.load32_s",
    "i64.load32_u",
    "i32.store",
    "i64.store",
    "f32.store",
    "f64.store",
    "i32.store8",
    "i32.store16",
    "i64.store8",
    "i64.store16",
    "i64.store32",
];
/// Bulk memory operation order used by both operand forms.
const BULK_MEMORY: &[&str] = &["memory.fill", "memory.copy", "memory.init"];
/// Low 24 instruction bits, excluding the primary opcode byte.
const PAYLOAD: u32 = 0xff_ffff;

/// Sign-extend the low 24 bits for immediate constants and relative displacements.
fn signed_payload(word: u32) -> i64 {
    i64::from(((word << 8) as i32) >> 8)
}

/// Size in bytes of a narrow or wide global value.
fn global_width(wide: bool) -> u64 {
    if wide { 8 } else { 4 }
}

/// Require value-width alignment for direct globals and eight-byte alignment for pointers.
fn global_aligned(indirect: bool, wide: bool, offset: u64) -> bool {
    offset.is_multiple_of(global_width(indirect || wide))
}

/// Admit only synchronous causes that software TRAP is allowed to raise.
fn trap_cause(cause: u32) -> bool {
    // Assigned synchronous causes only; a software trap cannot forge a physical fault.
    matches!(cause, 0 | 2..=3 | 0x10..=0x12 | 0x20..=0x24 | 0x30..=0x31 | 0x40..=0x42)
}

/// Validate word-local fields and select a base mnemonic without reading operands.
fn mnemonic(word: u32, features: u64) -> Option<&'static str> {
    let op = (word >> 24) as u16;
    let p = word & PAYLOAD;
    let z = p == 0;
    let selector = (p >> 16) as u16;
    Some(match op {
        0x01 if z => "nop",
        0x02 if !z => "drop",
        0x03 if z => "select",
        0x04 => "i32.const",
        0x05 => "i64.const",
        0x06 => "const",
        0x07 => "drop",
        8..=10 if word as u16 == 0 => return numeric_name(op, selector, features),
        0x10 | 0x13 => "jmp",
        0x11 => "jz",
        0x12 => "jnz",
        0x16 if p <= 1 => "return",
        0x17 | 0x2f => "return.placed",
        0x18 | 0x1c => "call local",
        0x1a if z => "call stack",
        0x1e if z => "unreachable",
        0x1f if trap_cause(p) => "trap",
        0x24..=0x27 if !global_aligned(op >= 0x26, p >> 23 != 0, u64::from(p & 0x7f_ffff)) => {
            return None;
        }
        0x20..=0x2b => return lookup(op, 0x20, BINDINGS),
        0x2c => "breakpoint",
        0x2d | 0x2e => "stack.move",
        0x30..=0x3b => return lookup(op, 0x30, BINDINGS),
        0x3c if p <= 31 => "locals.zero",
        0x3d if !z => "locals.reserve",
        0x3e | 0x5d => "table.store.cap",
        0x3f | 0x5e => "table.set.size",
        0x40..=0x56 => return lookup(op, 0x40, SCALAR),
        0x57 | 0x58 => "tail_check local",
        0x59 if z => "tail_check stack",
        0x5a | 0x5b => "tail_call.placed local",
        0x5c if z => "tail_call.placed stack",
        0x60..=0x76 => return lookup(op, 0x60, SCALAR),
        0x80..=0xbf => "atomic",
        0xc0 if z => "atomic.fence",
        0xc1..=0xc3 if features & crate::BULK != 0 => return lookup(op, 0xc1, BULK_MEMORY),
        0xc4..=0xc6 if features & crate::BULK != 0 => return lookup(op, 0xc4, BULK_MEMORY),
        0xe0 => return system_name(selector, word as u16),
        _ => return None,
    })
}

/// Name an atomic variant in the validated range 0 through 62.
/// Each operation has seven width forms, including unsigned narrow loads and RMWs.
fn atomic_name(variant: usize) -> String {
    let operation = variant / 7;
    let (ty, suffix) = [
        ("i32", "8"),
        ("i32", "16"),
        ("i32", ""),
        ("i64", "8"),
        ("i64", "16"),
        ("i64", "32"),
        ("i64", ""),
    ][variant % 7];
    let op = [
        "load", "store", "add", "sub", "and", "or", "xor", "xchg", "cmpxchg",
    ][operation];
    match operation {
        0 if !suffix.is_empty() => format!("{ty}.atomic.load{suffix}_u"),
        0 | 1 => format!("{ty}.atomic.{op}{suffix}"),
        _ if suffix.is_empty() => format!("{ty}.atomic.rmw.{op}"),
        _ => format!("{ty}.atomic.rmw{suffix}.{op}_u"),
    }
}

/// Validate fields in the instruction word only, before any operand access.
pub fn validate_word(word: u32, features: u64) -> bool {
    mnemonic(word, features).is_some()
}

/// Resolve a signed instruction-unit displacement from an aligned byte PC, without wrapping.
/// Displacement zero targets `pc` itself, not the following instruction.
pub fn branch_target(pc: u64, displacement: i64) -> Option<u64> {
    if pc & 3 != 0 {
        return None;
    }
    u64::try_from(i128::from(pc) + i128::from(displacement) * 4).ok()
}

/// Record span in bytes for extended primaries, or `None` for inline operands.
fn record_bytes(op: u32) -> Option<u64> {
    match op {
        0x2e | 0x60..=0x76 | 0xbf => Some(16),
        6 | 7 | 0x13 | 0x1c | 0x2f..=0x3b | 0x58 | 0x5b | 0x5d | 0x5e | 0xc4..=0xc6 => Some(8),
        _ => None,
    }
}

/// Resolve a P24 word's record address, checking PC alignment and the last byte of the record.
/// The signed low 24 bits count eight-byte cells from `pc` rounded down to eight bytes.
/// Check target feature support separately with [`validate_word`] before fetching a record.
pub fn record_address(word: u32, pc: u64) -> Option<u64> {
    let bytes = record_bytes(word >> 24)?;
    if pc & 3 != 0 {
        return None;
    }
    let address = (pc & !7).checked_add_signed(signed_payload(word) * 8)?;
    address.checked_add(bytes - 1)?;
    Some(address)
}

/// Preserve the raw word in the diagnostic for an invalid encoding.
fn illegal(word: u32) -> String {
    format!(".word {} ; illegal", encode_hex_word(word))
}

/// Check the producer's final records, including padding that hardware may ignore.
/// Unlike instruction fetch, this operates only on the producer's private image.
pub fn validate_encoding(word: u32, pc: u64, features: u64, records: &BTreeMap<u64, u64>) -> bool {
    if !validate_word(word, features) || !pc.is_multiple_of(4) {
        return false;
    }
    let op = word >> 24;
    let Some(bytes) = record_bytes(op) else {
        return !matches!(op, 0x10..=0x12) || branch_target(pc, signed_payload(word)).is_some();
    };
    let Some(address) = record_address(word, pc) else {
        return false;
    };
    let Some(&lo) = records.get(&address) else {
        return false;
    };
    let hi = if bytes == 16 {
        let Some(&hi) = records.get(&(address + 8)) else {
            return false;
        };
        hi
    } else {
        0
    };
    valid_record(op, pc, lo, hi)
}

/// Mask for a 34-bit stack-slot depth in an extended stack move record.
const DEPTH: u64 = (1 << 34) - 1;

/// Check record fields and producer padding, including extended branch address range.
/// `lo` and `hi` are successive eight-byte cells; `hi` is zero for one-cell records.
fn valid_record(op: u32, pc: u64, lo: u64, hi: u64) -> bool {
    match op {
        0x07 => lo != 0,
        0x13 => branch_target(pc, lo as i64).is_some(),
        0x2e => lo >> 39 == 0 && hi <= DEPTH,
        0x2f | 0x3b | 0xc4 => lo >> 32 == 0,
        0x34..=0x37 => global_aligned(op >= 0x36, lo >> 63 != 0, lo & (u64::MAX >> 1)),
        0x60..=0x76 => hi >> 32 == 0,
        0xbf => hi >> 32 <= 62,
        _ => true,
    }
}

/// Render checked record operands, using byte offsets for memory and slot depths for moves.
fn extended_operands(op: u32, name: &str, pc: u64, lo: u64, hi: u64) -> Option<String> {
    if !valid_record(op, pc, lo, hi) {
        return None;
    }
    let name = format!("{name}.x");
    Some(match op {
        0x06 => format!("{name} {lo:#018x}"),
        0x13 => format!("{name} {:#x}", branch_target(pc, lo as i64)?),
        0x2e => {
            format!("{name} {}, {hi}, {}", lo & DEPTH, (lo >> 34) + 1)
        }
        0x34..=0x37 => {
            let wide = lo >> 63 != 0;
            let offset = lo & (u64::MAX >> 1);
            format!("{name} width={}, offset={offset}", global_width(wide))
        }
        0x60..=0x76 => format!("{name} mem={hi}, offset={lo}"),
        0xbf => {
            let variant = (hi >> 32) as usize;
            format!("{}.x mem={}, offset={lo}", atomic_name(variant), hi as u32)
        }
        0xc5 => format!("{name} dst_mem={}, src_mem={}", lo >> 32, lo as u32),
        0xc6 => format!("{name} mem={}, data={}", lo >> 32, lo as u32),
        _ => format!("{name} {lo}"),
    })
}

/// Fetch record cells for display, distinguishing an absent cell from invalid contents.
fn disassemble_record(
    word: u32,
    name: &str,
    pc: u64,
    bytes: u64,
    records: &BTreeMap<u64, u64>,
) -> String {
    let Some(address) = record_address(word, pc) else {
        return illegal(word);
    };
    let missing = |at| format!("{name}.x @{at:#x} ; missing record");
    let Some(&lo) = records.get(&address) else {
        return missing(address);
    };
    let hi = if bytes == 16 {
        let Some(&hi) = records.get(&(address + 8)) else {
            return missing(address + 8);
        };
        hi
    } else {
        0
    };
    extended_operands(word >> 24, name, pc, lo, hi).unwrap_or_else(|| illegal(word))
}

/// Display a C1 word with all candidate features enabled, independent of host support.
/// Malformed encodings render as `.word`; missing records are shown at the absent address.
/// Record padding is checked here as in a serialized image, not as an execution requirement.
pub fn disassemble(word: u32, pc: u64, records: &BTreeMap<u64, u64>) -> String {
    let Some(name) = mnemonic(word, crate::DEFAULT_FEATURES) else {
        return illegal(word);
    };
    let op = word >> 24;
    if let Some(bytes) = record_bytes(op) {
        return disassemble_record(word, name, pc, bytes, records);
    }
    let p = word & PAYLOAD;
    match op {
        1 | 3 | 8..=10 | 0x1a | 0x1e | 0x59 | 0x5c | 0xc0 | 0xe0 => name.into(),
        4 | 5 => format!("{name} {}", signed_payload(word)),
        0x10..=0x12 => match branch_target(pc, signed_payload(word)) {
            Some(target) => format!("{name} {target:#x}"),
            None => illegal(word),
        },
        0x1f => format!("{name} {p:#06x}"),
        0x24..=0x27 => format!(
            "{name} width={}, offset={}",
            global_width(p >> 23 != 0),
            p & 0x7f_ffff
        ),
        0x2d => format!("{name} {}, {}, {}", p >> 14, (p >> 5) & 0x1ff, (p & 31) + 1),
        0x3c => format!("{name} {}", p + 1),
        0x40..=0x56 => format!("{name} mem={}, offset={}", p >> 16, p & 0xffff),
        op @ 0x80..=0xbe => format!(
            "{} mem={}, offset={}",
            atomic_name((op - 0x80) as usize),
            p >> 16,
            p & 0xffff
        ),
        0xc2 => format!("{name} dst_mem={}, src_mem={}", p >> 12, p & 0xfff),
        0xc3 => format!("{name} mem={}, data={}", p >> 12, p & 0xfff),
        _ => format!("{name} {p}"),
    }
}
