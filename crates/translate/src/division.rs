//! Integer division and remainder implemented with base-C1 shifts and subtraction.
//!
//! `Op::decode` identifies the eight Wasm forms. `Helpers::lower` reserves a
//! private call and `Helpers::finish` emits its body after the original functions.
//! The loop tests a shifted dividend before shifting the divisor, avoiding lost
//! high bits. Explicit traps preserve native arithmetic diagnostics.
use super::{Emitter, Function, Result, Signature, Ty, ensure};

/// Width, signedness and result selection for one integer division family operation.
#[derive(Clone, Copy)]
pub(super) struct Op {
    /// Original Wasm opcode used in arithmetic trap diagnostics.
    selector: u8,
    /// Select 32-bit arithmetic rather than 64-bit arithmetic.
    narrow: bool,
    /// Normalize signed operands to magnitudes and restore the result sign.
    signed: bool,
    /// Return the residual dividend rather than accumulating a quotient.
    remainder: bool,
}

impl Op {
    /// Recognize signed and unsigned i32/i64 division and remainder selectors.
    pub(super) fn decode(selector: u8) -> Option<Self> {
        let (narrow, form) = match selector {
            0x6d..=0x70 => (true, selector - 0x6d),
            0x7f..=0x82 => (false, selector - 0x7f),
            _ => return None,
        };
        Some(Self {
            selector,
            narrow,
            signed: form % 2 == 0,
            remainder: form >= 2,
        })
    }

    /// Locate the saved sign after any quotient slot needed by this operation.
    fn sign_slot(self) -> u64 {
        if self.remainder {
            QUOTIENT
        } else {
            QUOTIENT + 1
        }
    }
}

/// Division bodies reserved in the same order as their private function indices.
#[derive(Default)]
pub(super) struct Helpers(/** Pending origins and operations. */ Vec<(usize, Op)>);

impl Helpers {
    /// Reserve the next helper index and emit an ordinary call at a reachable site.
    pub(super) fn lower(&mut self, e: &mut Emitter, op: Op) {
        // The Wasm function section was read in full before any bodies. Reserve
        // indices after that prefix; append bodies only after all Wasm code.
        let target = e.image.functions.len() + self.0.len();
        self.0.push((e.origin.expect("Wasm division origin"), op));
        e.index(0x18, 0x1c, target as u64);
    }

    /// Append reserved bodies before other helper families, preserving their call indices.
    pub(super) fn finish(self, e: &mut Emitter) -> Result<()> {
        for (origin, op) in self.0 {
            ensure!(
                e.image.words.len() < 4_000_000,
                "native code limit exceeded"
            );
            let ty = if op.narrow { Ty::I32 } else { Ty::I64 };
            let locals = 1 + u32::from(!op.remainder) + u32::from(op.signed);
            e.image.functions.push(Function {
                name: format!("[C1 helper: {}]", e.image.wasm[origin].text),
                entry: e.image.words.len() as u64 * 4,
                sig: Signature {
                    params: vec![ty; 2],
                    results: vec![ty],
                },
                locals,
                // A, B, and bit are simultaneously live for A - (B << bit).
                peak: 3,
            });
            // Even the prologue and trapping word map to the original operation.
            e.origin = Some(origin);
            e.dead = false;
            Body { e, op }.emit(locals)?;
        }
        Ok(())
    }
}

/// Dividend parameter, updated to the remaining unsigned magnitude.
const A: u64 = 0;
/// Divisor parameter, normalized to an unsigned magnitude for signed forms.
const B: u64 = 1;
/// Scratch slot holding the descending bit position.
const BIT: u64 = 2;
/// Quotient accumulator slot, reused for the sign in remainder-only helpers.
const QUOTIENT: u64 = 3;
/// Branch-on-zero opcode awaiting its word displacement.
const JZ: u32 = 0x11000000;
/// Branch-on-nonzero opcode awaiting its word displacement.
const JNZ: u32 = 0x12000000;

/// Width-specialized builder for one division or remainder helper.
struct Body<'a> {
    /// Shared code and source-mapping destination.
    e: &'a mut Emitter,
    /// Arithmetic form controlling emitted instructions and traps.
    op: Op,
}

