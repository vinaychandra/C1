//! Scalar C1 numeric execution on untagged slot bits.
//!
//! After checking target features with [`crate::validate_word`], use [`arity`]
//! to determine how many slots to read, then [`eval`] to compute without mutating
//! the stack. Binary inputs arrive deepest first; unary instructions ignore `b`.
//! A 32-bit input uses only the low slot half; a 32-bit result is zero-extended
//! into a 64-bit slot, even for negative i32 values. Floating-point slots hold
//! IEEE 754 bits, not integer-to-float casts.
//!
//! Arithmetic NaNs are canonicalized, while abs, neg and copysign preserve their
//! payloads. Integer faults and invalid conversions return a cause code so the
//! caller can leave its operands intact.

/// Cause for an unassigned numeric word or nonzero reserved padding.
const ILLEGAL_INSTRUCTION: u16 = 0x00;
/// Cause shared by integer division and remainder with a zero divisor.
const INTEGER_DIVIDE_BY_ZERO: u16 = 0x10;
/// Cause for signed minimum divided by minus one.
const INTEGER_OVERFLOW: u16 = 0x11;
/// Cause for a trapping float-to-integer conversion outside the destination range.
const INVALID_CONVERSION: u16 = 0x12;

/// Extract the numeric group and selector bytes, leaving padding checks to the caller.
fn fields(word: u32) -> (u8, u8) {
    ((word >> 24) as u8, (word >> 16) as u8)
}

/// Returns the operand count for an assigned numeric word with zero padding.
/// The caller checks whether optional native features are enabled.
pub fn arity(word: u32) -> Option<usize> {
    if word as u16 != 0 {
        return None;
    }
    match fields(word) {
        (0x08, 0x45 | 0x50 | 0x67..=0x69 | 0x79..=0x7b | 0xa7 | 0xac..=0xad | 0xc0..=0xc4) => {
            Some(1)
        }
        (0x08, 0x46..=0x4f | 0x51..=0x5a | 0x6a..=0x78 | 0x7c..=0x8a) => Some(2),
        (0x09, 0x8b..=0x91 | 0x99..=0x9f | 0xa8..=0xab | 0xae..=0xbb) => Some(1),
        (0x09, 0x5b..=0x66 | 0x92..=0x98 | 0xa0..=0xa6) => Some(2),
        (0x0a, 0x00..=0x07) => Some(1),
        _ => None,
    }
}

/// Evaluates one numeric word. `a` is the deeper (or unary) operand;
/// errors return the C1 cause code without producing a slot result.
/// Feature admission is the caller's responsibility, and unary words ignore `b`.
pub fn eval(word: u32, a: u64, b: u64) -> Result<u64, u16> {
    arity(word).ok_or(ILLEGAL_INSTRUCTION)?;
    Ok(match fields(word) {
        (0x08, op) => return int_eval(op, a, b),
        (0x09, op @ 0x5b..=0x60) => cmp_f32(op - 0x5b, a as u32, b as u32),
        (0x09, op @ 0x61..=0x66) => cmp_f64(op - 0x61, a, b),
        (0x09, op @ 0x8b..=0x98) => u64::from(ops_f32(op - 0x8b, a as u32, b as u32)),
        (0x09, op @ 0x99..=0xa6) => ops_f64(op - 0x99, a, b),
        (0x09, op @ 0xa8..=0xab) => trunc_to_int(op - 0xa8, a, false)?,
        (0x09, op @ 0xae..=0xb1) => trunc_to_int(op - 0xae + 4, a, false)?,
        (0x09, op @ 0xb2..=0xbb) => convert_to_float(op, a),
        (0x0a, op) => trunc_to_int(op, a, true)?,
        _ => unreachable!(),
    })
}

