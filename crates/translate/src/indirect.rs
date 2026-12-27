//! Dispatch local funcref handles using only sealed branches and direct calls.
//!
//! `Dispatch::lower` captures one table lookup, checks null, then searches only
//! structurally compatible functions. References must belong to this image:
//! zero denotes null and function index plus one denotes a local function.
use super::{Emitter, Result, ensure};
use std::collections::BTreeMap;
use wasmparser::types::{CoreTypeId, TypesRef};

/// Module-wide limit on emitted candidate comparisons across all indirect sites.
const MAX_ARMS: usize = 250_000;

/// Lazily built signature index and cumulative dispatch expansion budget.
#[derive(Default)]
pub(super) struct Dispatch {
    /// Shared structural-signature lookup, built at the first reachable call site.
    index: Option<Index>,
    /// Candidate arms emitted so far, including repeated candidates at distinct sites.
    arms: usize,
}

/// Function candidates grouped by parameter and result sequences, not type-ID identity.
struct Index {
    /// Validated type IDs mapped to structural-signature buckets.
    by_type: BTreeMap<CoreTypeId, usize>,
    /// Local function indices in each compatible signature group.
    buckets: Vec<Vec<u32>>,
}

impl Index {
    /// Intern structural signatures once and assign each function to its candidate group.
    fn new(types: TypesRef<'_>) -> Self {
        let mut signatures = BTreeMap::new();
        let mut by_type = BTreeMap::new();
        // With GC disabled, equivalent declarations can have different type
        // IDs. Intern the actual parameter/result sequences once instead.
        for i in 0..types.core_type_count_in_module() {
            let id = types.core_type_at_in_module(i);
            let signature = types.get(id).unwrap().unwrap_func();
            let next = signatures.len();
            let bucket = *signatures.entry(signature).or_insert(next);
            by_type.insert(id, bucket);
        }
        let mut buckets = vec![Vec::new(); signatures.len()];
        for f in 0..types.function_count() {
            buckets[by_type[&types.core_function_at(f)]].push(f);
        }
        Self { by_type, buckets }
    }
}

impl Dispatch {
    /// Return whether this site has a way to return normally. The private
    /// local is shared with br_table and already counted in the frame.
    pub(super) fn lower(
        &mut self,
        e: &mut Emitter,
        types: TypesRef<'_>,
        ty: u32,
        table: u32,
        scratch: u32,
    ) -> Result<bool> {
        let index = self.index.get_or_insert_with(|| Index::new(types));
        let candidates = &index.buckets[index.by_type[&types.core_type_at_in_module(ty)]];
        self.arms += candidates.len();
        ensure!(
            self.arms <= MAX_ARMS,
            "call_indirect dispatch arm limit exceeded"
        );

        // Preserve a normalized index for the two software traps. TABLE.GET
        // owns the bounds check; the exact reference it returns is saved once.
        if !e.image.tables[table as usize].wide {
            e.emit(0x08ad0000); // i64.extend_i32_u
        }
        e.index(0x22, 0x32, scratch.into());
        e.index(0x20, 0x30, scratch.into());
        e.index(0x28, 0x38, table.into());
        e.index(0x21, 0x31, scratch.into());
        e.index(0x20, 0x30, scratch.into());
        e.emit(0x08500000); // i64.eqz
        let null = e.emit(0x12000000);

        let mut exits = Vec::with_capacity(candidates.len());
        for &target in candidates {
            e.index(0x20, 0x30, scratch.into());
            e.constant(u64::from(target) + 1, false);
            e.emit(0x08510000); // i64.eq, not a truncated handle comparison
            let miss = e.emit(0x11000000);
            e.emit(0x02000001); // remove the saved index, leaving Wasm arguments
            e.index(0x18, 0x1c, target.into());
            exits.push(e.emit(0x10000000));
            e.patch_jump(miss, e.image.words.len())?;
        }
        e.constant(table.into(), false);
        e.emit(0x1f000042);
        e.patch_jump(null, e.image.words.len())?;
        e.constant(table.into(), false);
        e.emit(0x1f000041);
        for exit in exits {
            e.patch_jump(exit, e.image.words.len())?;
        }
        Ok(!candidates.is_empty())
    }
}
