//! Real-toolchain checks for snippet exports, source stepping, and macOS containment.
//!
//! Embedded source strings deliberately fix line numbers for DWARF assertions.
//! These tests require the installed Wasm target and exercise the kernel sandbox,
//! not a mocked compiler process.

#![cfg(target_os = "macos")]

use c1_frontend::compile;
use wasmparser::{ExternalKind, Operator, Parser, Payload, Validator};

/// Loop and second export with stable line numbers for instruction-location checks.
const LOOP: &str = "pub fn run(mut n: i32) -> i32 {\n    let mut total = 0i32;\n    while n > 0 {\n        total = total.wrapping_mul(n).wrapping_add(n);\n        n = n.wrapping_sub(1);\n    }\n    total\n}\npub fn flip(n: i32) -> i32 { n ^ 3 }\n";

/// Debug output retains the loop and exports without pulling in arithmetic helpers.
#[test]
fn debug_compiles_a_small_loop_and_exports_both_functions() {
    let wasm = compile(LOOP, false).unwrap();
    Validator::new().validate_all(&wasm).unwrap();
    let mut exports = Vec::new();
    let mut functions = 0;
    let mut has_loop = false;
    for payload in Parser::new(0).parse_all(&wasm) {
        match payload.unwrap() {
            Payload::ExportSection(section) => {
                for export in section {
                    let export = export.unwrap();
                    if export.kind == ExternalKind::Func {
                        exports.push(export.name);
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                functions += 1;
                for op in body.get_operators_reader().unwrap() {
                    has_loop |= matches!(op.unwrap(), Operator::Loop { .. });
                }
            }
            _ => {}
        }
    }
    exports.sort_unstable();
    assert_eq!(exports, ["flip", "run"]);
    assert_eq!(
        functions, 2,
        "wrapping math should not pull in helper functions"
    );
    assert!(has_loop);
}

/// Both optimization modes map real instruction offsets and terminate source ranges.
#[test]
fn line_rows_use_absolute_instruction_offsets_and_original_lines() {
    for optimized in [false, true] {
        let wasm = compile(LOOP, optimized).unwrap();
        let lines = c1_frontend::lines(&wasm).unwrap();
        let mut exports = std::collections::BTreeMap::new();
        let bodies: Vec<_> = Parser::new(0)
            .parse_all(&wasm)
            .filter_map(|section| match section.unwrap() {
                Payload::CodeSectionEntry(body) => Some(body),
                Payload::ExportSection(section) => {
                    for export in section {
                        let export = export.unwrap();
                        if export.kind == ExternalKind::Func {
                            exports.insert(export.name, export.index as usize);
                        }
                    }
                    None
                }
                _ => None,
            })
            .collect();
        let at = |offset: u64| {
            lines
                .range(..=usize::try_from(offset).unwrap())
                .next_back()
                .map(|(_, &line)| line)
        };
        let run_body = &bodies[exports["run"]];
        let flip_body = &bodies[exports["flip"]];
        let flip = flip_body
            .get_operators_reader()
            .unwrap()
            .into_iter_with_offsets()
            .map(Result::unwrap)
            .find_map(|(op, offset)| matches!(op, Operator::I32Xor).then_some(offset))
            .unwrap();
        assert_eq!(
            at(flip),
            Some(9),
            "mode={optimized}, xor at {flip}: {lines:?}"
        );
        assert_eq!(at(flip_body.range().end), Some(0));
        let run = run_body.range();
        assert!(
            lines
                .range(usize::try_from(run.start).unwrap()..usize::try_from(run.end).unwrap())
                .any(|(_, &line)| (2..=7).contains(&line)),
            "mode={optimized}: {lines:?}"
        );
    }
}

/// Missing debug data is distinct from malformed Wasm, which must report an error.
#[test]
fn no_debug_sections_means_no_source_lines() {
    let wasm = wat::parse_str("(module (func (export \"run\")))").unwrap();
    assert!(c1_frontend::lines(&wasm).unwrap().is_empty());
    assert!(c1_frontend::lines(b"not Wasm").is_err());
}

/// Inlined wrapping arithmetic steps through user expressions rather than library lines.
#[test]
fn wrapping_intrinsics_step_at_pasted_call_sites() {
    let wasm = compile(
        "pub fn run(n: i32) -> i32 {\n    let x = n.wrapping_add(1);\n    x.wrapping_mul(n)\n}",
        false,
    )
    .unwrap();
    let lines = c1_frontend::lines(&wasm).unwrap();
    let body = Parser::new(0)
        .parse_all(&wasm)
        .find_map(|payload| match payload.unwrap() {
            Payload::CodeSectionEntry(body) => Some(body),
            _ => None,
        })
        .unwrap();
    let mut arithmetic = Vec::new();
    for op in body
        .get_operators_reader()
        .unwrap()
        .into_iter_with_offsets()
    {
        let (op, offset) = op.unwrap();
        if matches!(op, Operator::I32Add | Operator::I32Mul) {
            arithmetic.push(
                lines
                    .range(..=offset as usize)
                    .next_back()
                    .map(|(_, &line)| line),
            );
        }
    }
    assert_eq!(arithmetic, [Some(2), Some(3)], "{lines:?}");
}

/// Compiler diagnostics hide the injected prelude's shift in source line numbers.
#[test]
fn invalid_rust_reports_the_pasted_line() {
    let error = compile("\npub fn run() -> i32 { nope }", false)
        .unwrap_err()
        .to_string();
    assert!(error.contains("snippet.rs:2:"), "{error}");
    assert!(error.contains("cannot find value `nope`"), "{error}");
}

/// Source-level target features cannot bypass the frontend's output profile check.
#[test]
fn explicitly_requested_simd_is_not_returned() {
    let result = compile(
        "#[target_feature(enable = \"simd128\")]\n\
        pub fn run(x: i32) -> i32 {\n\
            use core::arch::wasm32::*;\n\
            i32x4_extract_lane::<0>(i32x4_splat(x))\n\
        }",
        false,
    );
    let Err(error) = result else {
        panic!("frontend returned a module using SIMD");
    };
    assert!(
        error.to_string().contains("outside the C1 Wasm profile"),
        "{error:#}"
    );
}

/// All three include macros are denied access to a harmless external fixture.
#[test]
fn sandbox_denies_include_outside_the_private_compile_directory() {
    use std::io::Write;

    let mut fixture = tempfile::NamedTempFile::new().unwrap();
    let marker = "harmless_c1_fixture_marker";
    writeln!(fixture, "compile_error!(\"{marker}\");").unwrap();
    let path = fixture.path().canonicalize().unwrap();
    for statement in [
        format!("include!({path:?});"),
        format!("compile_error!(include_str!({path:?}));"),
        format!("pub fn run() -> usize {{ include_bytes!({path:?}).len() }}"),
    ] {
        let error = compile(&statement, false).unwrap_err().to_string();
        assert!(
            !error.contains(marker),
            "fixture contents reached diagnostics"
        );
        assert!(
            error.contains("Operation not permitted") || error.contains("Permission denied"),
            "{error}"
        );
    }
}

/// Compile-time environment inspection cannot observe the host's HOME or PATH.
#[test]
fn compiler_does_not_inherit_home_or_path() {
    let snippet = r#"
        const _: () = assert!(option_env!("HOME").is_none());
        const _: () = assert!(option_env!("PATH").is_none());
        pub fn run() -> i32 { 42 }
    "#;
    compile(snippet, false).unwrap();
}

/// Source exceeding the byte cap fails at the frontend boundary.
#[test]
fn oversized_source_is_rejected_before_compiling() {
    let error = compile(&" ".repeat(64 * 1024 + 1), false).unwrap_err();
    assert!(error.to_string().contains("exceeds 64 KiB"));
}

/// Export scanning ignores fake declarations in literals, comments, and restricted helpers.
#[test]
fn wrapping_preserves_rust_comments_literals_and_restricted_visibility() {
    let snippet = r##"
        /* pub fn pretend() { /* nested */ } */
        const TEXT: &str = r#"} pub fn pretend() {} {"#;
        const CLOSE: char = '}';
        pub(crate) fn helper<'a>(value: &'a str) -> i32 {
            value.len() as i32 + CLOSE as i32
        }
        pub /* export only this */ fn run() -> i32 { helper(TEXT) }
    "##;
    let wasm = compile(snippet, false).unwrap();
    let exports = Parser::new(0)
        .parse_all(&wasm)
        .find_map(|payload| match payload.unwrap() {
            Payload::ExportSection(exports) => Some(exports),
            _ => None,
        })
        .unwrap();
    let names: Vec<_> = exports
        .into_iter()
        .map(Result::unwrap)
        .filter(|export| export.kind == ExternalKind::Func)
        .map(|export| export.name)
        .collect();
    assert_eq!(names, ["run"]);
}