/// Compare at the selected integer width and return a boolean slot containing zero or one.
macro_rules! int_cmp {
    ($op:expr, $a:expr, $b:expr, $u:ty, $s:ty) => {{
        let (a, b) = ($a as $u, $b as $u);
        let (sa, sb) = (a as $s, b as $s);
        (match $op {
            0 => a == 0,
            1 => a == b,
            2 => a != b,
            3 => sa < sb,
            4 => a < b,
            5 => sa > sb,
            6 => a > b,
            7 => sa <= sb,
            8 => a <= b,
            9 => sa >= sb,
            10 => a >= b,
            _ => unreachable!(),
        }) as u64
    }};
}

/// Apply width-limited integer arithmetic, masking shifts and preserving division faults.
/// Results widen as unsigned bits so an i32 result leaves the upper slot half clear.
macro_rules! int_ops {
    ($op:expr, $a:expr, $b:expr, $u:ty, $s:ty) => {{
        let (a, b) = ($a as $u, $b as $u);
        let (sa, sb) = (a as $s, b as $s);
        let op = $op;
        if (6..=9).contains(&op) && b == 0 {
            return Err(INTEGER_DIVIDE_BY_ZERO);
        }
        (match op {
            0 => a.leading_zeros() as $u,
            1 => a.trailing_zeros() as $u,
            2 => a.count_ones() as $u,
            3 => a.wrapping_add(b),
            4 => a.wrapping_sub(b),
            5 => a.wrapping_mul(b),
            6 => sa.checked_div(sb).ok_or(INTEGER_OVERFLOW)? as $u,
            7 => a / b,
            8 => sa.wrapping_rem(sb) as $u,
            9 => a % b,
            10 => a & b,
            11 => a | b,
            12 => a ^ b,
            13 => a.wrapping_shl(b as u32),
            14 => sa.wrapping_shr(b as u32) as $u,
            15 => a.wrapping_shr(b as u32),
            16 => a.rotate_left(b as u32),
            17 => a.rotate_right(b as u32),
            _ => unreachable!(),
        }) as u64
    }};
}

/// Evaluate an admitted integer selector, including wrapping and sign-extension forms.
fn int_eval(op: u8, a: u64, b: u64) -> Result<u64, u16> {
    Ok(match op {
        0x45..=0x4f => int_cmp!(op - 0x45, a, b, u32, i32),
        0x50..=0x5a => int_cmp!(op - 0x50, a, b, u64, i64),
        0x67..=0x78 => int_ops!(op - 0x67, a, b, u32, i32),
        0x79..=0x8a => int_ops!(op - 0x79, a, b, u64, i64),
        0xa7 | 0xad => u64::from(a as u32),
        0xac => a as i32 as u64,
        0xc0 => u64::from(a as i8 as u32),
        0xc1 => u64::from(a as i16 as u32),
        0xc2 => a as i8 as u64,
        0xc3 => a as i16 as u64,
        0xc4 => a as i32 as u64,
        _ => unreachable!(),
    })
}

/// Generate precision-specific arithmetic with canonical NaNs and payload-preserving sign edits.
/// Keeping f32 calculations at f32 precision avoids an extra rounding step.
macro_rules! float_ops {
    ($f:ty, $u:ty, $sign:expr, $nan:expr, $bits:ident, $cmp:ident, $ops:ident) => {
        /// Encode an arithmetic result, replacing any NaN with the canonical quiet NaN.
        fn $bits(value: $f) -> $u {
            if value.is_nan() {
                $nan
            } else {
                value.to_bits()
            }
        }

        /// Compare floating values and return a boolean slot; only inequality accepts NaN.
        fn $cmp(op: u8, a: $u, b: $u) -> u64 {
            let (a, b) = (<$f>::from_bits(a), <$f>::from_bits(b));
            u64::from(match op {
                0 => a == b,
                1 => a != b,
                2 => a < b,
                3 => a > b,
                4 => a <= b,
                5 => a >= b,
                _ => unreachable!(),
            })
        }

        /// Evaluate a floating selector, preserving signed zero and sign-operation payloads.
        fn $ops(op: u8, a: $u, b: $u) -> $u {
            /// Sign-bit mask for the instantiated floating-point precision.
            const SIGN: $u = $sign;
            match op {
                0 => return a & !SIGN,
                1 => return a ^ SIGN,
                13 => return (a & !SIGN) | (b & SIGN),
                _ => {}
            }
            let (x, y) = (<$f>::from_bits(a), <$f>::from_bits(b));
            $bits(match op {
                2 => x.ceil(),
                3 => x.floor(),
                4 => x.trunc(),
                5 => x.round_ties_even(),
                6 => x.sqrt(),
                7 => x + y,
                8 => x - y,
                9 => x * y,
                10 => x / y,
                11 | 12 => {
                    if x.is_nan() || y.is_nan() {
                        return $nan;
                    }
                    // Equal non-NaNs have equal bits except for signed zero.
                    if x == y {
                        return if op == 11 { a | b } else { a & b };
                    }
                    if (op == 11 && x < y) || (op == 12 && x > y) {
                        x
                    } else {
                        y
                    }
                }
                _ => unreachable!(),
            })
        }
    };
}

