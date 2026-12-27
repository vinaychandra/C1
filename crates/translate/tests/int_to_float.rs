//! Integer-to-float fallbacks execute on the real base CPU and match native FP bits.

use c1_cpu::{Config, Cpu};
use c1_isa::Ty;
use c1_translate::translate_with_features;

/// Cover both halfway parities, exponent carry, negative values and dirty i32 high bits.
fn inputs(fraction: u32) -> Vec<u64> {
    let mut values = vec![
        0,
        1,
        2,
        u32::MAX as u64,
        1 << 31,
        1 << 32,
        1 << 63,
        u64::MAX,
        i64::MAX as u64,
    ];
    for exponent in 0..64 {
        let power = 1u64 << exponent;
        values.extend([power.wrapping_sub(1), power, power.wrapping_add(1)]);
        if exponent > fraction {
            let step = 1u64 << (exponent - fraction);
            for midpoint in [power + step / 2, power + step + step / 2, power - step / 2] {
                values.extend([midpoint - 1, midpoint, midpoint + 1]);
            }
        }
    }
    let positive = values.clone();
    values.extend(positive.into_iter().map(u64::wrapping_neg));
    let mut random = 0x1234_5678_9abc_def0u64;
    for _ in 0..512 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        values.push(random);
    }
    values.extend([
        0xffff_ffff_0000_0001,
        0xdead_beef_8000_0000,
        0x1234_5678_ffff_ffff,
    ]);
    values.sort_unstable();
    values.dedup();
    values
}

/// Execute one conversion with a bounded instruction budget and return its IEEE bits.
fn run(image: &c1_isa::Image, features: u64, input: u64) -> u64 {
    let mut cpu = Cpu::with_config(
        image,
        "run",
        &[input],
        Config {
            features,
            ..Config::default()
        },
    )
    .unwrap();
    for _ in 0..256 {
        cpu.step().unwrap();
        if let Some(result) = &cpu.result {
            return result[0];
        }
    }
    panic!("conversion exceeded bounded instruction budget");
}

/// All eight parameterized conversions preserve extrema and round directly to the target precision.
#[test]
fn integer_conversions_match_native_bits() {
    for float in [32, 64] {
        for int in [32, 64] {
            for sign in ["s", "u"] {
                let op = format!("f{float}.convert_i{int}_{sign}");
                let wasm = wat::parse_str(format!(
                    "(module (func (export \"run\") (param i{int}) (result f{float}) local.get 0 {op}))"
                )).unwrap();
                let base = translate_with_features(&wasm, 0).unwrap();
                let native = translate_with_features(&wasm, c1_isa::FP).unwrap();
                assert_eq!(base.required, 0);
                assert!(
                    base.words
                        .iter()
                        .all(|&word| c1_isa::validate_word(word, 0))
                );
                let helper = &base.functions[1];
                assert_eq!(
                    helper.sig.params,
                    [if int == 32 { Ty::I32 } else { Ty::I64 }]
                );
                assert_eq!(
                    helper.sig.results,
                    [if float == 32 { Ty::F32 } else { Ty::F64 }]
                );
                let start = helper.entry as usize / 4;
                let origin = base.origins[start].unwrap();
                assert_eq!(base.wasm[origin].text, op);
                assert!(
                    base.origins[start..]
                        .iter()
                        .all(|&entry| entry == Some(origin))
                );
                for input in inputs(if float == 32 { 23 } else { 52 }) {
                    assert_eq!(
                        run(&base, 0, input),
                        run(&native, c1_isa::FP, input),
                        "{op} input={input:#x}"
                    );
                }
            }
        }
    }
}

/// Exact helper frame budgets suffice, while a one-slot-short call fails atomically.
#[test]
fn helper_frame_bounds_are_enforced() {
    for float in [32, 64] {
        for int in [32, 64] {
            for sign in ["s", "u"] {
                let wasm = wat::parse_str(format!(
                    "(module (func (export \"run\") (param i{int}) (result f{float}) local.get 0 f{float}.convert_i{int}_{sign}))"
                )).unwrap();
                let image = translate_with_features(&wasm, 0).unwrap();
                let helper = &image.functions[1];
                let slots = image.functions[0].sig.params.len()
                    + helper.sig.params.len()
                    + helper.locals as usize
                    + helper.peak as usize;
                for input in [0, 1, u64::MAX, i64::MAX as u64] {
                    for shortage in [0, 1] {
                        let mut cpu = Cpu::with_config(
                            &image,
                            "run",
                            &[input],
                            Config {
                                features: 0,
                                operand_bytes: (slots - shortage) * 8,
                                ..Config::default()
                            },
                        )
                        .unwrap();
                        cpu.step().unwrap();
                        if shortage == 1 {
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
                            assert_eq!(cpu.result, Some(vec![run(&image, 0, input)]));
                        }
                    }
                }
            }
        }
    }
}

/// Dead conversions allocate no helper and live helpers preserve caller operands and origins.
#[test]
fn dead_and_multiple_conversion_sites() {
    let wasm = wat::parse_str(
        r#"(module
        (func (export "run") (param i64) (result i64 f32 f64)
            i64.const 77 local.get 0 f32.convert_i64_s local.get 0 f64.convert_i64_u)
        (func unreachable
            f32.convert_i32_s drop f32.convert_i32_u drop
            f32.convert_i64_s drop f32.convert_i64_u drop
            f64.convert_i32_s drop f64.convert_i32_u drop
            f64.convert_i64_s drop f64.convert_i64_u drop))"#,
    )
    .unwrap();
    let image = translate_with_features(&wasm, 0).unwrap();
    assert_eq!(image.functions.len(), 4);
    assert_eq!(image.required, 0);
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[u64::MAX],
        Config {
            features: 0,
            ..Config::default()
        },
    )
    .unwrap();
    for _ in 0..512 {
        cpu.step().unwrap();
        if cpu.result.is_some() {
            break;
        }
    }
    assert_eq!(
        cpu.result,
        Some(vec![
            77,
            (-1f32).to_bits() as u64,
            (u64::MAX as f64).to_bits()
        ])
    );
    assert_ne!(
        image.origins[image.functions[2].entry as usize / 4],
        image.origins[image.functions[3].entry as usize / 4]
    );
}

/// Expanded conversion helpers cannot exceed the translator's global native-word bound.
#[test]
fn conversion_expansion_obeys_code_limit() {
    let one =
        wat::parse_str("(module (func (param i64) local.get 0 f32.convert_i64_s drop))").unwrap();
    let image = translate_with_features(&one, 0).unwrap();
    let helper_words = image.words.len() - image.functions[1].entry as usize / 4;
    let count = 4_000_000 / (helper_words + 3) + 1;
    let wasm = wat::parse_str(format!(
        "(module (func (param i64) {}))",
        "local.get 0 f32.convert_i64_s drop ".repeat(count)
    ))
    .unwrap();
    assert!(translate_with_features(&wasm, c1_isa::FP).is_ok());
    assert!(
        translate_with_features(&wasm, 0)
            .unwrap_err()
            .to_string()
            .contains("native code limit")
    );
}
