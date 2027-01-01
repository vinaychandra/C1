//! Keep the board's memory and yield imports separate from portable translation.
use c1_isa::DEFAULT_FEATURES;

/// Verify the reason for refusal so an unrelated parse failure cannot pass.
fn reject(wat: &str, features: u64, expected: &str) {
    let bytes = wat::parse_str(wat).unwrap();
    let error = c1_translate::board::translate(&bytes, features).unwrap_err();
    assert!(error.to_string().contains(expected), "{wat}: {error:#}");
}

/// Require the exact resource shape before binding either guest.
#[test]
fn rejects_memory_contract_mismatches() {
    for declaration in [
        "",
        "(memory 1)",
        "(memory 3)",
        "(memory 2 3)",
        "(memory 2) (memory 2)",
        r#"(import "other" "memory" (memory 2 2))"#,
        r#"(import "board" "other" (memory 2 2))"#,
        r#"(import "board" "memory" (memory 2))"#,
        r#"(import "board" "memory" (memory 1 2))"#,
        r#"(import "board" "memory" (memory 2 3))"#,
        r#"(import "board" "memory" (memory 2 2)) (memory 2)"#,
        r#"(import "board" "memory" (memory 2 2)) (import "board" "memory" (memory 2 2))"#,
    ] {
        reject(
            &format!("(module {declaration})"),
            DEFAULT_FEATURES,
            "board memory",
        );
    }
}

/// A memory binding does not grant startup or table privileges.
#[test]
fn rejects_ambient_resources_and_start_even_without_yield() {
    for section in [
        "(table 1 funcref)",
        "(data (i32.const 0) \"x\")",
        "(data \"x\")",
        "(data (i32.const 0) \"\")",
        "(elem declare func)",
        "(func $start) (start $start)",
    ] {
        reject(
            &format!("(module (memory 2) {section})"),
            DEFAULT_FEATURES,
            "board",
        );
    }
}

/// A second import cannot alias the admitted yield operation.
#[test]
fn rejects_duplicate_yield_imports() {
    reject(
        r#"(module
        (import "c1" "context_yield" (func (result i32)))
        (import "c1" "context_yield" (func (result i32)))
        (memory 2))"#,
        DEFAULT_FEATURES,
        "board",
    );
}

/// Private-memory helpers are not correct for a live window.
#[test]
fn rejects_owned_only_bulk_fallback_including_dead_code() {
    for op in ["memory.copy", "memory.fill"] {
        for prefix in ["", "unreachable"] {
            reject(
                &format!(
                    "(module (memory 2) (func {prefix}
                i32.const 0 i32.const 0 i32.const 0 {op}))"
                ),
                0,
                "board",
            );
        }
    }
}

/// A board window does not implement the Wasm threads memory model.
#[test]
fn rejects_threads_and_memory64() {
    for body in [
        "(memory i64 2 2)",
        "(memory 2 2 shared)",
        "(memory 2) (func atomic.fence)",
        "(memory 2) (func i32.const 0 i32.atomic.load drop)",
    ] {
        assert!(
            c1_translate::board::translate(
                &wat::parse_str(format!("(module {body})")).unwrap(),
                DEFAULT_FEATURES
            )
            .is_err(),
            "{body}"
        );
    }
}

/// Check both allowed import orders and the local declaration form.
#[test]
fn accepts_definitions_and_import_order_without_rewriting() {
    for memory in [
        "(memory 2)",
        "(memory 2 2)",
        r#"(import "board" "memory" (memory 2 2))"#,
    ] {
        for yield_import in ["", r#"(import "c1" "context_yield" (func (result i32)))"#] {
            let bytes = wat::parse_str(format!(
                r#"(module {yield_import} {memory}
                (export "memory" (memory 0))
                (func (export "run") (result i32)
                    i32.const 65536 i32.const 7 i32.store
                    i32.const 65536 i32.load))"#
            ))
            .unwrap();
            let image = c1_translate::board::translate(&bytes, 0).unwrap();
            assert_eq!(image.memories.len(), 1);
            assert_eq!(image.memories[0].min, 2);
            assert_eq!(image.exports["run"], usize::from(!yield_import.is_empty()));
            assert_eq!(image.required, 0);
            assert!(!image.requires_owned_memory);
            for op in &image.wasm {
                if op.text.starts_with("i32.store") {
                    assert_eq!(bytes[op.offset], 0x36);
                }
                if op.text.starts_with("i32.load") {
                    assert_eq!(bytes[op.offset], 0x28);
                }
            }
        }
    }
}

