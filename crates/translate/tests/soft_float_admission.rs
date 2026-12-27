//! Software FP admission and its interaction with other base-profile helpers.

use c1_cpu::{Config, Cpu};
use c1_translate::{translate, translate_with_features};

/// Swap FP, DIV, and BULK profiles without renumbering exports, losing caller values, or merging origins.
#[test]
fn mixed_helpers_keep_indices_origins_and_caller_values() {
    let bytes = wat::parse_str(
        r#"(module (memory 1)
        (func $unused (param i64) (result i64) local.get 0)
        (func (export "run") (param f64) (result i64 i64 i64 i64)
          i64.const 123
          local.get 0 f64.abs i64.trunc_f64_s
          i64.const 100 i64.const 7 i64.div_u
          i32.const 0 i32.const 42 i32.const 1 memory.fill
          local.get 0 f64.neg f64.neg i64.trunc_sat_f64_s))"#,
    )
    .unwrap();
    let reference = translate(&bytes).unwrap();
    for features in [
        0,
        c1_isa::DIV,
        c1_isa::BULK,
        c1_isa::FP,
        c1_isa::DEFAULT_FEATURES,
    ] {
        let image = translate_with_features(&bytes, features).unwrap();
        assert_eq!(image.exports, reference.exports);
        assert_eq!(image.wasm.len(), reference.wasm.len());
        for (actual, expected) in image.wasm.iter().zip(&reference.wasm) {
            assert_eq!(
                (actual.function, actual.offset, &actual.text),
                (expected.function, expected.offset, &expected.text)
            );
        }
        assert_eq!(image.words.len(), image.origins.len());
        assert_eq!(image.required & !features, 0);
        assert!(
            image
                .words
                .iter()
                .all(|&w| c1_isa::validate_word(w, features))
        );
        for (index, helper) in image.functions.iter().enumerate().skip(2) {
            let start = helper.entry as usize / 4;
            let end = image
                .functions
                .get(index + 1)
                .map_or(image.words.len(), |f| f.entry as usize / 4);
            let origin = image.origins[start].unwrap();
            assert!(image.origins[start..end].iter().all(|&x| x == Some(origin)));
            let calls: Vec<_> = image
                .words
                .iter()
                .enumerate()
                .filter(|&(_, &w)| w == 0x18000000 | index as u32)
                .collect();
            assert_eq!(calls.len(), 1);
            assert_eq!(image.origins[calls[0].0], Some(origin));
            assert_eq!(image.wasm[origin].function, 1);
            assert!(image.wasm[origin].offset < bytes.len());
        }
        let mut cpu = Cpu::with_config(
            &image,
            "run",
            &[(-9.75f64).to_bits()],
            Config {
                features,
                ..Config::default()
            },
        )
        .unwrap();
        for _ in 0..4096 {
            cpu.step().unwrap();
            if cpu.result.is_some() {
                break;
            }
        }
        assert_eq!(cpu.result, Some(vec![123, 9, 14, (-9i64) as u64]));
    }
}

