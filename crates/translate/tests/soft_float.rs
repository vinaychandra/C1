//! Bit-for-bit checks of the floating-point subset that lowers to base C1.
//!
//! Exercise native FP and base words against the same inputs and Rust reference calculations.

use c1_cpu::{Config, Cpu};
use c1_isa::{FP, Image};
use c1_translate::{translate, translate_with_features};

/// Build native and base images for one operator and verify helper signatures and source origins.
fn images(width: u32, op: &str, binary: bool, result: &str) -> (Image, Image) {
    let bytes = wat::parse_str(format!(
        "(module (func (export \"run\") (param f{width} {}) (result {result})
         local.get 0 {} f{width}.{op}))",
        if binary {
            format!("f{width}")
        } else {
            String::new()
        },
        if binary { "local.get 1" } else { "" },
    ))
    .unwrap();
    let native = translate(&bytes).unwrap();
    let base = translate_with_features(&bytes, 0).unwrap();
    assert_eq!(native.required, FP);
    assert_eq!(base.required, 0);
    assert!(base.words.iter().all(|&w| c1_isa::validate_word(w, 0)));
    for f in base.functions.iter().skip(1) {
        assert_eq!(f.sig.params, native.functions[0].sig.params);
        assert_eq!(f.sig.results, native.functions[0].sig.results);
        for pc in (f.entry as usize / 4)..base.words.len() {
            let origin = base.origins[pc].unwrap();
            assert_eq!(base.wasm[origin].text, format!("f{width}.{op}"));
        }
    }
    (native, base)
}

/// Return result bits or the trap payload while checking live frame bounds and fault attribution.
fn execute(image: &Image, features: u64, args: &[u64]) -> Result<u64, (u32, u64, u64)> {
    let mut cpu = Cpu::with_config(
        image,
        "run",
        args,
        Config {
            features,
            ..Config::default()
        },
    )
    .unwrap();
    for _ in 0..4096 {
        let f = &image.functions[cpu.function];
        assert!(
            cpu.stack.len() <= cpu.fp + f.sig.params.len() + f.locals as usize + f.peak as usize,
            "underreported frame for {}",
            f.name
        );
        if let Err(f) = cpu.step() {
            assert_eq!(f.pc, cpu.pc);
            assert!(image.origins[(cpu.pc / 4) as usize].is_some());
            return Err((f.cause.into(), f.info0, f.info1));
        }
        if let Some(result) = cpu.result {
            return Ok(result[0]);
        }
    }
    panic!("helper did not terminate");
}

/// Supply both signs of IEEE boundary values and a reproducible sample of raw bit patterns.
fn values(width: u32) -> Vec<u64> {
    let mut v = if width == 32 {
        vec![
            0, 1, 0x007fffff, 0x00800000, 0x3f000000, 0x3f800000, 0x40000000, 0x7f7fffff,
            0x7f800000, 0x7f800001, 0x7fc01234,
        ]
    } else {
        vec![
            0,
            1,
            0x000fffffffffffff,
            0x0010000000000000,
            0x3fe0000000000000,
            0x3ff0000000000000,
            0x4000000000000000,
            0x7fefffffffffffff,
            0x7ff0000000000000,
            0x7ff0000000000001,
            0x7ff8000000001234,
        ]
    };
    v.extend(v.clone().into_iter().map(|x| x | (1 << (width - 1))));
    let mut state = 0x193a_7b29_ef01_d4c6u64;
    for _ in 0..24 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        v.push(if width == 32 {
            state as u32 as u64
        } else {
            state
        });
    }
    v
}

/// Check every comparison against Rust, including equal signed zeros and unordered NaN operands.
#[test]
fn comparisons_order_finite_values_and_treat_nan_as_unordered() {
    for width in [32, 64] {
        for op in ["eq", "ne", "lt", "gt", "le", "ge"] {
            let (native, base) = images(width, op, true, "i32");
            for a in values(width) {
                for b in values(width) {
                    let float = |x| {
                        if width == 32 {
                            f32::from_bits(x as u32) as f64
                        } else {
                            f64::from_bits(x)
                        }
                    };
                    let (x, y) = (float(a), float(b));
                    let expected = u64::from(match op {
                        "eq" => x == y,
                        "ne" => x != y,
                        "lt" => x < y,
                        "gt" => x > y,
                        "le" => x <= y,
                        _ => x >= y,
                    });
                    for (image, features) in [(&native, FP), (&base, 0)] {
                        assert_eq!(
                            execute(image, features, &[a, b]),
                            Ok(expected),
                            "f{width}.{op} {a:x} {b:x}"
                        );
                    }
                }
            }
        }
    }
}

/// Require a canonical NaN, negative zero for min, and positive zero for max on mixed-zero inputs.
#[test]
fn min_max_canonicalize_nan_and_choose_signed_zero() {
    for width in [32, 64] {
        for op in ["min", "max"] {
            let (native, base) = images(width, op, true, &format!("f{width}"));
            for a in values(width) {
                for b in values(width) {
                    let float = |x| {
                        if width == 32 {
                            f32::from_bits(x as u32) as f64
                        } else {
                            f64::from_bits(x)
                        }
                    };
                    let (x, y) = (float(a), float(b));
                    let expected = if x.is_nan() || y.is_nan() {
                        if width == 32 {
                            0x7fc00000
                        } else {
                            0x7ff8000000000000
                        }
                    } else if x == y {
                        if op == "min" { a | b } else { a & b }
                    } else if (op == "min" && x < y) || (op == "max" && x > y) {
                        a
                    } else {
                        b
                    };
                    for (image, features) in [(&native, FP), (&base, 0)] {
                        assert_eq!(
                            execute(image, features, &[a, b]),
                            Ok(expected),
                            "f{width}.{op} {a:x} {b:x}"
                        );
                    }
                }
            }
        }
    }
}

