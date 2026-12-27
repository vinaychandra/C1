//! Opt-in scalarization executed on the real C1 CPU, not a host vector evaluator.
use c1_cpu::{Config, Cpu};
use c1_isa::Image;
use c1_translate::{relaxed::translate_experimental, translate, translate_with_features};

/// Run an image with base-only C1 and a bounded instruction budget.
fn run(image: &Image, args: &[u64]) -> Vec<u64> {
    let mut cpu = Cpu::with_config(
        image,
        "run",
        args,
        Config {
            features: 0,
            ..Config::default()
        },
    )
    .unwrap();
    for _ in 0..100_000 {
        cpu.step().unwrap();
        if let Some(result) = &cpu.result {
            return result.clone();
        }
    }
    panic!("experimental image did not return");
}

/// Integer splats truncate narrow inputs; extraction observes sign and high lanes.
#[test]
fn splats_extracts_constants_and_vector_tee() {
    for (splat, extract, param, input, expected) in [
        (
            "i8x16",
            "i8x16.extract_lane_s 15",
            "i32",
            0x1234ab,
            0xffffffab,
        ),
        ("i8x16", "i8x16.extract_lane_u 4", "i32", 0x1234ab, 0xab),
        (
            "i16x8",
            "i16x8.extract_lane_s 7",
            "i32",
            0x1234abcd,
            0xffffabcd,
        ),
        ("i16x8", "i16x8.extract_lane_u 2", "i32", 0x1234abcd, 0xabcd),
        (
            "i64x2",
            "i64x2.extract_lane 1",
            "i64",
            0xfedcba9876543210,
            0xfedcba9876543210,
        ),
    ] {
        let bytes = wat::parse_str(format!(
            r#"(module (func (export "run") (param {param}) (result {param}) (local v128)
            local.get 0 {splat}.splat local.tee 1 {extract}))"#
        ))
        .unwrap();
        assert_eq!(
            run(&translate_experimental(&bytes, 0).unwrap(), &[input]),
            vec![expected]
        );
    }
    let bytes = wat::parse_str(
        r#"(module (func (export "run") (result i32 i32 i32 i32) (local v128)
        v128.const i32x4 0x01020304 0x11223344 0x89abcdef 0xfedcba98 local.set 0
        local.get 0 i32x4.extract_lane 0 local.get 0 i32x4.extract_lane 1
        local.get 0 i32x4.extract_lane 2 local.get 0 i32x4.extract_lane 3))"#,
    )
    .unwrap();
    assert_eq!(
        run(&translate_experimental(&bytes, 0).unwrap(), &[]),
        vec![0x01020304, 0x11223344, 0x89abcdef, 0xfedcba98]
    );
}

/// Swizzle uses strict zero for every out-of-range index, a legal relaxed outcome.
#[test]
fn relaxed_swizzle_dynamic_indices_and_bytes() {
    let bytes = wat::parse_str(
        r#"(module (func (export "run") (param i32) (result i32 i32 i32 i32) (local v128)
        local.get 0 i32x4.splat
        v128.const i8x16 0 3 4 7 8 11 12 15 16 31 127 128 255 1 6 14
        i8x16.relaxed_swizzle local.set 1
        local.get 1 i32x4.extract_lane 0 local.get 1 i32x4.extract_lane 1
        local.get 1 i32x4.extract_lane 2 local.get 1 i32x4.extract_lane 3))"#,
    )
    .unwrap();
    let image = translate_experimental(&bytes, 0).unwrap();
    for word in [0x01234567u32, 0xdeadbeef, 0x80ff007f] {
        let data = word.to_le_bytes().repeat(4);
        let expected: Vec<u64> = [
            0usize, 3, 4, 7, 8, 11, 12, 15, 16, 31, 127, 128, 255, 1, 6, 14,
        ]
        .map(|i| data.get(i).copied().unwrap_or(0))
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as u64)
        .collect();
        assert_eq!(run(&image, &[word as u64]), expected);
    }
    // Every byte index is supplied at runtime, with distinct source bytes.
    let bytes = wat::parse_str(
        r#"(module (func (export "run") (param i32) (result i32)
        v128.const i8x16 90 1 2 3 4 5 6 7 8 9 10 11 12 13 14 240
        local.get 0 i8x16.splat i8x16.relaxed_swizzle i8x16.extract_lane_u 15))"#,
    )
    .unwrap();
    let image = translate_experimental(&bytes, 0).unwrap();
    let data = [90u64, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 240];
    for index in 0..256 {
        assert_eq!(
            run(&image, &[index]),
            vec![data.get(index as usize).copied().unwrap_or(0)]
        );
    }
}

