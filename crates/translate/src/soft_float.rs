//! Integer-only IEEE bit operations, emitted as private base-C1 functions.
//!
//! `Helpers::lower` handles sign operations, comparisons, min/max, integral
//! rounding and integer/float conversions when FP is unavailable. Each call
//! gets a separate body so traps and stepping retain its Wasm origin. General
//! arithmetic and float-width conversions still require the native FP feature.
mod int_to_float;
use super::{Emitter, Function, Result, Signature, Ty, ensure};

/// Pending software-FP calls whose function indices are assigned after other helpers.
#[derive(Default)]
pub(super) struct Helpers(/** Call word index and Wasm selector for each site. */ Vec<(usize, u8)>);

impl Helpers {
    /// Recognize supported bitwise FP forms and reserve a call only for reachable code.
    pub(super) fn lower(&mut self, e: &mut Emitter, selector: u8) -> bool {
        if !matches!(selector, 0..=7 | 0x5b..=0x66 | 0x8b..=0x90 | 0x96..=0x9e | 0xa4..=0xa6 | 0xa8..=0xab | 0xae..=0xb5 | 0xb7..=0xba)
        {
            return false;
        }
        if !e.dead {
            self.0.push((e.emit(0x18000000), selector));
        }
        true
    }

    /// Emit a separate body per call site so stepping and conversion traps retain the originating
    /// Wasm operation.
    pub(super) fn finish(self, e: &mut Emitter) -> Result<()> {
        for (call, selector) in self.0 {
            ensure!(
                e.image.words.len() < 4_000_000,
                "native code limit exceeded"
            );
            let index = e.image.functions.len();
            ensure!(index <= 0xffffff, "FP helper index exceeds U24");
            e.image.words[call] |= index as u32;
            let origin = e.image.origins[call].expect("Wasm FP origin");
            let conversion = match selector {
                0..=7 => Some(selector),
                0xa8..=0xab => Some(selector - 0xa8),
                0xae..=0xb1 => Some(selector - 0xae + 4),
                _ => None,
            };
            let from_int = match selector {
                0xb2..=0xb5 => Some(selector - 0xb2),
                0xb7..=0xba => Some(selector - 0xb7),
                _ => None,
            };
            let comparison = (0x5b..=0x66).contains(&selector);
            let minmax = matches!(selector, 0x96 | 0x97 | 0xa4 | 0xa5);
            let rounding = matches!(selector, 0x8d..=0x90 | 0x9b..=0x9e);
            let narrow = conversion.map_or(
                matches!(selector, 0x5b..=0x60 | 0x8b..=0x90 | 0x96..=0x98 | 0xb2..=0xb5),
                |form| form & 2 == 0,
            );
            let ty = if narrow { Ty::F32 } else { Ty::F64 };
            let binary = comparison || minmax || matches!(selector, 0x98 | 0xa6);
            e.image.functions.push(Function {
                name: format!("[C1 helper: {}]", e.image.wasm[origin].text),
                entry: e.image.words.len() as u64 * 4,
                sig: Signature {
                    params: vec![
                        from_int.map_or(ty, |form| {
                            if form & 2 == 0 { Ty::I32 } else { Ty::I64 }
                        });
                        if binary { 2 } else { 1 }
                    ],
                    results: vec![conversion.map_or(
                        if comparison { Ty::I32 } else { ty },
                        |form| {
                            if form & 4 == 0 { Ty::I32 } else { Ty::I64 }
                        },
                    )],
                },
                locals: if from_int.is_some() {
                    6
                } else if rounding {
                    3
                } else if conversion.is_some() || comparison || minmax {
                    2
                } else {
                    0
                },
                peak: 3,
            });
            e.origin = Some(origin);
            e.dead = false;
            let mut body = Body { e, narrow };
            if let Some(form) = from_int {
                body.convert_integer(form)?;
            } else if let Some(form) = conversion {
                body.truncate(selector, form)?;
            } else if rounding {
                body.round(selector - if narrow { 0x8d } else { 0x9b })?;
            } else if comparison {
                body.compare(selector - if narrow { 0x5b } else { 0x61 })?;
            } else if minmax {
                body.compare(6 + selector - if narrow { 0x96 } else { 0xa4 })?;
            } else {
                body.bits(selector);
            }
        }
        Ok(())
    }
}