/// Refuse a one-slot-short call without changing caller state and map NaN traps back to the conversion.
#[test]
fn exact_helper_frame_preflight_and_conversion_trap_origin() {
    let bytes = wat::parse_str(
        r#"(module (func (export "run") (param f64) (result i64)
        local.get 0 i64.trunc_f64_s))"#,
    )
    .unwrap();
    let image = translate_with_features(&bytes, 0).unwrap();
    let helper = &image.functions[1];
    let slots = image.functions[0].sig.params.len()
        + helper.sig.params.len()
        + helper.locals as usize
        + helper.peak as usize;
    for extra in [0, 1] {
        let mut cpu = Cpu::with_config(
            &image,
            "run",
            &[(-123.5f64).to_bits()],
            Config {
                features: 0,
                operand_bytes: (slots - extra) * 8,
                ..Config::default()
            },
        )
        .unwrap();
        cpu.step().unwrap(); // local.get
        if extra != 0 {
            let before = cpu.stack.clone();
            let pc = cpu.pc;
            assert_eq!(cpu.step().unwrap_err().cause, 0x30);
            assert_eq!(cpu.pc, pc);
            assert_eq!(cpu.stack, before);
            assert_eq!(cpu.depth, 0);
        } else {
            for _ in 0..256 {
                cpu.step().unwrap();
                if cpu.result.is_some() {
                    break;
                }
            }
            assert_eq!(cpu.result, Some(vec![(-123i64) as u64]));
        }
    }
    for feature in [0, c1_isa::FP] {
        let image = translate_with_features(&bytes, feature).unwrap();
        let mut cpu = Cpu::with_config(
            &image,
            "run",
            &[f64::NAN.to_bits()],
            Config {
                features: feature,
                ..Config::default()
            },
        )
        .unwrap();
        let fault = loop {
            if let Err(fault) = cpu.step() {
                break fault;
            }
        };
        assert_eq!(
            (fault.cause, fault.info0, fault.info1),
            (0x12, 0x09b00000, 0)
        );
        let origin = image.origins[(fault.pc / 4) as usize].unwrap();
        assert_eq!(image.wasm[origin].text, "i64.trunc_f64_s");
    }
}

/// Reject expanded helper bodies beyond the word budget even when native FP fits.
#[test]
fn helper_expansion_obeys_the_native_code_limit() {
    let one =
        wat::parse_str("(module (func (param f64) (result f64) local.get 0 f64.nearest))").unwrap();
    let pilot = translate_with_features(&one, 0).unwrap();
    let helper_words = pilot.words.len() - pilot.functions[1].entry as usize / 4;
    let count = 4_000_000 / (helper_words + 1) + 1;
    let bytes = wat::parse_str(format!(
        "(module (func (param f64) (result f64) local.get 0 {}))",
        "f64.nearest ".repeat(count)
    ))
    .unwrap();
    assert!(translate(&bytes).is_ok());
    assert!(
        translate_with_features(&bytes, 0)
            .unwrap_err()
            .to_string()
            .contains("native code limit")
    );
}

/// Require FP for live operations without a fallback, and emit no helpers or requirements for dead FP.
#[test]
fn remaining_fp_operations_require_extension_but_dead_code_does_not() {
    let mut sources = Vec::new();
    for width in [32, 64] {
        sources.push(format!("f{width}.const 1 f{width}.sqrt drop"));
        for op in ["add", "sub", "mul", "div"] {
            sources.push(format!(
                "f{width}.const 1 f{width}.const 2 f{width}.{op} drop"
            ));
        }
        for int in [32, 64] {
            for sign in ["s", "u"] {
                sources.push(format!(
                    "i{int}.const 1 f{width}.convert_i{int}_{sign} drop"
                ));
            }
        }
    }
    sources.extend([
        "f64.const 1 f32.demote_f64 drop".into(),
        "f32.const 1 f64.promote_f32 drop".into(),
    ]);
    for source in sources {
        let bytes = wat::parse_str(format!("(module (func {source}))")).unwrap();
        assert_eq!(translate(&bytes).unwrap().required, c1_isa::FP);
        assert!(
            translate_with_features(&bytes, 0)
                .unwrap_err()
                .to_string()
                .contains("missing required mask 0x4")
        );
        let bytes = wat::parse_str(format!("(module (func unreachable {source}))")).unwrap();
        let image = translate_with_features(&bytes, 0).unwrap();
        assert_eq!(image.required, 0);
        assert_eq!(image.functions.len(), 1);
    }
    let bytes = wat::parse_str(
        "(module (func unreachable f64.neg drop f32.eq drop i64.trunc_sat_f64_s drop))",
    )
    .unwrap();
    let image = translate_with_features(&bytes, 0).unwrap();
    assert_eq!(image.required, 0);
    assert_eq!(image.functions.len(), 1);
}