/// Scalar constants and mixed local types retain their original bits and indices.
#[test]
fn scalar_constants_and_mixed_local_layout() {
    let bytes = wat::parse_str(
        r#"(module (func (export "run") (param i32) (result i32 i64 f32 f64)
        (local v128 i32 i64 f32 f64)
        local.get 0 i16x8.splat local.set 1
        local.get 1 i16x8.extract_lane_u 6 local.tee 2 local.set 2
        i64.const -9223372036854775808 local.set 3
        f32.const -0 local.set 4 f64.const nan:0x8000000000001 local.set 5
        local.get 2 local.get 3 local.get 4 local.get 5))"#,
    )
    .unwrap();
    let image = translate_experimental(&bytes, 0).unwrap();
    assert_eq!(
        run(&image, &[0x1234abcd]),
        vec![0xabcd, 0x8000000000000000, 0x80000000, 0x7ff8000000000001]
    );
    let bytes = wat::parse_str(r#"(module (func (export "run") (result i32) i32.const 129 i8x16.splat i8x16.extract_lane_u 0))"#).unwrap();
    assert_eq!(
        run(&translate_experimental(&bytes, 0).unwrap(), &[]),
        vec![129]
    );
}

/// Reject unsupported modules and malformed inputs rather than weakening default admission.
#[test]
fn rejects_unsupported_and_invalid_modules() {
    for wat in [
        "(module (import \"c1\" \"thread_yield\" (func)))",
        "(module (memory 1))",
        "(module (table 1 funcref))",
        "(module (global i32 (i32.const 0)))",
        "(module (func $start) (start $start))",
        "(module (func (param v128)))",
        "(module (func (result v128) v128.const i32x4 0 0 0 0))",
        "(module (func block end))",
        "(module (func $a) (func call $a))",
        "(module (func (param v128) local.get 0 drop))",
        "(module (func (local v128) local.get 0 local.get 0 i32x4.add local.set 0))",
        "(module (func (local v128) local.get 0 local.get 0 local.get 0 f32x4.relaxed_madd local.set 0))",
    ] {
        let bytes = wat::parse_str(wat).unwrap();
        assert!(translate_experimental(&bytes, 0).is_err(), "accepted {wat}");
    }
    for bytes in [
        vec![],
        vec![0, 97, 115, 109, 1, 0, 0, 0, 10, 255],
        vec![0; 65537],
    ] {
        assert!(translate_experimental(&bytes, 0).is_err());
    }
    let invalid =
        wat::parse_str("(module (func (param i32) local.get 0 i32x4.extract_lane 4 drop))")
            .unwrap();
    assert!(translate_experimental(&invalid, 0).is_err());
    let bytes = wat::parse_str("(module (func))").unwrap();
    assert!(translate_experimental(&bytes, u64::MAX).is_err());
}