float_ops!(f32, u32, 1 << 31, 0x7fc0_0000, bits_f32, cmp_f32, ops_f32);
float_ops!(
    f64,
    u64,
    1 << 63,
    0x7ff8_0000_0000_0000,
    bits_f64,
    cmp_f64,
    ops_f64
);

/// Truncate to integer bits using FP.SAT order: destination width, source width, signedness.
/// Trapping forms check the truncated value; saturating forms clamp and map NaN to zero.
fn trunc_to_int(op: u8, a: u64, saturating: bool) -> Result<u64, u16> {
    // Trapping selectors are normalized to FP.SAT order by the caller.
    // Widening f32 exactly preserves finite values, subnormals and both zeros.
    let value = if op & 2 == 0 {
        f64::from(f32::from_bits(a as u32))
    } else {
        f64::from_bits(a)
    };
    let destination = op & 5;
    if !saturating {
        // Check [min, max + 1) *after* truncating. Powers of two are exact;
        // casting the integer maxima to f64 would round i64/u64 maxima up.
        let i32_limit = -(i32::MIN as f64);
        let i64_limit = -(i64::MIN as f64);
        let range = match destination {
            0 => -i32_limit..i32_limit,
            1 => 0.0..2.0 * i32_limit,
            4 => -i64_limit..i64_limit,
            5 => 0.0..2.0 * i64_limit,
            _ => unreachable!(),
        };
        if !range.contains(&value.trunc()) {
            return Err(INVALID_CONVERSION);
        }
    }
    // Rust's float-to-int casts truncate, map NaN to zero, and clamp overflow.
    Ok(match destination {
        0 => u64::from(value as i32 as u32),
        1 => u64::from(value as u32),
        4 => value as i64 as u64,
        5 => value as u64,
        _ => unreachable!(),
    })
}

/// Convert integer or float bits directly to the destination precision, canonicalizing NaNs.
fn convert_to_float(op: u8, a: u64) -> u64 {
    // Convert directly to the destination precision to avoid double rounding.
    match op {
        0xb2 => u64::from((a as i32 as f32).to_bits()),
        0xb3 => u64::from((a as u32 as f32).to_bits()),
        0xb4 => u64::from((a as i64 as f32).to_bits()),
        0xb5 => u64::from((a as f32).to_bits()),
        0xb6 => u64::from(bits_f32(f64::from_bits(a) as f32)),
        0xb7 => (a as i32 as f64).to_bits(),
        0xb8 => (a as u32 as f64).to_bits(),
        0xb9 => (a as i64 as f64).to_bits(),
        0xba => (a as f64).to_bits(),
        0xbb => bits_f64(f64::from(f32::from_bits(a as u32))),
        _ => unreachable!(),
    }
}

/// Bit-exact arithmetic checks, including selector holes and boundary fault causes.
#[cfg(test)]
mod tests {
    use super::*;

    /// Build a numeric instruction with zero reserved padding.
    fn word(group: u32, op: u32) -> u32 {
        (group << 24) | (op << 16)
    }

    /// Evaluate an FP selector using raw slot bits for both inputs.
    fn fp(op: u32, a: u64, b: u64) -> Result<u64, u16> {
        eval(word(9, op), a, b)
    }

