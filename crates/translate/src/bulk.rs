//! Interruptible scalar lowering for private Wasm linear memories.
use super::{Emitter, Function, Operator, Result, Signature, Ty, ensure};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Helpers {
    exported: BTreeSet<u32>,
    sites: Vec<(usize, Transfer)>,
}

struct Transfer {
    dst: u32,
    src: Option<u32>,
}

impl Helpers {
    pub(super) fn memory_export(&mut self, mem: u32) {
        self.exported.insert(mem);
    }

    pub(super) fn lower(&mut self, e: &mut Emitter, op: &Operator<'_>) -> Result<bool> {
        let transfer = match *op {
            Operator::MemoryFill { mem } => Transfer {
                dst: mem,
                src: None,
            },
            Operator::MemoryCopy { dst_mem, src_mem } => Transfer {
                dst: dst_mem,
                src: Some(src_mem),
            },
            _ => return Ok(false),
        };
        if !e.dead {
            if let Some(src) = transfer.src {
                self.require_private(e, src)?;
            }
            self.require_private(e, transfer.dst)?;
            e.image.requires_owned_memory = true;
            self.sites.push((e.emit(CALL), transfer));
        }
        Ok(true)
    }

    fn require_private(&self, e: &Emitter, mem: u32) -> Result<()> {
        ensure!(
            !e.image.memories[mem as usize].shared && !self.exported.contains(&mem),
            "software bulk memory requires a private (unshared, unexported) memory: {mem}"
        );
        Ok(())
    }

    pub(super) fn finish(self, e: &mut Emitter) -> Result<()> {
        for (call, transfer) in self.sites {
            ensure!(
                e.image.words.len() < 4_000_000,
                "native code limit exceeded"
            );
            let origin = e.image.origins[call].expect("Wasm bulk origin");
            let width = |mem: u32| {
                if e.image.memories[mem as usize].wide {
                    Ty::I64
                } else {
                    Ty::I32
                }
            };
            let dst = width(transfer.dst);
            let value = transfer.src.map_or(Ty::I32, width);
            // Mixed-width copy takes an i32 length, regardless of direction.
            let len = if transfer.src.is_some() && value == Ty::I32 {
                Ty::I32
            } else {
                dst
            };
            let params = [dst, value, len];
            let index = e.image.functions.len();
            // The function + Wasm operator caps imply every helper fits inline CALL.
            ensure!(index <= 0xffffff, "bulk helper index exceeds U24");
            e.image.words[call] = CALL | index as u32;
            e.image.functions.push(Function {
                name: format!("[C1 helper: {}]", e.image.wasm[origin].text),
                entry: e.image.words.len() as u64 * 4,
                sig: Signature {
                    params: params.to_vec(),
                    results: vec![],
                },
                locals: 1,
                // Backward copy keeps a destination address below src + LEN.
                peak: if transfer.src == Some(transfer.dst) {
                    3
                } else {
                    2
                },
            });
            e.origin = Some(origin);
            e.dead = false;
            Body(e).emit(transfer, params)?;
        }
        Ok(())
    }
}

const CALL: u32 = 0x18000000;
const JZ: u32 = 0x11000000;
const JNZ: u32 = 0x12000000;
const DST: u64 = 0;
const VALUE: u64 = 1;
const LEN: u64 = 2;
const END: u64 = 3;

struct Body<'a>(&'a mut Emitter);