/// Integer instruction builder specialized to the source float's IEEE width.
struct Body<'a> {
    /// Shared image destination carrying the original operation's debug origin.
    e: &'a mut Emitter,
    /// Interpret input bits as binary32 rather than binary64.
    narrow: bool,
}

impl Body<'_> {
    /// Push an input bit pattern or intermediate local.
    fn get(&mut self, slot: u64) {
        self.e.index(0x20, 0x30, slot);
    }
    /// Save an intermediate integer bit pattern in a local.
    fn set(&mut self, slot: u64) {
        self.e.index(0x21, 0x31, slot);
    }
    /// Resolve a forward branch at the current helper position.
    fn here(&mut self, jump: usize) -> Result<()> {
        self.e.patch_jump(jump, self.e.image.words.len())
    }
    /// Push a full-width mask, threshold or result bit pattern.
    fn constant(&mut self, value: u64) {
        self.e.constant(value, false);
    }
    /// Emit a base integer operation without requiring native FP or DIV.
    fn int(&mut self, selector: u8) {
        self.e.emit(0x08000000 | u32::from(selector) << 16);
    }
    /// Return the sign-bit mask for the source float width.
    fn sign(&self) -> u64 {
        1 << if self.narrow { 31 } else { 63 }
    }
    /// Return the exponent-and-fraction mask, excluding the sign bit.
    fn mask(&self) -> u64 {
        self.sign() - 1
    }
    /// Return positive infinity's encoding, also the magnitude threshold below all NaNs.
    fn infinity(&self) -> u64 {
        if self.narrow {
            0x7f800000
        } else {
            0x7ff0000000000000
        }
    }
    /// Push a float's sign-cleared encoding without altering its local slot.
    fn magnitude(&mut self, slot: u64) {
        self.get(slot);
        self.constant(self.mask());
        self.int(0x83);
    }
    /// Turn sign-magnitude encodings into unsigned sort keys after handling NaNs and the two-zero
    /// case.
    fn key(&mut self, slot: u64) -> Result<()> {
        self.get(slot);
        self.constant(self.sign());
        self.int(0x83);
        let positive = self.e.emit(0x11000000);
        self.constant(self.mask());
        self.magnitude(slot);
        self.int(0x7d); // mask - magnitude orders negative encodings
        self.set(slot + 2);
        let done = self.e.emit(0x10000000);
        self.here(positive)?;
        self.magnitude(slot);
        self.constant(self.sign());
        self.int(0x84);
        self.set(slot + 2);
        self.here(done)
    }
    /// Emit comparison forms 0..=5 or min/max forms 6..=7 with NaN and signed-zero handling.
    fn compare(&mut self, form: u8) -> Result<()> {
        self.e.emit(0x3c000001); // two key locals
        for slot in 0..2 {
            self.magnitude(slot);
            self.constant(self.infinity());
            self.int(0x56); // gt_u: every NaN, including signaling payloads
            let not_nan = self.e.emit(0x11000000);
            self.constant(if form >= 6 {
                self.infinity() | if self.narrow { 1 << 22 } else { 1 << 51 }
            } else {
                u64::from(form == 1)
            });
            self.ret();
            self.here(not_nan)?;
        }
        self.magnitude(0);
        self.magnitude(1);
        self.int(0x84);
        let nonzero = self.e.emit(0x12000000);
        if form >= 6 {
            self.get(0);
            self.get(1);
            self.int(if form == 6 { 0x84 } else { 0x83 });
        } else {
            self.constant(u64::from(matches!(form, 0 | 4 | 5)));
        }
        self.ret();
        self.here(nonzero)?;
        self.key(0)?;
        self.key(1)?;
        self.get(2);
        self.get(3);
        if form >= 6 {
            self.int(if form == 6 { 0x54 } else { 0x56 });
            let second = self.e.emit(0x11000000);
            self.get(0);
            self.ret();
            self.here(second)?;
            self.get(1);
        } else {
            self.int([0x51, 0x52, 0x54, 0x56, 0x58, 0x5a][form as usize]);
        }
        self.ret();
        Ok(())
    }
    /// Return one slot, clearing upper bits for a binary32-width helper.
    fn ret(&mut self) {
        if self.narrow {
            self.int(0xa7);
        }
        self.e.emit(0x16000001);
    }
    /// Return an integer conversion result normalized to its destination width.
    fn int_ret(&mut self, narrow: bool) {
        if narrow {
            self.int(0xa7);
        }
        self.e.emit(0x16000001);
    }
    /// Emit conversion cause 0x12 with the native FP word and zero secondary info.
    fn conversion_trap(&mut self, selector: u8) {
        self.constant(0x09000000 | (u64::from(selector) << 16));
        self.constant(0);
        self.e.emit(0x1f000012);
    }
    /// Extract an integer magnitude and enforce destination bounds after truncation.
    /// Selectors 0..=7 saturate; other selectors trap on NaN or out-of-range results.
    fn truncate(&mut self, selector: u8, form: u8) -> Result<()> {
        // Work in u64 throughout, even for f32 -> i32. Local 1 holds the
        // unbiased exponent; local 2 holds the truncated unsigned magnitude.
        let sat = selector <= 7;
        let signed = form & 1 == 0;
        let narrow_result = form & 4 == 0;
        let width = if narrow_result { 32 } else { 64 };
        let fraction = if self.narrow { 23 } else { 52 };
        let bias = if self.narrow { 127 } else { 1023 };
        let positive_max = if signed {
            (1u64 << (width - 1)) - 1
        } else if narrow_result {
            u32::MAX as u64
        } else {
            u64::MAX
        };
        let negative_max = if signed { 1u64 << (width - 1) } else { 0 };
        self.e.emit(0x3c000001);

        self.magnitude(0);
        self.constant(self.infinity());
        self.int(0x56);
        let not_nan = self.e.emit(0x11000000);
        if sat {
            self.constant(0);
            self.int_ret(narrow_result);
        } else {
            self.conversion_trap(selector);
        }
        self.here(not_nan)?;

        self.magnitude(0);
        self.constant(bias << fraction); // |x| < 1, including subnormal and -0
        self.int(0x54);
        let at_least_one = self.e.emit(0x11000000);
        self.constant(0);
        self.int_ret(narrow_result);
        self.here(at_least_one)?;

        self.magnitude(0);
        self.constant(fraction);
        self.int(0x88);
        self.constant(bias);
        self.int(0x7d);
        self.set(1);
        self.get(1);
        self.constant(64);
        self.int(0x5a); // shift would discard magnitude bits (also catches infinity)
        let huge = self.e.emit(0x12000000);

        self.get(0);
        self.constant((1 << fraction) - 1);
        self.int(0x83);
        self.constant(1 << fraction);
        self.int(0x84);
        self.set(2);
        self.get(1);
        self.constant(fraction);
        self.int(0x54);
        let left = self.e.emit(0x11000000);
        self.get(2);
        self.constant(fraction);
        self.get(1);
        self.int(0x7d);
        self.int(0x88); // significand >> (fraction - exponent)
        self.set(2);
        let shifted = self.e.emit(0x10000000);
        self.here(left)?;
        self.get(2);
        self.get(1);
        self.constant(fraction);
        self.int(0x7d);
        self.int(0x86);
        self.set(2);
        self.here(shifted)?;

        self.get(0);
        self.constant(self.sign());
        self.int(0x83);
        let positive = self.e.emit(0x11000000);
        self.get(2);
        self.constant(negative_max);
        self.int(0x56);
        let negative_overflow = self.e.emit(0x12000000);
        self.constant(0);
        self.get(2);
        self.int(0x7d);
        self.int_ret(narrow_result);
        self.here(positive)?;
        self.get(2);
        self.constant(positive_max);
        self.int(0x56);
        let positive_overflow = self.e.emit(0x12000000);
        self.get(2);
        self.int_ret(narrow_result);

        self.here(huge)?;
        self.here(negative_overflow)?;
        self.here(positive_overflow)?;
        if sat {
            self.get(0);
            self.constant(self.sign());
            self.int(0x83);
            let positive = self.e.emit(0x11000000);
            self.constant(negative_max);
            self.int_ret(narrow_result);
            self.here(positive)?;
            self.constant(positive_max);
            self.int_ret(narrow_result);
        } else {
            self.conversion_trap(selector);
        }
        Ok(())
    }
    /// Emit ceil, floor, trunc or ties-to-even nearest for forms 0 through 3.
    /// Preserve signed zeros and canonicalize NaNs without host floating-point arithmetic.
    fn round(&mut self, form: u8) -> Result<()> {
        let fraction = if self.narrow { 23 } else { 52 };
        let bias = if self.narrow { 127 } else { 1023 };
        self.e.emit(0x3c000002);
        self.magnitude(0);
        self.constant(self.infinity());
        self.int(0x56);
        let not_nan = self.e.emit(0x11000000);
        self.constant(self.infinity() | (1 << (fraction - 1)));
        self.ret();
        self.here(not_nan)?;

        // All finite values beyond the significand precision are integral.
        // Infinity and signed zero also return unchanged.
        self.magnitude(0);
        self.constant((bias + fraction) << fraction);
        self.int(0x5a);
        let unchanged_large = self.e.emit(0x12000000);
        self.magnitude(0);
        let nonzero = self.e.emit(0x12000000);
        self.here(unchanged_large)?;
        self.get(0);
        self.ret();
        self.here(nonzero)?;

        self.magnitude(0);
        self.constant(bias << fraction);
        self.int(0x54);
        let normal = self.e.emit(0x11000000);
        self.get(0);
        self.constant(self.sign());
        self.int(0x83);
        self.set(2); // signed zero
        match form {
            0 => {
                self.get(2);
                self.int(0x50);
            }
            1 => {
                self.get(2);
            }
            2 => {
                self.constant(0);
            }
            _ => {
                self.magnitude(0);
                self.constant((bias - 1) << fraction); // exact half ties to zero
                self.int(0x56);
            }
        }
        let zero = self.e.emit(0x11000000);
        self.get(2);
        self.constant(bias << fraction);
        self.int(0x84);
        self.ret();
        self.here(zero)?;
        self.get(2);
        self.ret();
        self.here(normal)?;

        // k = fraction - unbiased exponent, 1 <= k <= fraction. Store
        // step=1<<k, truncated encoding, and discarded bits in locals 1..3.
        self.constant(bias + fraction);
        self.magnitude(0);
        self.constant(fraction);
        self.int(0x88);
        self.int(0x7d);
        self.set(1);
        self.constant(1);
        self.get(1);
        self.int(0x86);
        self.set(1);
        self.get(0);
        self.get(1);
        self.constant(1);
        self.int(0x7d);
        self.int(0x83);
        self.set(3);
        self.get(0);
        self.get(3);
        self.int(0x85); // clear discarded fraction without touching sign
        self.set(2);
        let mut unchanged = Vec::new();
        if form != 2 {
            self.get(3);
            unchanged.push(self.e.emit(0x11000000));
            if form == 3 {
                self.get(3);
                self.get(1);
                self.constant(1);
                self.int(0x88);
                self.int(0x56);
                let above_half = self.e.emit(0x12000000);
                self.get(3);
                self.get(1);
                self.constant(1);
                self.int(0x88);
                self.int(0x52);
                unchanged.push(self.e.emit(0x12000000));
                self.get(2);
                self.get(1);
                self.int(0x83); // tie: increment iff retained integer is odd
                unchanged.push(self.e.emit(0x11000000));
                self.here(above_half)?;
            } else {
                self.get(0);
                self.constant(self.sign());
                self.int(0x83);
                unchanged.push(self.e.emit(if form == 0 { 0x12000000 } else { 0x11000000 }));
            }
            self.get(2);
            self.get(1);
            self.int(0x7c); // carry through exponent naturally
            self.ret();
        }
        for jump in unchanged {
            self.here(jump)?;
        }
        self.get(2);
        self.ret();
        Ok(())
    }
    /// Emit abs, neg or copysign while preserving every non-sign payload bit.
    fn bits(&mut self, selector: u8) {
        self.get(0);
        if matches!(selector, 0x8c | 0x9a) {
            self.constant(self.sign());
            self.int(0x85); // xor
        } else {
            self.constant(self.mask());
            self.int(0x83); // and
            if matches!(selector, 0x98 | 0xa6) {
                self.get(1);
                self.constant(self.sign());
                self.int(0x83);
                self.int(0x84); // or
            }
        }
        self.ret();
    }
}