    /// Both precisions follow selector order, ties-to-even rounding and narrow input masking.
    #[test]
    fn floating_comparisons_and_operations_match_selector_order() {
        for (cmp, ops, bits) in [
            (
                0x5b,
                0x8b,
                (|x: f64| u64::from((x as f32).to_bits())) as fn(f64) -> u64,
            ),
            (0x61, 0x99, f64::to_bits),
        ] {
            for (n, expected) in [0, 1, 1, 0, 1, 0].into_iter().enumerate() {
                assert_eq!(fp(cmp + n as u32, bits(-1.5), bits(2.0)), Ok(expected));
            }
            for (n, expected) in [
                1.5, 1.5, -1.0, -2.0, -1.0, -2.0, 1.5, 0.5, -3.5, -3.0, -0.75, -1.5, 2.0, 1.5,
            ]
            .into_iter()
            .enumerate()
            {
                let a = if n == 6 { 2.25 } else { -1.5 };
                assert_eq!(
                    fp(ops + n as u32, bits(a), bits(2.0)),
                    Ok(bits(expected)),
                    "selector {:02x}",
                    ops + n as u32
                );
            }
            for (a, expected) in [(0.5, 0.0), (-0.5, -0.0), (2.5, 2.0), (-2.5, -2.0)] {
                assert_eq!(fp(ops + 5, bits(a), 0), Ok(bits(expected)));
            }
        }
        assert_eq!(
            fp(0x92, 0xdead_beef_3f80_0000, 0xfeed_beef_4000_0000),
            Ok(0x4040_0000)
        );
    }

    /// NaN arithmetic canonicalizes, but sign-only operations keep the original payload bits.
    #[test]
    fn floating_nan_arithmetic_is_canonical_but_sign_operations_preserve_payloads() {
        for (cmp, ops, nan, sign, canonical, one, infinity) in [
            (
                0x5b,
                0x8b,
                0x7f80_0042,
                1 << 31,
                0x7fc0_0000,
                0x3f80_0000,
                0x7f80_0000,
            ),
            (
                0x61,
                0x99,
                0x7ff0_0000_0000_0042,
                1 << 63,
                0x7ff8_0000_0000_0000,
                0x3ff0_0000_0000_0000,
                0x7ff0_0000_0000_0000,
            ),
        ] {
            for n in 0..6 {
                assert_eq!(fp(cmp + n, nan, one), Ok(u64::from(n == 1)));
                assert_eq!(fp(cmp + n, one, nan), Ok(u64::from(n == 1)));
            }
            for n in 2..=12 {
                assert_eq!(fp(ops + n, nan | sign, one), Ok(canonical));
            }
            for n in 7..=12 {
                assert_eq!(fp(ops + n, one, nan), Ok(canonical));
            }
            assert_eq!(fp(ops, nan | sign, 0), Ok(nan));
            assert_eq!(fp(ops + 1, nan, 0), Ok(nan | sign));
            assert_eq!(fp(ops + 13, nan, sign), Ok(nan | sign));
            assert_eq!(fp(ops + 13, one, nan | sign), Ok(one | sign));
            assert_eq!(fp(ops + 6, one | sign, 0), Ok(canonical));
            assert_eq!(fp(ops + 8, infinity, infinity), Ok(canonical));
            assert_eq!(fp(ops + 10, 0, 0), Ok(canonical));
        }
    }

    /// Signed zeros survive rounding and min/max, and subnormal arithmetic is not flushed.
    #[test]
    fn floating_zero_and_subnormal_results_preserve_bits() {
        for (ops, sign, one, infinity) in [
            (0x8b, 1 << 31, 0x3f80_0000, 0x7f80_0000),
            (0x99, 1 << 63, 0x3ff0_0000_0000_0000, 0x7ff0_0000_0000_0000),
        ] {
            for (a, b) in [(sign, 0), (0, sign), (sign, sign), (0, 0)] {
                assert_eq!(fp(ops + 11, a, b), Ok(a | b));
                assert_eq!(fp(ops + 12, a, b), Ok(a & b));
            }
            for n in 2..=6 {
                assert_eq!(fp(ops + n, sign, 0), Ok(sign));
            }
            assert_eq!(fp(ops + 10, one, sign), Ok(infinity | sign));
            assert_eq!(fp(ops + 7, 1, 1), Ok(2));
            assert_eq!(fp(ops + 9, 1, one | sign), Ok(1 | sign));
        }
    }