/// Compare trap payloads and distinguish saturation from trapping on NaNs and out-of-range integers.
#[test]
fn truncations_match_at_integer_boundaries_and_nan() {
    for width in [32, 64] {
        let bits = |x: f64| {
            if width == 32 {
                (x as f32).to_bits() as u64
            } else {
                x.to_bits()
            }
        };
        let mut inputs = values(width);
        for limit in [
            1.0,
            2f64.powi(31),
            2f64.powi(32),
            2f64.powi(63),
            2f64.powi(64),
        ] {
            for sign in [-1.0, 1.0] {
                for value in [limit, limit - 0.5, limit + 0.5, limit - 1.0, limit + 1.0] {
                    let n = bits(sign * value);
                    inputs.extend([n.wrapping_sub(1), n, n.wrapping_add(1)]);
                }
            }
        }
        for dest in [32, 64] {
            for signed in [true, false] {
                for sat in [false, true] {
                    let op = format!(
                        "i{dest}.trunc{}_f{width}_{}",
                        if sat { "_sat" } else { "" },
                        if signed { "s" } else { "u" }
                    );
                    let bytes = wat::parse_str(format!("(module (func (export \"run\") (param f{width}) (result i{dest}) local.get 0 {op}))")).unwrap();
                    let native = translate(&bytes).unwrap();
                    let base = translate_with_features(&bytes, 0).unwrap();
                    assert_eq!(base.required, 0);
                    assert!(base.words.iter().all(|&w| c1_isa::validate_word(w, 0)));
                    assert_eq!(base.functions[1].sig, native.functions[0].sig);
                    for &a in &inputs {
                        let x = if width == 32 {
                            f32::from_bits(a as u32) as f64
                        } else {
                            f64::from_bits(a)
                        };
                        let limit = 2f64.powi(if signed { dest - 1 } else { dest });
                        let valid = if signed { -limit..limit } else { 0.0..limit };
                        let expected = if !sat && !valid.contains(&x.trunc()) {
                            None
                        } else {
                            Some(match (dest, signed) {
                                (32, true) => (x as i32 as u32) as u64,
                                (32, false) => (x as u32) as u64,
                                (64, true) => x as i64 as u64,
                                _ => x as u64,
                            })
                        };
                        let n = execute(&native, FP, &[a]);
                        let b = execute(&base, 0, &[a]);
                        assert_eq!(b, n, "{op} {a:x}");
                        assert_eq!(b.ok(), expected, "{op} {a:x}");
                    }
                }
            }
        }
    }
}

/// Compare exact rounded bits near half-integers and large values, including signed zero and NaNs.
#[test]
fn integral_rounding_handles_ties_subnormals_and_large_values() {
    for width in [32, 64] {
        let bits = |x: f64| {
            if width == 32 {
                (x as f32).to_bits() as u64
            } else {
                x.to_bits()
            }
        };
        let mut inputs = values(width);
        for x in [
            0.5,
            1.0,
            1.5,
            2.5,
            3.5,
            99.5,
            2f64.powi(23) - 0.5,
            2f64.powi(52) - 0.5,
        ] {
            for sign in [-1.0, 1.0] {
                let n = bits(sign * x);
                inputs.extend([n - 1, n, n + 1]);
            }
        }
        for op in ["ceil", "floor", "trunc", "nearest"] {
            let (native, base) = images(width, op, false, &format!("f{width}"));
            for &a in &inputs {
                let x = if width == 32 {
                    f32::from_bits(a as u32) as f64
                } else {
                    f64::from_bits(a)
                };
                let rounded = match op {
                    "ceil" => x.ceil(),
                    "floor" => x.floor(),
                    "trunc" => x.trunc(),
                    _ => x.round_ties_even(),
                };
                let expected = if x.is_nan() {
                    if width == 32 {
                        0x7fc00000
                    } else {
                        0x7ff8000000000000
                    }
                } else {
                    bits(rounded)
                };
                for (image, features) in [(&native, FP), (&base, 0)] {
                    assert_eq!(
                        execute(image, features, &[a]),
                        Ok(expected),
                        "f{width}.{op} {a:x}"
                    );
                }
            }
        }
    }
}

/// Limit `abs`, `neg`, and `copysign` to the sign bit without quieting or replacing NaN payloads.
#[test]
fn bit_operations_preserve_nan_payloads_and_zero_signs() {
    for width in [32, 64] {
        let sign = 1u64 << (width - 1);
        let mask = if width == 32 {
            u32::MAX as u64
        } else {
            u64::MAX
        };
        let payload = if width == 32 {
            0x7f80_1234
        } else {
            0x7ff0_0000_0000_1234
        };
        for op in ["abs", "neg", "copysign"] {
            let (native, base) = images(width, op, op == "copysign", &format!("f{width}"));
            for a in [0, sign, 1, sign | 1, payload, sign | payload, mask] {
                for b in [0, sign, payload, mask] {
                    let expected = match op {
                        "abs" => a & !sign,
                        "neg" => a ^ sign,
                        _ => (a & !sign) | (b & sign),
                    };
                    let args = if op == "copysign" {
                        vec![a, b]
                    } else {
                        vec![a]
                    };
                    for (image, features) in [(&native, FP), (&base, 0)] {
                        assert_eq!(
                            execute(image, features, &args),
                            Ok(expected),
                            "f{width}.{op} {a:x} {b:x}"
                        );
                    }
                }
            }
        }
    }
}
