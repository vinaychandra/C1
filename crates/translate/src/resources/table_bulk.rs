//! Private-table scalar helpers with complete range checks before the first store.
//!
//! Helper parameters are native slots: reference bits use I64 without conversion.
//! Loops retire one entry at a time, so externally aliased tables are not admitted.
use super::*;
use std::collections::BTreeSet;

/// Export exclusions and deferred native helper calls for table bulk operations.
#[derive(Default)]
pub(crate) struct TableHelpers {
    /// Externally visible tables cannot use a per-entry scalar implementation.
    exported: BTreeSet<u32>,
    /// Call word, destination and optional source for each reachable bulk site.
    sites: Vec<(usize, u32, Option<u32>)>,
}

impl TableHelpers {
    /// Record an exported table before any function body is lowered.
    pub(crate) fn table_export(&mut self, table: u32) {
        self.exported.insert(table);
    }

    /// Reserve a private helper call, rejecting externally visible operands.
    pub(crate) fn lower(&mut self, e: &mut Emitter, op: &Operator<'_>) -> Result<bool> {
        let (table, src) = match *op {
            Operator::TableFill { table } => (table, None),
            Operator::TableCopy {
                dst_table,
                src_table,
            } => (dst_table, Some(src_table)),
            _ => return Ok(false),
        };
        if !e.dead {
            ensure!(
                !self.exported.contains(&table) && src.is_none_or(|s| !self.exported.contains(&s)),
                "software table bulk requires private (unexported) tables"
            );
            e.image.requires_owned_table = true;
            self.sites.push((e.emit(0x18000000), table, src));
        }
        Ok(true)
    }

    /// Append helpers after Wasm functions, preserving source attribution and indices.
    pub(crate) fn finish(self, e: &mut Emitter) -> Result<()> {
        for (call, table, src) in self.sites {
            ensure!(
                e.image.words.len() < 4_000_000,
                "native code limit exceeded"
            );
            let index = e.image.functions.len();
            ensure!(index <= 0xffffff, "table helper index exceeds U24");
            let origin = e.image.origins[call].expect("Wasm table bulk origin");
            let width = if e.image.tables[table as usize].wide {
                Ty::I64
            } else {
                Ty::I32
            };
            let value = src.map_or(Ty::I64, |s| {
                if e.image.tables[s as usize].wide {
                    Ty::I64
                } else {
                    Ty::I32
                }
            });
            // Mixed-width table.copy uses the smaller index type for its length.
            let len = if width == Ty::I32 || value == Ty::I32 {
                Ty::I32
            } else {
                Ty::I64
            };
            e.image.words[call] = 0x18000000 | index as u32;
            e.image.functions.push(Function {
                name: format!("[C1 helper: {}]", e.image.wasm[origin].text),
                entry: e.image.words.len() as u64 * 4,
                sig: Signature {
                    params: vec![width, value, len],
                    results: vec![],
                },
                locals: 0,
                peak: if src == Some(table) { 3 } else { 2 },
            });
            e.origin = Some(origin);
            e.dead = false;
            let mut body = Body(e);
            body.widen(0, width);
            body.widen(2, len);
            if let Some(source) = src {
                body.widen(1, value);
                body.preflight(1, source)?;
            }
            body.preflight(0, table)?;
            body.get(2);
            let empty = body.0.emit(0x11000000);
            if src == Some(table) {
                // Backward is safe for all rightward copies, overlapping or not.
                body.get(0);
                body.get(1);
                body.int(0x56);
                let forward = body.0.emit(0x11000000);
                body.transfer_loop(table, src, true)?;
                body.0.emit(0x16000000);
                body.here(forward)?;
            }
            body.transfer_loop(table, src, false)?;
            body.here(empty)?;
            body.0.emit(0x16000000);
        }
        Ok(())
    }
}

/// Native helper builder using destination, value/source and count parameter slots.
struct Body<'a>(
    /// Shared image emitter with the original bulk operation's origin.
    &'a mut Emitter,
);

impl Body<'_> {
    /// Push an unsigned helper slot.
    fn get(&mut self, slot: u64) {
        self.0.index(0x20, 0x30, slot);
    }
    /// Replace an unsigned helper slot.
    fn set(&mut self, slot: u64) {
        self.0.index(0x21, 0x31, slot);
    }
    /// Emit an integer operation using its Wasm selector.
    fn int(&mut self, selector: u32) {
        self.0.emit(0x08000000 | selector << 16);
    }
    /// Resolve a branch to the next word.
    fn here(&mut self, branch: usize) -> Result<()> {
        self.0.patch_jump(branch, self.0.image.words.len())
    }
    /// Canonicalize narrow indices without truncating Table64 values or reference bits.
    fn widen(&mut self, slot: u64, width: Ty) {
        if width == Ty::I32 {
            self.get(slot);
            self.int(0xad);
            self.set(slot);
        }
    }
    /// Report the first invalid range's starting index and table identity.
    fn trap(&mut self, slot: u64, table: u32) {
        self.get(slot);
        self.0.constant(table.into(), false);
        self.0.emit(0x1f000040);
    }
    /// Check start <= size and len <= size - start without wrapping an exclusive end.
    /// Zero counts still require a valid start, including exactly one-past-end.
    fn preflight(&mut self, slot: u64, table: u32) -> Result<()> {
        self.get(slot);
        self.0.index(0x2a, 0x3a, table.into());
        self.int(0x56); // i64.gt_u
        let valid_start = self.0.emit(0x11000000);
        self.trap(slot, table);
        self.here(valid_start)?;
        self.0.index(0x2a, 0x3a, table.into());
        self.get(slot);
        self.int(0x7d); // size - start cannot underflow
        self.get(2);
        self.int(0x54); // available < length
        let valid_length = self.0.emit(0x11000000);
        self.trap(slot, table);
        self.here(valid_length)
    }
    /// Advance a loop parameter by one entry with add or subtract.
    fn advance(&mut self, slot: u64, selector: u32) {
        self.get(slot);
        self.0.constant(1, false);
        self.int(selector);
        self.set(slot);
    }
    /// Transfer a nonempty checked range, preserving original entries under overlap.
    fn transfer_loop(&mut self, table: u32, src: Option<u32>, backward: bool) -> Result<()> {
        let start = self.0.image.words.len();
        if backward {
            self.advance(2, 0x7d);
        }
        self.get(0);
        if backward {
            self.get(2);
            self.int(0x7c);
        }
        self.get(1);
        if let Some(source) = src {
            if backward {
                self.get(2);
                self.int(0x7c);
            }
            self.0.index(0x28, 0x38, source.into());
        }
        self.0.index(0x29, 0x39, table.into());
        if !backward {
            self.advance(0, 0x7c);
            if src.is_some() {
                self.advance(1, 0x7c);
            }
            self.advance(2, 0x7d);
        }
        self.get(2);
        let repeat = self.0.emit(0x12000000);
        self.0.patch_jump(repeat, start)
    }
}