/// Native bulk instructions operate through real bindings rather than private helpers.
#[test]
fn permits_native_bulk_but_not_owned_only_helpers() {
    let bytes = wat::parse_str(
        r#"(module (import "board" "memory" (memory 2 2))
        (func i32.const 0 i32.const 1 i32.const 4 memory.fill
              i32.const 8 i32.const 0 i32.const 4 memory.copy))"#,
    )
    .unwrap();
    let image = c1_translate::board::translate(&bytes, c1_isa::BULK).unwrap();
    assert_eq!(image.required, c1_isa::BULK);
    assert!(!image.requires_owned_memory);
}

/// Restrict yield to its declared type and direct use.
#[test]
fn rejects_other_imports_and_yield_signature_or_escape_mismatches() {
    for import in [
        r#"(import "env" "context_yield" (func (result i32)))"#,
        r#"(import "c1" "context_switch" (func (param i64) (result i32)))"#,
        r#"(import "c1" "context_yield" (func))"#,
        r#"(import "c1" "context_yield" (func (param i32) (result i32)))"#,
        r#"(import "c1" "context_yield" (func (result i64)))"#,
        r#"(import "c1" "context_yield" (global i32))"#,
        r#"(import "board" "memory" (table 2 funcref))"#,
    ] {
        let bytes = wat::parse_str(format!("(module {import} (memory 2))")).unwrap();
        assert!(
            c1_translate::board::translate(&bytes, DEFAULT_FEATURES).is_err(),
            "{import}"
        );
    }
    for escape in [
        r#"(export "yield" (func 0))"#,
        "(func (result i32) return_call 0)",
        "(func (result i32) unreachable return_call 0)",
        "(global funcref (ref.func 0))",
    ] {
        let bytes = wat::parse_str(format!(
            r#"(module
            (import "c1" "context_yield" (func (result i32)))
            (memory 2) {escape})"#
        ))
        .unwrap();
        assert!(
            c1_translate::board::translate(&bytes, DEFAULT_FEATURES).is_err(),
            "{escape}"
        );
    }
}

/// Resource admission cannot excuse a malformed Wasm module.
#[test]
fn validates_original_module_before_board_admission() {
    // The wrong board name must not hide the original invalid function body.
    let bytes = wat::parse_str(
        r#"(module (import "wrong" "memory" (memory 2 2))
        (func (result i32) i64.const 0))"#,
    )
    .unwrap();
    let error = c1_translate::board::translate(&bytes, DEFAULT_FEATURES).unwrap_err();
    assert!(error.to_string().contains("type mismatch"), "{error:#}");
    for body in ["call 7", "i32.const 0 i32.load 1 drop"] {
        let bytes = wat::parse_str(format!(
            r#"(module
            (import "board" "memory" (memory 2 2)) (func {body}))"#
        ))
        .unwrap();
        assert!(c1_translate::board::translate(&bytes, DEFAULT_FEATURES).is_err());
    }
    assert!(c1_translate::board::translate(b"(module (memory 2))", 0).is_err());
    let bytes = wat::parse_str("(module (memory 2))").unwrap();
    assert!(c1_translate::board::translate(&bytes, 1 << 63).is_err());
}

/// Link the imported resource without breaking source-level breakpoints.
#[test]
fn imported_board_memory_preserves_indices_and_source_offsets() {
    let bytes = wat::parse_str(
        r#"(module
        (import "board" "memory" (memory 2 2))
        (import "c1" "context_yield" (func $yield (result i32)))
        (func $read (result i32) i32.const 65536 i32.load)
        (func (export "run") (result i32) call $yield drop call $read))"#,
    )
    .unwrap();
    let image = c1_translate::board::translate(&bytes, DEFAULT_FEATURES).unwrap();
    assert_eq!(image.memories.len(), 1);
    assert_eq!(image.memories[0].min, 2);
    assert_eq!(image.memories[0].max, Some(2));
    assert!(!image.memories[0].wide);
    assert!(!image.memories[0].shared);
    assert!(image.memories[0].data.is_empty());
    assert_eq!(image.exports["run"], 2);
    assert_eq!(image.functions[1].name, "read");
    assert!(image.words.contains(&0xe0310000));
    let load = image
        .wasm
        .iter()
        .find(|op| op.text.starts_with("i32.load"))
        .unwrap();
    assert_eq!(load.function, 1);
    assert_eq!(bytes[load.offset], 0x28);
    assert!(!image.requires_owned_memory);
    assert!(!image.requires_owned_table);
    assert!(c1_translate::translate(&bytes).is_err());
    assert!(
        c1_translate::translate_with_system_imports(&bytes, DEFAULT_FEATURES, &["context_yield"])
            .is_err()
    );
}