/// Resource caps are enforced on original declarations and scalar expansion separately.
#[test]
fn bounded_admission_and_expansion() {
    for (wat, message) in [
        (
            format!("(module {})", "(type (func))".repeat(33)),
            "type limit",
        ),
        (
            format!("(module {})", "(func)".repeat(33)),
            "function limit",
        ),
        (
            format!("(module (func (param {})))", "i32 ".repeat(33)),
            "signature limit",
        ),
        (
            format!("(module (func (local {})))", "v128 ".repeat(129)),
            "local limit",
        ),
        (
            format!(
                "(module (func (param i32) {}))",
                "local.get 0 local.set 0 ".repeat(2048)
            ),
            "operation limit",
        ),
        (
            format!(
                "(module (func (local {}) {}))",
                "v128 ".repeat(128),
                "local.get 0 local.get 0 i8x16.relaxed_swizzle local.set 0 ".repeat(1000)
            ),
            "scalar output",
        ),
    ] {
        let bytes = wat::parse_str(wat).unwrap();
        let error = translate_experimental(&bytes, 0)
            .map(|_| ())
            .expect_err("expected admission failure")
            .to_string();
        assert!(error.contains(message), "expected {message}: {error}");
    }
    let bytes = wat::parse_str(format!(
        "(module (func (export \"run\") (param i32) (result i32) {} local.get 0))",
        "local.get 0 local.set 0 ".repeat(2047)
    ))
    .unwrap();
    assert_eq!(
        run(&translate_experimental(&bytes, 0).unwrap(), &[42]),
        vec![42]
    );
}

/// Word order and masks remain correct when lanes do not repeat.
#[test]
fn laneselect_preserves_all_four_distinct_words() {
    let a = [0x01234567u32, 0x89abcdef, 0xdeadbeef, 0x87654321];
    let b = [0xfedcba98u32, 0x76543210, 0x13579bdf, 0x2468ace0];
    for width in ["i8x16", "i16x8", "i32x4", "i64x2"] {
        let bytes = wat::parse_str(format!(
            r#"(module (func (export "run") (param i32) (result i32 i32 i32 i32) (local v128)
            v128.const i32x4 0x01234567 0x89abcdef 0xdeadbeef 0x87654321
            v128.const i32x4 0xfedcba98 0x76543210 0x13579bdf 0x2468ace0
            local.get 0 i32x4.splat {width}.relaxed_laneselect local.set 1
            local.get 1 i32x4.extract_lane 0 local.get 1 i32x4.extract_lane 1
            local.get 1 i32x4.extract_lane 2 local.get 1 i32x4.extract_lane 3))"#
        ))
        .unwrap();
        let image = translate_experimental(&bytes, 0).unwrap();
        for mask in [0u32, u32::MAX, 0x5555aaaa, 0x80000001, 0x01010101] {
            let expected: Vec<_> = a
                .iter()
                .zip(b)
                .map(|(a, b)| ((a & mask) | (b & !mask)) as u64)
                .collect();
            assert_eq!(run(&image, &[mask as u64]), expected);
        }
        assert!(image.wasm.len() > 20);
        assert!(
            image
                .wasm
                .iter()
                .all(|op| !op.text.contains("relaxed") && !op.text.contains("v128"))
        );
        assert!(
            image
                .origins
                .iter()
                .flatten()
                .all(|&i| i < image.wasm.len())
        );
    }
}

/// Every relaxed lane width permits the bitselect outcome, including mixed-bit masks.
#[test]
fn all_laneselect_widths_use_dynamic_operands() {
    for op in ["i8x16", "i16x8", "i32x4", "i64x2"] {
        let bytes = wat::parse_str(format!(
            r#"(module
            (func (export "run") (param i32 i32 i32) (result i32) (local v128)
                local.get 0 i32x4.splat local.set 3
                local.get 3 local.get 1 i32x4.splat local.get 2 i32x4.splat
                {op}.relaxed_laneselect i32x4.extract_lane 3))"#
        ))
        .unwrap();
        assert!(translate(&bytes).is_err());
        assert!(translate_with_features(&bytes, c1_isa::DEFAULT_FEATURES).is_err());
        let image = translate_experimental(&bytes, 0).unwrap();
        assert_eq!(image.required, 0);
        for (a, b, m) in [
            (0x12345678u32, 0xdeadbeefu32, 0x55aa0ff0u32),
            (0, u32::MAX, 0),
            (1, 2, u32::MAX),
        ] {
            assert_eq!(
                run(&image, &[a as u64, b as u64, m as u64]),
                vec![((a & m) | (b & !m)) as u64]
            );
        }
    }
}
