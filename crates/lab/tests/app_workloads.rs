//! Run the editable Rust workloads as native instructions on both C1 profiles.
#![cfg(target_os = "macos")]

use c1_cpu::{Config, Cpu};
use c1_isa::{DEFAULT_FEATURES, DIV};
use c1_lab::{Program, Translation};
use std::path::Path;

const STEP_LIMIT: usize = 14_000;

/// Compile once, then exercise the same original Wasm on both profiles.
fn check(file: &str, cases: &[(u32, u32, &[u8])], uses_div: bool) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/apps")
        .join(file);
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("read editable workload {}: {err}", path.display()));
    assert!(source.len() <= 2048, "{file}: example source exceeds 2 KiB");
    let wasm = c1_frontend::compile(&source, true)
        .unwrap_or_else(|err| panic!("compile optimized {file}: {err:#}"));
    for (profile, features) in [("base", 0), ("extended", DEFAULT_FEATURES)] {
        for &(input, expected, written) in cases {
            let case = format!("{file}({input}) [{profile}]");
            let program = Program::translate(
                wasm.clone(),
                true,
                "run",
                &[input.to_string()],
                features,
                Translation::Portable,
            )
            .unwrap_or_else(|err| panic!("{case}: translate: {err:#}"));
            let image = &program.image;
            assert_eq!(image.memories.len(), 1, "{case}: expected one memory");
            assert!(
                (1..=2).contains(&image.memories[0].min),
                "{case}: initial memory must be 1–2 pages"
            );
            if uses_div {
                // Only the extended profile should contain a native DIV instruction.
                assert_eq!(
                    image.words.iter().any(|&word| {
                        c1_isa::validate_word(word, DEFAULT_FEATURES)
                            && !c1_isa::validate_word(word, DEFAULT_FEATURES & !DIV)
                    }),
                    features & DIV != 0,
                    "{case}: expected profile-specific division lowering",
                );
            }
            let mut cpu = Cpu::with_config(
                image,
                &program.entry,
                &program.args,
                Config {
                    features,
                    ..Config::default()
                },
            )
            .unwrap_or_else(|err| panic!("{case}: instantiate: {err}"));
            let has_output =
                |memory: &[u8]| memory.windows(written.len()).any(|part| part == written);
            if !written.is_empty() {
                assert!(
                    !has_output(&cpu.memories[0]),
                    "{case}: output already present before execution"
                );
            }
            let mut steps = 0;
            while cpu.result.is_none() && steps < STEP_LIMIT {
                cpu.step()
                    .unwrap_or_else(|fault| panic!("{case}: step {steps}: {fault}"));
                steps += 1;
            }
            assert!(
                steps < STEP_LIMIT,
                "{case}: reached {STEP_LIMIT} native steps"
            );
            assert_eq!(
                cpu.result.as_deref(),
                Some([u64::from(expected)].as_slice()),
                "{case}: wrong result after {steps} native steps"
            );
            if !written.is_empty() {
                assert!(
                    has_output(&cpu.memories[0]),
                    "{case}: missing written bytes {written:?}"
                );
            }
            eprintln!("{case}: {steps} native steps");
        }
    }
}

/// Decimal fields survive in memory; the caller sets the divisor on either profile.
#[test]
fn parser_divides_decoded_fields_by_a_runtime_input() {
    const ROW: &[u8] = &[12, 0, 0, 0, 7, 0, 0, 0, 31, 0, 0, 0, 10, 0, 0, 0];
    check(
        "parser.rs",
        &[(3, 20, ROW), (4, 15, ROW), (0, 60, ROW)],
        true,
    );
}

/// Encode full and partial runs into count-byte pairs; an empty prefix encodes nothing.
#[test]
fn compressor_encodes_the_requested_prefix() {
    const FULL: &[u8] = b"\x04A\x03B\x02C\x01D\x04A";
    const PREFIX: &[u8] = b"\x04A\x02B";
    check(
        "compress.rs",
        &[
            (14, 10, FULL),
            (7, 4, b"\x04A\x03B"),
            (6, 4, PREFIX),
            (0, 0, b""),
            (100, 10, FULL),
        ],
        false,
    );
}

/// Lookups distinguish updated, unchanged, deleted, and never-present keys.
#[test]
fn database_updates_and_deletes_before_looking_up_a_key() {
    const ROWS: &[u8] = &[
        3, 0, 0, 0, 12, 0, 0, 0, 7, 0, 0, 0, 25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    check(
        "database.rs",
        &[
            (7, 25, ROWS),
            (3, 12, ROWS),
            (9, 0, ROWS),
            (99, 0, ROWS),
            (0, 0, ROWS),
        ],
        false,
    );
}