    /// Boundary values distinguish truncation-before-range-check from saturation and faults.
    #[test]
    fn float_to_integer_truncates_toward_zero_or_returns_the_conversion_cause() {
        for (i, (op, lo, hi, max_slot, edge_slot)) in [
            (
                0xa8,
                -2147483648.0_f64,
                2147483648.0_f64,
                0x7fff_ffff,
                0x7fff_ff80,
            ),
            (0xa9, 0.0, 4294967296.0, 0xffff_ffff, 0xffff_ff00),
            (0xaa, -2147483648.0, 2147483648.0, 0x7fff_ffff, 0x7fff_ffff),
            (0xab, 0.0, 4294967296.0, 0xffff_ffff, 0xffff_ffff),
            (
                0xae,
                -9223372036854775808.0,
                9223372036854775808.0,
                0x7fff_ffff_ffff_ffff,
                0x7fff_ff80_0000_0000,
            ),
            (
                0xaf,
                0.0,
                18446744073709551616.0,
                u64::MAX,
                0xffff_ff00_0000_0000,
            ),
            (
                0xb0,
                -9223372036854775808.0,
                9223372036854775808.0,
                0x7fff_ffff_ffff_ffff,
                0x7fff_ffff_ffff_fc00,
            ),
            (
                0xb1,
                0.0,
                18446744073709551616.0,
                u64::MAX,
                0xffff_ffff_ffff_f800,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let from_f32 = i & 2 == 0;
            let bits = |x: f64| {
                if from_f32 {
                    0xdead_beef_0000_0000 | u64::from((x as f32).to_bits())
                } else {
                    x.to_bits()
                }
            };
            let unsigned = i & 1 != 0;
            let width_mask = if i < 4 { u64::from(u32::MAX) } else { u64::MAX };
            let min_slot = (lo as i64 as u64) & width_mask;
            let rejected_low = if unsigned {
                -1.0
            } else if i == 2 {
                lo - 1.0
            } else if from_f32 {
                f64::from((lo as f32).next_down())
            } else {
                lo.next_down()
            };
            let below_hi = if from_f32 {
                f64::from((hi as f32).next_down())
            } else {
                hi.next_down()
            };
            let sat = |x| eval(word(10, i as u32), bits(x), u64::MAX);
            let trap = |x| fp(op, bits(x), u64::MAX);
            for (x, expected) in [
                (-0.0, 0),
                (2.75, 2),
                (-0.75, 0),
                (lo, min_slot),
                (below_hi, edge_slot),
            ] {
                assert_eq!(trap(x), Ok(expected), "selector {op:02x} for {x}");
                assert_eq!(sat(x), Ok(expected), "sat selector {i:02x} for {x}");
            }
            if !unsigned {
                assert_eq!(trap(-2.75), Ok(width_mask - 1));
                assert_eq!(sat(-2.75), Ok(width_mask - 1));
            }
            for (x, clamped) in [
                (f64::NAN, 0),
                (f64::NEG_INFINITY, min_slot),
                (rejected_low, min_slot),
                (hi, max_slot),
                (f64::INFINITY, max_slot),
            ] {
                assert_eq!(trap(x), Err(0x12), "selector {op:02x} for {x}");
                assert_eq!(sat(x), Ok(clamped), "sat selector {i:02x} for {x}");
            }
        }
        // Range is checked after truncation, not before it.
        assert_eq!(fp(0xaa, (-2147483648.75_f64).to_bits(), 0), Ok(0x8000_0000));
        assert_eq!(fp(0xab, 4294967295.75_f64.to_bits(), 0), Ok(0xffff_ffff));
    }

    /// Conversion edge bits expose double rounding, lost zero signs and noncanonical NaNs.
    #[test]
    fn conversions_to_float_round_at_destination_precision_and_canonicalize_nan() {
        for (op, a, expected) in [
            (0xb2, 0xdead_beef_ffff_ffff, 0xbf80_0000),
            (0xb3, 0xdead_beef_ffff_ffff, 0x4f80_0000),
            (0xb4, u64::MAX, 0xbf80_0000),
            (0xb5, u64::MAX, 0x5f80_0000),
            (0xb7, 0xdead_beef_ffff_ffff, 0xbff0_0000_0000_0000),
            (0xb8, 0xdead_beef_ffff_ffff, 0x41ef_ffff_ffe0_0000),
            (0xb9, u64::MAX, 0xbff0_0000_0000_0000),
            (0xba, u64::MAX, 0x43f0_0000_0000_0000),
            (0xb2, 0x0100_0001, 0x4b80_0000),
            (0xb9, 0x0020_0000_0000_0001, 0x4340_0000_0000_0000),
            (
                0xb6,
                (1.0 + f64::from(f32::EPSILON) / 2.0).to_bits(),
                0x3f80_0000,
            ),
            (
                0xb6,
                (1.0 + f64::from(f32::EPSILON) / 2.0).next_up().to_bits(),
                0x3f80_0001,
            ),
            (0xb6, f64::from(f32::from_bits(1)).to_bits(), 1),
            (0xb6, f64::MAX.to_bits(), 0x7f80_0000),
            (0xb6, 0xfff0_0000_0000_0042, 0x7fc0_0000),
            (0xb6, 1 << 63, 1 << 31),
            (0xbb, 0xdead_beef_ff80_0042, 0x7ff8_0000_0000_0000),
            (0xbb, 1 << 31, 1 << 63),
            (0xbb, 1, 0x36a0_0000_0000_0000),
        ] {
            assert_eq!(
                fp(op, a, u64::MAX),
                Ok(expected),
                "selector {op:02x} for {a:016x}"
            );
        }
    }

    /// Exhaustive non-INT selector checks reject holes and every reserved padding bit.
    #[test]
    fn floating_decode_accepts_only_assigned_selectors_and_zero_padding() {
        let fp_binary = [0x5b..=0x66, 0x92..=0x98, 0xa0..=0xa6];
        let fp_unary = [0x8b..=0x91, 0x99..=0x9f, 0xa8..=0xab, 0xae..=0xbb];
        for group in 0..=255 {
            if group == 8 {
                continue;
            } // Covered separately by INT's decode test.
            for op in 0..=255 {
                let w = word(group, op);
                let expected = match group {
                    9 if fp_binary.iter().any(|r| r.contains(&op)) => Some(2),
                    9 if fp_unary.iter().any(|r| r.contains(&op)) => Some(1),
                    10 if op <= 7 => Some(1),
                    _ => None,
                };
                assert_eq!(arity(w), expected, "{w:08x}");
                assert_eq!(eval(w, 0, 0).is_ok(), expected.is_some(), "{w:08x}");
                if expected.is_some() {
                    for bit in 0..16 {
                        let malformed = w | (1 << bit);
                        assert_eq!(arity(malformed), None);
                        assert_eq!(eval(malformed, 0, 0), Err(0));
                    }
                } else {
                    assert_eq!(eval(w, 0, 0), Err(0));
                }
            }
        }
    }

    /// Evaluate an INT selector without duplicating instruction packing in each assertion.
    fn int(op: u32, a: u64, b: u64) -> Result<u64, u16> {
        eval(word(8, op), a, b)
    }

    /// INT arity and execution agree on assigned selectors and reject nonzero padding.
    #[test]
    fn integer_decode_rejects_every_unassigned_selector_and_nonzero_padding() {
        let unary = [
            0x45, 0x50, 0x67, 0x68, 0x69, 0x79, 0x7a, 0x7b, 0xa7, 0xac, 0xad, 0xc0, 0xc1, 0xc2,
            0xc3, 0xc4,
        ];
        let binary = [0x46..=0x4f, 0x51..=0x5a, 0x6a..=0x78, 0x7c..=0x8a];
        for op in 0..=255 {
            let w = word(8, op);
            let expected = if unary.contains(&op) {
                Some(1)
            } else if binary.iter().any(|r| r.contains(&op)) {
                Some(2)
            } else {
                None
            };
            assert_eq!(arity(w), expected, "{w:08x}");
            assert_eq!(eval(w, 1, 1).is_ok(), expected.is_some(), "{w:08x}");
            for bit in 0..16 {
                let malformed = w | (1 << bit);
                assert_eq!(arity(malformed), None);
                assert_eq!(eval(malformed, 0, 0), Err(0));
            }
        }
    }

    /// Dirty upper bits, negative operands and oversized shifts expose width or ordering errors.
    #[test]
    fn integer_selectors_match_their_order_and_width() {
        let a32 = 0xfeed_beef_ffff_fff9;
        let a64 = (-7_i64) as u64;
        for (start, a) in [(0x45, a32), (0x50, a64)] {
            for (n, expected) in [0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1].into_iter().enumerate() {
                assert_eq!(int(start + n as u32, a, 3), Ok(expected));
            }
            assert_eq!(int(start, 0, u64::MAX), Ok(1));
            for n in [1, 7, 8, 9, 10] {
                assert_eq!(int(start + n, 3, 3), Ok(1));
            }
        }
        for (start, a, width, mask) in [
            (0x67, a32, 32, u64::from(u32::MAX)),
            (0x79, a64, 64, u64::MAX),
        ] {
            let av = a & mask;
            let expected = [
                0,
                0,
                width - 2,
                mask - 3,
                mask - 9,
                mask - 20,
                mask - 1,
                av / 3,
                mask,
                av % 3,
                1,
                mask - 4,
                mask - 5,
                mask - 55,
                mask,
                av >> 3,
                mask - 48,
                (av >> 3) | (1 << (width - 3)),
            ];
            for (n, expected) in expected.into_iter().enumerate() {
                assert_eq!(
                    int(start + n as u32, a, 3),
                    Ok(expected),
                    "selector {:02x}",
                    start + n as u32
                );
            }
            for op in 14..=17 {
                // Shift and rotate counts are modulo the operand width.
                assert_eq!(int(start + op, a, width + 3), int(start + op, a, 3));
            }
            assert_eq!(int(start + 3, mask, 1), Ok(0));
            assert_eq!(int(start + 4, 0, 1), Ok(mask));
        }
        for (op, a, expected) in [
            (0xa7, a32, 0xffff_fff9),
            (0xac, a32, a64),
            (0xad, a32, 0xffff_fff9),
            (0xc0, 0xfedc_0180, 0xffff_ff80),
            (0xc1, 0xfedc_8000, 0xffff_8000),
            (0xc2, 0x0180, (-128_i64) as u64),
            (0xc3, 0xabcd_8000, (-32768_i64) as u64),
            (0xc4, 0x1234_5678_8000_0000, i64::from(i32::MIN) as u64),
        ] {
            assert_eq!(int(op, a, u64::MAX), Ok(expected));
        }
    }

    /// Signed division overflow must not turn the corresponding remainder into a fault.
    #[test]
    fn integer_division_faults_but_signed_minimum_remainder_is_zero() {
        for (start, min, minus_one) in [
            (0x6d, 1 << 31, u64::from(u32::MAX)),
            (0x7f, 1 << 63, u64::MAX),
        ] {
            for op in start..start + 4 {
                assert_eq!(int(op, min, 0), Err(0x10));
            }
            assert_eq!(int(start, min, minus_one), Err(0x11));
            assert_eq!(int(start + 2, min, minus_one), Ok(0));
        }
        assert_eq!(int(0x6d, 1, 0x1234_5678_0000_0000), Err(0x10));
    }
}
