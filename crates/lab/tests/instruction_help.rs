//! Tests [`c1_lab::instruction_help::explain`] on text from the Wasm renderer and C1 disassembler.
//! Coverage scans are paired with checks for precise stack effects and rejection of unknown forms.

use c1_lab::instruction_help::explain;
use std::collections::{BTreeMap, BTreeSet};

/// Requires a summary, a note and an explicit bottom-to-top stack description for a rendered row.
fn documented(native: bool, text: &str) {
    let h = explain(native, text).unwrap_or_else(|| panic!("missing help: {native}: {text}"));
    assert!(!h.summary.is_empty() && !h.note.is_empty(), "{text}");
    assert!(h.stack.starts_with("Bottom → top:"), "{text}: {}", h.stack);
}

/// The table operations use element indices, not byte addresses.
#[test]
fn explain_bulk_table_forms() {
    for text in ["table.grow 0", "table.fill 1", "table.copy 0 1"] {
        documented(false, text);
    }
}

/// The table lookup consumes an index, but the tail call never returns to this frame.
#[test]
fn table_tail_call_explains_the_missing_return() {
    let text = "return_call_indirect table=1 type=2";
    documented(false, text);
    assert!(explain(false, text).unwrap().stack.contains("index"));
}

/// Sweeps encoded words and operand records so recognized rows get help and raw `.word` fallbacks do not.
#[test]
fn every_native_primary_selector_and_extended_variant_is_documented() {
    let mut names = BTreeSet::new();
    let mut check = |word, records: &BTreeMap<u64, u64>| {
        let text = c1_isa::disassemble(word, 0, records);
        if !text.starts_with(".word") {
            documented(true, &text);
            names.insert(text);
        } else {
            assert_eq!(explain(true, &text), None);
        }
    };
    for op in 0..=255u32 {
        for payload in [0, 1, 31, 0x800000] {
            check(op << 24 | payload, &BTreeMap::new());
        }
        for lo in [0, 1, 32, 1 << 63] {
            for hi in [0, 1, 62 << 32] {
                check(op << 24, &BTreeMap::from([(0, lo), (8, hi)]));
            }
        }
    }
    for group in [8, 9, 10] {
        for selector in 0..=255 {
            check(group << 24 | selector << 16, &BTreeMap::new());
        }
    }
    for selector in 0..=255 {
        for form in 0..=255 {
            check(0xe0000000 | selector << 16 | form, &BTreeMap::new());
        }
    }
    for cause in 0..=255 {
        check(0x1f000000 | cause, &BTreeMap::new());
    }
    for variant in 0..63 {
        check(
            0xbf000000,
            &BTreeMap::from([(0, 65536), (8, variant << 32)]),
        );
    }
    println!("Documented {} distinct native rendered rows", names.len());
    assert!(names.len() > 500);
}