impl Body<'_> {
    /// Push one arithmetic state slot.
    fn get(&mut self, slot: u64) {
        self.e.index(0x20, 0x30, slot);
    }

    /// Store the next arithmetic state value into a local slot.
    fn set(&mut self, slot: u64) {
        self.e.index(0x21, 0x31, slot);
    }

    /// Push a constant truncated to the operation's integer width.
    fn constant(&mut self, bits: u64) {
        let bits = if self.op.narrow {
            bits & u32::MAX as u64
        } else {
            bits
        };
        self.e.constant(bits, self.op.narrow);
    }

    /// Select the 32-bit or 64-bit base instruction for this helper.
    fn int(&mut self, i32_selector: u8, i64_selector: u8) {
        let selector = if self.op.narrow {
            i32_selector
        } else {
            i64_selector
        };
        self.e.emit(0x08000000 | u32::from(selector) << 16);
    }

    /// Emit an arithmetic trap with the original native DIV word as diagnostic data.
    fn trap(&mut self, cause: u32) {
        // Match the native arithmetic diagnostics. The selector is data in a
        // CONST record, never an executable DIV instruction.
        self.e
            .constant(0x08000000 | u64::from(self.op.selector) << 16, true);
        self.constant(0);
        self.e.emit(0x1f000000 | cause);
    }

    /// Resolve a forward arithmetic branch to the next word.
    fn jump_here(&mut self, jump: usize) -> Result<()> {
        self.e.patch_jump(jump, self.e.image.words.len())
    }

    /// Replace a negative signed operand with its wrapping unsigned magnitude.
    fn magnitude(&mut self, slot: u64) -> Result<()> {
        self.get(slot);
        self.constant(0);
        self.int(0x48, 0x53); // lt_s
        let nonnegative = self.e.emit(JZ);
        self.constant(0);
        self.get(slot);
        self.int(0x6b, 0x7d); // wrapping negation also gives the magnitude of MIN
        self.set(slot);
        self.jump_here(nonnegative)
    }

    /// Build zero/overflow checks, unsigned long division and signed result restoration.
    fn emit(&mut self, locals: u32) -> Result<()> {
        let width = if self.op.narrow { 32 } else { 64 };
        self.e.emit(0x3c000000 | (locals - 1)); // PUSH.ZERO
        self.get(B);
        self.int(0x45, 0x50); // eqz
        let nonzero = self.e.emit(JZ);
        self.trap(0x10);
        self.jump_here(nonzero)?;

        if self.op.signed && !self.op.remainder {
            self.get(A);
            self.constant(1 << (width - 1));
            self.int(0x46, 0x51); // eq
            let not_min = self.e.emit(JZ);
            self.get(B);
            self.constant(u64::MAX);
            self.int(0x46, 0x51); // eq
            let not_minus_one = self.e.emit(JZ);
            self.trap(0x11);
            self.jump_here(not_min)?;
            self.jump_here(not_minus_one)?;
        }
        if self.op.signed {
            // Quotient sign is A xor B; remainder sign is A only.
            self.get(A);
            if !self.op.remainder {
                self.get(B);
                self.int(0x73, 0x85); // xor
            }
            self.constant(0);
            self.int(0x48, 0x53); // lt_s
            self.set(self.op.sign_slot());
            self.magnitude(A)?;
            self.magnitude(B)?;
        }

        // Process bit positions from width-1 down to 0. A is the remaining
        // dividend. Test (A >> bit) >= B BEFORE forming (B << bit): when
        // the test succeeds the shifted divisor fits, even with its high bit set.
        self.constant(width);
        self.set(BIT);
        let start = self.e.image.words.len();
        self.get(BIT);
        self.constant(1);
        self.int(0x6b, 0x7d); // sub
        self.set(BIT);

        self.get(A);
        self.get(BIT);
        self.int(0x76, 0x88); // shr_u
        self.get(B);
        self.int(0x4f, 0x5a); // ge_u
        let skip = self.e.emit(JZ);
        self.get(A);
        self.get(B);
        self.get(BIT);
        self.int(0x74, 0x86); // shl
        self.int(0x6b, 0x7d); // sub
        self.set(A);
        if !self.op.remainder {
            self.constant(1);
            self.get(BIT);
            self.int(0x74, 0x86); // shl
            self.get(QUOTIENT);
            self.int(0x72, 0x84); // or
            self.set(QUOTIENT);
        }
        self.jump_here(skip)?;
        self.get(BIT);
        let repeat = self.e.emit(JNZ);
        self.e.patch_jump(repeat, start)?;

        let result = if self.op.remainder { A } else { QUOTIENT };
        if self.op.signed {
            self.constant(0);
            self.get(result);
            self.int(0x6b, 0x7d); // negative candidate
            self.get(result); // nonnegative candidate
            self.get(self.op.sign_slot());
            self.e.emit(0x03000000); // SELECT
        } else {
            self.get(result);
        }
        if self.op.narrow && self.op.remainder {
            // No subtraction may have run: canonicalize the original slot.
            self.e.emit(0x08a70000); // i32.wrap_i64
        }
        self.e.emit(0x16000001); // RET 1
        Ok(())
    }
}