impl Body<'_> {
    fn get(&mut self, slot: u64) {
        self.0.index(0x20, 0x30, slot);
    }

    fn set(&mut self, slot: u64) {
        self.0.index(0x21, 0x31, slot);
    }

    fn int(&mut self, selector: u8) {
        self.0.emit(0x08000000 | u32::from(selector) << 16);
    }

    fn constant(&mut self, bits: u64) {
        self.0.constant(bits, false);
    }

    fn widen(&mut self, slot: u64, ty: Ty) {
        if ty == Ty::I32 {
            self.get(slot);
            self.int(0xad); // i64.extend_i32_u
            self.set(slot);
        }
    }

    fn jump_here(&mut self, jump: usize) -> Result<()> {
        self.0.patch_jump(jump, self.0.image.words.len())
    }

    fn bounds_trap(&mut self, slot: u64, mem: u32, write: bool, overflow: bool) {
        self.get(slot);
        let rights = if write { 2 } else { 1 };
        self.constant(u64::from(mem) | rights << 32 | u64::from(overflow) << 40 | 7 << 41);
        self.0.emit(0x1f000020); // TRAP memory bounds, matching native bulk diagnostics
    }

    fn preflight(&mut self, slot: u64, mem: u32, write: bool) -> Result<()> {
        // Widened slots use unsigned byte indices. The owned-memory profile
        // bounds the current page count, so pages << 16 is representable.
        self.get(slot);
        self.get(LEN);
        self.int(0x7c); // i64.add
        self.0.index(0x22, 0x32, END);
        self.get(slot);
        self.int(0x54); // i64.lt_u: end < offset iff addition wrapped
        let no_wrap = self.0.emit(JZ);
        // An exclusive end of 2^64 still has a representable last byte.
        self.get(END);
        let endpoint = self.0.emit(JZ);
        self.bounds_trap(slot, mem, write, true);
        self.jump_here(no_wrap)?;

        self.0.index(0x2b, 0x3b, u64::from(mem));
        self.constant(16);
        self.int(0x86); // i64.shl: pages to bytes
        self.get(END);
        self.int(0x54); // i64.lt_u: size < end, even for empty ranges
        let valid = self.0.emit(JZ);
        self.jump_here(endpoint)?;
        self.bounds_trap(slot, mem, write, false);
        self.jump_here(valid)
    }

    fn advance(&mut self, slot: u64, selector: u8) {
        self.get(slot);
        self.constant(1);
        self.int(selector);
        self.set(slot);
    }

    fn emit(&mut self, transfer: Transfer, [dst_ty, value_ty, len_ty]: [Ty; 3]) -> Result<()> {
        self.0.emit(0x3c000000); // PUSH.ZERO for END
        self.widen(LEN, len_ty);
        if let Some(src) = transfer.src {
            self.widen(VALUE, value_ty);
            self.preflight(VALUE, src, false)?;
        }
        self.widen(DST, dst_ty);
        self.preflight(DST, transfer.dst, true)?;

        self.get(LEN);
        let empty = self.0.emit(JZ);
        if transfer.src == Some(transfer.dst) {
            // Only overlapping ranges with dst > src must run backward.
            self.get(DST);
            self.get(VALUE);
            self.int(0x56); // i64.gt_u
            let low_to_high = self.0.emit(JZ);
            self.get(DST);
            self.get(VALUE);
            self.int(0x7d); // i64.sub, cannot underflow here
            self.get(LEN);
            self.int(0x54); // i64.lt_u
            let disjoint = self.0.emit(JZ);
            self.transfer_loop(&transfer, true)?;
            self.0.emit(0x16000000); // RET 0
            self.jump_here(low_to_high)?;
            self.jump_here(disjoint)?;
        }
        self.transfer_loop(&transfer, false)?;
        self.jump_here(empty)?;
        self.0.emit(0x16000000); // RET 0
        Ok(())
    }

    fn transfer_loop(&mut self, transfer: &Transfer, backward: bool) -> Result<()> {
        let start = self.0.image.words.len();
        if backward {
            self.advance(LEN, 0x7d); // use LEN - 1 as the next byte index
        }
        self.get(DST);
        if backward {
            self.get(LEN);
            self.int(0x7c); // i64.add
        }
        self.get(VALUE);
        if let Some(src) = transfer.src {
            if backward {
                self.get(LEN);
                self.int(0x7c); // i64.add
            }
            self.0.emit(0x45000000 | src << 16); // i32.load8_u
        }
        // Memory indices fit inline (at most 256 memories). Every individual
        // checked store is its own retirement, including at a page boundary.
        self.0.emit(0x52000000 | transfer.dst << 16); // i32.store8
        if !backward {
            self.advance(DST, 0x7c); // i64.add
            if transfer.src.is_some() {
                self.advance(VALUE, 0x7c);
            }
            self.advance(LEN, 0x7d); // i64.sub
        }
        self.get(LEN);
        let repeat = self.0.emit(JNZ);
        self.0.patch_jump(repeat, start)
    }
}