/// Translates generated numeric, scalar memory and atomic fixtures to exercise real row spellings in both panes.
#[test]
fn translate_all_numeric_and_memory_operators_through_real_renderer() {
    let mut cases = BTreeMap::new();
    for group in [8, 9, 10] {
        for selector in 0..=255 {
            let word = group << 24 | selector << 16;
            let text = c1_isa::disassemble(word, 0, &BTreeMap::new());
            if !text.starts_with(".word") {
                let (ty, op) = text.split_once('.').unwrap();
                let source = op
                    .split('_')
                    .find(|s| matches!(*s, "i32" | "i64" | "f32" | "f64"))
                    .unwrap_or(ty);
                let prelude =
                    format!("{source}.const 1 ").repeat(c1_isa::numeric::arity(word).unwrap());
                cases.insert(text, (prelude, "drop"));
            }
        }
    }
    for op in (0x40..=0x56).chain(0x80..=0xbe) {
        let text = c1_isa::disassemble(op << 24, 0, &BTreeMap::new());
        let name = text.split_whitespace().next().unwrap();
        let ty = name.split('.').next().unwrap();
        let mut prelude = "i32.const 0 ".to_owned();
        if name.contains("store") || name.contains("rmw") {
            prelude.push_str(&format!("{ty}.const 1 "));
        }
        if name.contains("cmpxchg") {
            prelude.push_str(&format!("{ty}.const 2 "));
        }
        cases.insert(
            name.to_owned(),
            (prelude, if name.contains("store") { "" } else { "drop" }),
        );
    }
    println!(
        "Translated {} live numeric/scalar/atomic forms",
        cases.len()
    );
    for (name, (prelude, cleanup)) in cases {
        let wat = format!("(module (memory 1 1 shared) (func {prelude} {name} {cleanup}))");
        let bytes = wat::parse_str(&wat).unwrap();
        let image = c1_translate::translate(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        for row in &image.wasm {
            documented(false, &row.text);
        }
        for (i, word) in image.words.iter().enumerate() {
            documented(
                true,
                &c1_isa::disassemble(*word, i as u64 * 4, &image.records),
            );
        }
    }
}

/// Checks help for rendered control, reference and bulk forms, including markers absent from native code.
#[test]
fn rendered_non_numeric_wasm_forms_and_erased_markers_are_documented() {
    let bodies = [
        "nop i32.const 1 local.set 0 local.get 0 local.tee 0 drop",
        "i32.const 1 i32.const 2 i32.const 0 select drop",
        "i32.const 1 i32.const 2 i32.const 0 select (result i32) drop",
        "block loop br 1 end end",
        "block i32.const 0 br_if 0 i32.const 0 br_table 0 0 end",
        "i32.const 1 if nop else nop end",
        "block (result i32) i32.const 1 end drop",
        "call 0 return_call 0",
        "return",
        "global.get 0 global.set 0",
        "memory.size drop i32.const 0 memory.grow drop",
        "i32.const 0 table.get 0 drop i32.const 0 ref.null func table.set 0 table.size 0 drop",
        "ref.null extern ref.is_null drop ref.func 0 drop",
        "i32.const 0 i32.const 0 i32.const 0 memory.fill",
        "i32.const 0 i32.const 0 i32.const 0 memory.copy",
        "i32.const 0 i32.const 0 i32.const 0 memory.init 0",
        "atomic.fence",
        "f32.const 0 i32.reinterpret_f32 f32.reinterpret_i32 drop f64.const 0 i64.reinterpret_f64 f64.reinterpret_i64 drop",
        "i64.const 1 drop unreachable",
    ];
    let mut seen = BTreeSet::new();
    for body in bodies {
        let wat = format!(
            "(module (memory 1) (table 1 funcref) (global (mut i32) (i32.const 0)) (data \"x\") (elem declare func 0) (func) (func (local i32) {body}))"
        );
        let image = c1_translate::translate(&wat::parse_str(wat).unwrap()).unwrap();
        for row in image.wasm {
            documented(false, &row.text);
            seen.insert(row.text.split_whitespace().next().unwrap().to_owned());
        }
        for (i, word) in image.words.iter().enumerate() {
            documented(
                true,
                &c1_isa::disassemble(*word, i as u64 * 4, &image.records),
            );
        }
    }
    for name in [
        "typed_select",
        "block",
        "loop",
        "if",
        "else",
        "end",
        "return_call",
        "memory.init",
        "ref.func",
        "f64.reinterpret_i64",
    ] {
        assert!(seen.contains(name), "fixture missed {name}");
    }
}

/// Rejects plausible-looking near misses instead of inheriting help from a valid prefix.
#[test]
fn unknown_forms_do_not_acquire_plausible_docs() {
    for (native, text) in [
        (true, ".word 0xffffffff ; illegal"),
        (true, "i32.add.x"),
        (true, "event.read unknown"),
        (true, "call mystery"),
        (false, "i32.load7_u"),
        (false, "i64.atomic.rmw7.add_u"),
        (false, "f32.div_s"),
        (false, "memory.fill.x"),
        (false, "unknown"),
        (false, ""),
    ] {
        assert_eq!(explain(native, text), None, "{text}");
    }
}

/// Pins width and rounding details, operand order for system calls, and missing-record diagnostics.
#[test]
fn precise_gotchas_and_native_system_signatures() {
    assert!(
        explain(true, "jnz 0x0")
            .unwrap()
            .note
            .contains("full 64-bit")
    );
    assert!(
        explain(true, "jz 0x0")
            .unwrap()
            .stack
            .contains("condition:slot")
    );
    assert!(
        explain(true, "select")
            .unwrap()
            .stack
            .contains("condition:slot")
    );
    assert!(
        explain(false, "block (type 0)")
            .unwrap()
            .stack
            .contains("→ […, block parameters…]")
    );
    assert!(explain(false, "i32.div_s").unwrap().note.contains("−1"));
    assert!(
        explain(false, "i64.rem_s")
            .unwrap()
            .note
            .contains("not overflow")
    );
    assert!(
        explain(false, "i32.trunc_sat_f32_u")
            .unwrap()
            .note
            .contains("NaN becomes zero")
    );
    assert!(explain(false, "f64.nearest").unwrap().note.contains("even"));
    assert!(
        explain(false, "i32.load8_s 0 offset=0 align=1")
            .unwrap()
            .note
            .contains("Sign-extends")
    );
    assert!(
        explain(true, "i64.atomic.rmw32.cmpxchg_u.x mem=0, offset=65536")
            .unwrap()
            .stack
            .contains("address, expected, replacement")
    );
    assert!(
        explain(true, "grant.issue")
            .unwrap()
            .stack
            .contains("memory, first, count, recipient, rights")
    );
    assert!(
        explain(true, "context.create")
            .unwrap()
            .stack
            .contains("domain, entry, arguments, stacks, approval")
    );
    assert!(
        explain(true, "event.read instance")
            .unwrap()
            .stack
            .contains("value, status")
    );
    assert!(
        explain(true, "trap 0x0020")
            .unwrap()
            .summary
            .contains("out of bounds")
    );
    assert!(
        explain(true, "trap 0x0030")
            .unwrap()
            .note
            .contains("deficit")
    );
    assert!(
        explain(true, "atomic.x @0x0 ; missing record")
            .unwrap()
            .stack
            .contains("unavailable")
    );
}

/// Requires both stack order and wraparound in the `i32.add` explanation.
#[test]
fn add_explains_operand_order_and_wraparound() {
    let help = explain(false, "i32.add").expect("known instruction");
    assert!(help.summary.contains("Add"));
    assert!(help.stack.contains("a, b"));
    assert!(help.note.contains("wrap"));
    assert_eq!(explain(false, "i32.not_an_instruction"), None);
}
