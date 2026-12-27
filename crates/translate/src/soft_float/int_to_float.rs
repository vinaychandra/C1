//! Bounded integer-only conversion to IEEE binary32/binary64, rounding once to nearest even.

use super::{Body, Result};

impl Body<'_> {
    /// Convert i32_s, i32_u, i64_s or i64_u (forms 0..=3) into the destination float width.
    /// Locals hold magnitude (0), sign (1), exponent (2), shift (3), significand (4),
    /// remainder (5) and halfway threshold (6). Every path uses at most three operand slots.
    pub(super) fn convert_integer(&mut self, form: u8) -> Result<()> {
        let fraction = if self.narrow { 23 } else { 52 };
        let bias = if self.narrow { 127 } else { 1023 };
        self.e.emit(0x3c000005); // six zero-initialized locals
        if form & 2 == 0 {
            self.get(0);
            self.int(if form & 1 == 0 { 0xac } else { 0xad });
            self.set(0); // discard noncanonical high i32 slot bits
        }
        if form & 1 == 0 {
            self.get(0);
            self.constant(0);
            self.int(0x53); // i64.lt_s
            let positive = self.e.emit(0x11000000);
            self.constant(self.sign());
            self.set(1);
            self.constant(0);
            self.get(0);
            self.int(0x7d); // unsigned magnitude also handles INT64_MIN
            self.set(0);
            self.here(positive)?;
        }
        self.get(0);
        let nonzero = self.e.emit(0x12000000);
        self.constant(0);
        self.ret();
        self.here(nonzero)?;

        self.constant(63);
        self.get(0);
        self.int(0x79); // i64.clz
        self.int(0x7d);
        self.set(2);
        self.get(2);
        self.constant(fraction);
        self.int(0x56); // exponent > fraction requires rounding
        let rounded = self.e.emit(0x12000000);
        self.get(0);
        self.constant(fraction);
        self.get(2);
        self.int(0x7d);
        self.int(0x86);
        self.set(4);
        let pack = self.e.emit(0x10000000);
        self.here(rounded)?;

        // 1 <= shift <= 40 for binary32, or <= 11 for binary64: no shift by 64.
        self.get(2);
        self.constant(fraction);
        self.int(0x7d);
        self.set(3);
        self.get(0);
        self.get(3);
        self.int(0x88);
        self.set(4);
        self.get(0);
        self.constant(1);
        self.get(3);
        self.int(0x86);
        self.constant(1);
        self.int(0x7d);
        self.int(0x83);
        self.set(5);
        self.constant(1);
        self.get(3);
        self.constant(1);
        self.int(0x7d);
        self.int(0x86);
        self.set(6);
        self.get(5);
        self.get(6);
        self.int(0x56);
        let increment = self.e.emit(0x12000000);
        self.get(5);
        self.get(6);
        self.int(0x52);
        let below_half = self.e.emit(0x12000000);
        self.get(4);
        self.constant(1);
        self.int(0x83);
        let even_tie = self.e.emit(0x11000000);
        self.here(increment)?;
        self.get(4);
        self.constant(1);
        self.int(0x7c);
        self.set(4);

        self.here(pack)?;
        self.here(below_half)?;
        self.here(even_tie)?;
        // Adding the implicit leading bit to exponent-1 also propagates rounding carry.
        self.get(2);
        self.constant(bias - 1);
        self.int(0x7c);
        self.constant(fraction);
        self.int(0x86);
        self.get(4);
        self.int(0x7c);
        self.get(1);
        self.int(0x84);
        self.ret();
        Ok(())
    }
}
