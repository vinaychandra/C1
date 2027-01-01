//! Turn a binary WebAssembly module into C1 instructions and their debug map.
//!
//! [`translate`] targets the default CPU. Use [`translate_with_features`] to select
//! a different set of extensions. The translator validates the module before emitting
//! code and checks the finished [`Image`] before returning it. It never runs the guest.
//!
//! For ordinary guest imports, [`link::translate_linked`] binds a single stateless
//! provider. [`translate_with_system_imports`] instead allows specific native
//! operations. Neither path lets an input module grant itself authority.
//! The [`relaxed`] experiment is separate from Draft 2 admission.
//!
//! For example, integer division can use a `DIV` instruction or call a private
//! function that uses shifts and subtraction. Both point back to the same Wasm
//! operation. Only the second needs an extra call frame, and the debugger can step
//! through every instruction in that frame.
//!
//! ```
//! use c1_translate::{translate, translate_with_features};
//!
//! let wasm = wat::parse_str(r#"(module
//!     (func (export "run") (param i32) (result i32)
//!         local.get 0 i32.const 2 i32.div_s))"#)?;
//! let native = translate(&wasm)?;
//! let base = translate_with_features(&wasm, 0)?;
//! assert_ne!(native.required & c1_isa::DIV, 0);
//! assert_eq!(base.required, 0);
//! assert!(base.functions.len() > native.functions.len()); // The division helper.
//! # Ok::<(), anyhow::Error>(())
//! ```

pub mod board;
mod bulk;
mod control;
mod division;
mod indirect;
pub mod link;
pub mod relaxed;
mod resources;
mod soft_float;
mod system;
use anyhow::{Result, bail, ensure};
use c1_isa::{Function, Image, Signature, Ty, WasmOp};
pub use system::{SYSTEM_IMPORTS, SystemImport};
use wasmparser::{Operator, Parser, Payload, ValType, ValidPayload, Validator};

/// Map supported scalar and nullable reference types to C1 signature slots.
fn ty(t: ValType) -> Result<Ty> {
    Ok(match t {
        ValType::I32 => Ty::I32,
        ValType::I64 => Ty::I64,
        ValType::F32 => Ty::F32,
        ValType::F64 => Ty::F64,
        ValType::Ref(r) if r == wasmparser::RefType::FUNCREF => Ty::FuncRef,
        ValType::Ref(r) if r == wasmparser::RefType::EXTERNREF => Ty::ExternRef,
        _ => bail!("unsupported value type: {t}"),
    })
}

/// Derive a readable Wasm mnemonic from wasmparser's visitor name.
fn mnemonic(op: &Operator<'_>) -> String {
    /// Match every known operator without retaining its immediate operands.
    macro_rules! names {
        ($( @$proposal:ident $name:ident $({ $($arg:ident: $argty:ty),* })? => $visit:ident ($($ann:tt)*))*) => {
            match op { $(Operator::$name $( { $($arg: _),* } )? => stringify!($visit),)* _ => "visit_unknown" }
        };
    }
    let name = wasmparser::for_each_operator!(names).trim_start_matches("visit_");
    let mut name = name.to_owned();
    for prefix in [
        "i32_", "i64_", "f32_", "f64_", "local_", "global_", "memory_", "table_", "ref_", "data_",
        "elem_", "atomic_",
    ] {
        if name.starts_with(prefix) {
            name.replace_range(prefix.len() - 1..prefix.len(), ".");
            break;
        }
    }
    name = name.replace("atomic_", "atomic.");
    for stem in ["rmw_", "rmw8_", "rmw16_", "rmw32_"] {
        name = name.replace(stem, &(stem.trim_end_matches('_').to_owned() + "."));
    }
    name
}
/// Render debug text, retaining indices, memory immediates and NaN payload bits.
fn text(op: &Operator<'_>) -> String {
    let name = mnemonic(op);
    if let Some(m) = resources::memarg(op)
        && let wasmparser::MemArgTarget::Memory(memory) = m.target
    {
        return format!(
            "{name} {memory} offset={} align={}",
            m.offset,
            1u64 << m.align
        );
    }
    match op {
        Operator::I32Const { value } => format!("{name} {value}"),
        Operator::I64Const { value } => format!("{name} {value}"),
        Operator::F32Const { value } => {
            let bits = value.bits();
            if f32::from_bits(bits).is_nan() {
                format!(
                    "{name} {}nan:{:#x}",
                    if bits >> 31 != 0 { "-" } else { "" },
                    bits & 0x7fffff
                )
            } else {
                format!("{name} {:?}", f32::from_bits(bits))
            }
        }
        Operator::F64Const { value } => {
            let bits = value.bits();
            if f64::from_bits(bits).is_nan() {
                format!(
                    "{name} {}nan:{:#x}",
                    if bits >> 63 != 0 { "-" } else { "" },
                    bits & 0xfffffffffffff
                )
            } else {
                format!("{name} {:?}", f64::from_bits(bits))
            }
        }
        Operator::LocalGet { local_index }
        | Operator::LocalSet { local_index }
        | Operator::LocalTee { local_index } => format!("{name} {local_index}"),
        Operator::Call { function_index }
        | Operator::ReturnCall { function_index }
        | Operator::RefFunc { function_index } => format!("{name} {function_index}"),
        Operator::CallIndirect {
            type_index,
            table_index,
        }
        | Operator::ReturnCallIndirect {
            type_index,
            table_index,
        } => format!("{name} table={table_index} type={type_index}"),
        Operator::Br { relative_depth } | Operator::BrIf { relative_depth } => {
            format!("{name} {relative_depth}")
        }
        Operator::BrTable { targets } => format!(
            "{name} {}{}",
            targets
                .targets()
                .map(|x| x.unwrap().to_string() + " ")
                .collect::<String>(),
            targets.default()
        ),
        Operator::Block { blockty } | Operator::Loop { blockty } | Operator::If { blockty } => {
            match blockty {
                wasmparser::BlockType::Empty => name,
                wasmparser::BlockType::Type(t) => format!("{name} (result {t})"),
                wasmparser::BlockType::FuncType(i) => format!("{name} (type {i})"),
            }
        }
        Operator::GlobalGet { global_index } | Operator::GlobalSet { global_index } => {
            format!("{name} {global_index}")
        }
        Operator::MemorySize { mem }
        | Operator::MemoryGrow { mem }
        | Operator::MemoryFill { mem } => format!("{name} {mem}"),
        Operator::MemoryCopy { dst_mem, src_mem } => format!("{name} {dst_mem} {src_mem}"),
        Operator::MemoryInit { mem, data_index } => format!("{name} {mem} {data_index}"),
        Operator::TableGet { table }
        | Operator::TableSet { table }
        | Operator::TableGrow { table }
        | Operator::TableFill { table }
        | Operator::TableSize { table } => format!("{name} {table}"),
        Operator::TableCopy {
            dst_table,
            src_table,
        } => format!("{name} {dst_table} {src_table}"),
        Operator::RefNull { hty } => format!(
            "{name} {}",
            if *hty == wasmparser::HeapType::FUNC {
                "func"
            } else {
                "extern"
            }
        ),
        _ => name,
    }
}

/// Accumulate native words and defer aligned literal placement until publication.
#[derive(Default)]
struct Emitter {
    /// Owned code, instance declarations and source mappings under construction.
    image: Image,
    /// Instruction word indices paired with their pending 64-bit record slots.
    records: Vec<(usize, Vec<u64>)>,
    /// Wasm operation index assigned to each newly emitted word, if any.
    origin: Option<usize>,
    /// Suppress code and records for a validated but unreachable operation.
    dead: bool,
}
impl Emitter {
    /// Append a word and its origin, returning the word index even when suppressed.
    fn emit(&mut self, word: u32) -> usize {
        let pc = self.image.words.len();
        if self.dead {
            return pc;
        }
        self.image.words.push(word);
        self.image.origins.push(self.origin);
        pc
    }
    /// Emit an opcode with a deferred PC-relative record, unless code is dead.
    fn record(&mut self, opcode: u32, values: &[u64]) {
        if self.dead {
            return;
        }
        let pc = self.emit(opcode << 24);
        self.records.push((pc, values.to_vec()));
    }
    /// Choose a 24-bit inline index or the corresponding extended-record form.
    fn index(&mut self, opcode: u32, extended: u32, index: u64) {
        if index <= 0xffffff {
            self.emit(opcode << 24 | index as u32);
        } else {
            self.record(extended, &[index]);
        }
    }
    /// Encode a signed 24-bit constant when possible, otherwise preserve its bits in a record.
    fn constant(&mut self, value: u64, narrow: bool) {
        let signed = if narrow {
            value as u32 as i32 as i64
        } else {
            value as i64
        };
        if (-8388608..8388608).contains(&signed) {
            self.emit((if narrow { 4 } else { 5 }) << 24 | signed as u32 & 0xffffff);
        } else {
            self.record(6, &[value]);
        }
    }
    /// Place 8-byte-aligned records and reject invalid encodings before returning the image.
    /// Reserve-only locals are forbidden because this producer has no initialization proof.
    fn finish(mut self) -> Result<Image> {
        ensure!(
            self.image.words.len() <= 4_000_000,
            "native code limit exceeded"
        );
        let mut address = (self.image.words.len() as u64 * 4 + 7) & !7;
        for (pc, values) in self.records {
            let disp = (address as i64 - ((pc as i64 * 4) & !7)) / 8;
            ensure!(
                (-8388608..8388608).contains(&disp),
                "record displacement exceeds P24"
            );
            self.image.words[pc] |= disp as u32 & 0xffffff;
            for v in values {
                self.image.records.insert(address, v);
                address += 8;
            }
        }
        for (index, &word) in self.image.words.iter().enumerate() {
            // This producer has no definite-initialization proof for reserve-only locals.
            ensure!(
                word >> 24 != 0x3d,
                "unproved locals.reserve at word {index}"
            );
            ensure!(
                c1_isa::validate_encoding(
                    word,
                    index as u64 * 4,
                    self.image.required,
                    &self.image.records
                ),
                "invalid emitted C1 encoding at word {index}"
            );
        }
        Ok(self.image)
    }
}

/// Validate a binary Wasm module and emit an [`Image`] for the default C1 feature set.
/// Unsupported operations fail before any image reaches the caller.
pub fn translate(bytes: &[u8]) -> Result<Image> {
    translate_with_features(bytes, c1_isa::DEFAULT_FEATURES)
}

/// Translate for an explicit native capability mask, rejecting unmet requirements.
///
/// The translator emits private functions for operations the target lacks:
///
/// - Without `DIV`, helpers implement integer division and remainder.
/// - Without `BULK`, helpers implement fill and copy on private memory. The host
///   must provide stable RAM with no aliases, even within a single memory.
/// - Without `FP`, helpers implement sign operations, comparisons, min/max,
///   integral rounding and conversions between integers and floats in both
///   directions. Floating-point arithmetic and precision changes still need `FP`.
///
/// Each helper call needs space on both the operand and control stacks.
pub fn translate_with_features(bytes: &[u8], target: u64) -> Result<Image> {
    translate_impl(bytes, target, &[])
}

/// Translate direct `c1` imports explicitly approved by exact field name.
///
/// Checked-request imports use the fixed §6.3 ABI. The separate runtime imports
/// also require explicit approval. `context_switch`, `irq_schedule`,
/// `device_write32`, `device_write64`, and `context_yield() -> i32` emit fixed
/// native words and preserve their `i32` status result. Approval never chooses
/// an opcode or grants runtime authority.
/// Default translation continues to reject all imports.
///
/// All checked forms in DRAFT2-ISA §6.3 use the effect's lower_snake_case name
/// (`auth_grant`, `image_seal`, `context_create`, etc.). Their arguments follow
/// the specification's deepest-first order: references and counts are `i64`,
/// selectors/rights are `i32`; status is the topmost `i32` result. The full
/// creation ABI is `domain_create_checked(i64) -> (i64, i32)`. The `domain_create`
/// convenience form hides status, as does the separate runtime alias
/// `grant_issue_handle(i64, i64, i64, i64, i32) -> i64`, which returns the
/// native `grant_issue` handle unchanged, including zero.
///
/// Imported functions cannot be reexported, referenced, tabled or tail-called.
/// Modules containing system imports cannot have a start function or indirect
/// calls (including unreachable ones). Local direct calls and tail calls retain
/// their original indices. Import descriptors point to traps, not entry wrappers.
pub fn translate_with_system_imports(bytes: &[u8], target: u64, allowed: &[&str]) -> Result<Image> {
    translate_impl(bytes, target, allowed)
}

/// Shared validation and emission path; an empty import policy grants nothing.
fn translate_impl(bytes: &[u8], target: u64, allowed: &[&str]) -> Result<Image> {
    translate_scoped(bytes, target, allowed, false)
}

/// Board admission is opt-in; ordinary callers retain the original import policy.
fn translate_scoped(bytes: &[u8], target: u64, allowed: &[&str], board: bool) -> Result<Image> {
    ensure!(
        target & !c1_isa::DEFAULT_FEATURES == 0,
        "unknown target features"
    );
    ensure!(
        bytes.len() <= 16 * 1024 * 1024,
        "module exceeds 16 MiB limit"
    );
    use wasmparser::WasmFeatures as F;
    let features = F::MUTABLE_GLOBAL
        | F::SATURATING_FLOAT_TO_INT
        | F::SIGN_EXTENSION
        | F::REFERENCE_TYPES
        | F::MULTI_VALUE
        | F::BULK_MEMORY
        | F::THREADS
        | F::TAIL_CALL
        | F::FLOATS
        | F::MULTI_MEMORY
        | F::MEMORY64
        | F::GC_TYPES;
    let features = if board {
        features & !(F::THREADS | F::MEMORY64)
    } else {
        features
    };
    let validated_types = Validator::new_with_features(features).validate_all(bytes)?;
    if board {
        board::check(bytes, target)?;
    }
    let mut validator = Validator::new_with_features(features);
    let mut e = Emitter::default();
    let mut bulk_helpers = bulk::Helpers::default();
    let mut table_helpers = resources::TableHelpers::default();
    let mut division_helpers = division::Helpers::default();
    let mut fp_helpers = soft_float::Helpers::default();
    let mut indirect_calls = indirect::Dispatch::default();
    let mut types = Vec::new();
    let mut globals = Vec::new();
    let mut names = std::collections::BTreeMap::new();
    let mut next_function = 0;
    let mut system_imports = Vec::new();
    let mut signature_slots = 0usize;
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload?;
        let validated = validator.payload(&payload)?;
        system::check_section(&payload, system_imports.len())?;
        if resources::section(&mut e, &payload, &mut globals)? {
            continue;
        }
        match payload {
            Payload::Version { encoding, .. } => ensure!(
                encoding == wasmparser::Encoding::Module,
                "components unsupported"
            ),
            Payload::TypeSection(reader) => {
                ensure!(reader.count() <= 100_000, "type count limit exceeded");
                for t in reader.into_iter_err_on_gc_types() {
                    let t = t?;
                    types.push(Signature {
                        params: t.params().iter().copied().map(ty).collect::<Result<_>>()?,
                        results: t.results().iter().copied().map(ty).collect::<Result<_>>()?,
                    });
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    let import = import?;
                    if board && let wasmparser::TypeRef::Memory(memory) = import.ty {
                        e.image.memories.push(c1_isa::Memory {
                            wide: memory.memory64,
                            shared: memory.shared,
                            min: memory.initial,
                            max: memory.maximum,
                            data: vec![],
                        });
                        continue;
                    }
                    let abi = system::admit(&import, &types, allowed)?;
                    ensure!(
                        system_imports.len() < 100_000,
                        "import count limit exceeded"
                    );
                    let sig = abi.signature();
                    signature_slots += sig.params.len() + sig.results.len();
                    ensure!(
                        signature_slots <= 1_000_000,
                        "function signature slot limit exceeded"
                    );
                    let entry = e.image.words.len() as u64 * 4;
                    e.emit(0x1e000000); // An import slot traps rather than becoming callable.
                    e.image.functions.push(Function {
                        entry,
                        sig,
                        ..Function::default()
                    });
                    system_imports.push(abi);
                }
                next_function = system_imports.len();
            }
            Payload::FunctionSection(reader) => {
                ensure!(
                    system_imports.len() + reader.count() as usize <= 100_000,
                    "function count limit exceeded"
                );
                for t in reader {
                    let sig = &types[t? as usize];
                    signature_slots += sig.params.len() + sig.results.len();
                    ensure!(
                        signature_slots <= 1_000_000,
                        "function signature slot limit exceeded"
                    );
                    e.image.functions.push(Function {
                        sig: sig.clone(),
                        ..Function::default()
                    });
                }
            }
            Payload::ExportSection(reader) => {
                for x in reader {
                    let x = x?;
                    if x.kind == wasmparser::ExternalKind::Func {
                        e.image.exports.insert(x.name.into(), x.index as usize);
                    } else if x.kind == wasmparser::ExternalKind::Table {
                        table_helpers.table_export(x.index);
                    } else if target & c1_isa::BULK == 0
                        && x.kind == wasmparser::ExternalKind::Memory
                    {
                        bulk_helpers.memory_export(x.index);
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                let ValidPayload::Func(fv, _) = validated else {
                    bail!("missing function validation context")
                };
                let mut fv = fv.into_validator(Default::default());
                fv.read_locals(&mut body.get_binary_reader())?;
                let f = next_function;
                next_function += 1;
                e.image.functions[f].entry = e.image.words.len() as u64 * 4;
                let mut locals = 0u32;
                for local in body.get_locals_reader()? {
                    let (n, t) = local?;
                    ty(t)?;
                    locals = locals
                        .checked_add(n)
                        .ok_or_else(|| anyhow::anyhow!("local count overflow"))?;
                }
                let mut scan = body.get_operators_reader()?;
                let mut scratch_needed = false;
                while !scan.eof() {
                    scratch_needed |= matches!(
                        scan.read()?,
                        Operator::BrTable { .. }
                            | Operator::CallIndirect { .. }
                            | Operator::ReturnCallIndirect { .. }
                    );
                }
                let scratch = e.image.functions[f].sig.params.len() as u32 + locals;
                locals += u32::from(scratch_needed);
                ensure!(locals <= 100_000, "local count exceeds limit");
                e.image.functions[f].locals = locals;
                e.origin = None;
                e.dead = false;
                for chunk in (0..locals).step_by(32) {
                    e.emit(0x3c000000 | ((locals - chunk).min(32) - 1));
                }
                let mut control = control::Control::new(
                    e.image.functions[f].sig.params.len() as u32 + locals,
                    e.image.functions[f].sig.results.len() as u32,
                    scratch,
                );
                let mut reader = body.get_operators_reader()?;
                while !reader.eof() {
                    ensure!(
                        e.image.words.len() <= 4_000_000 && e.image.wasm.len() < 1_000_000,
                        "translation instruction limit exceeded"
                    );
                    let offset = usize::try_from(reader.original_position())?;
                    let op = reader.read()?;
                    system::check_operator(&op, system_imports.len())?;
                    let height = fv.operand_stack_height();
                    fv.op(offset as u64, &op)?;
                    e.origin = Some(e.image.wasm.len());
                    e.image.wasm.push(WasmOp {
                        function: f,
                        offset,
                        text: text(&op),
                    });
                    e.dead = false;
                    if matches!(op, Operator::BrTable { .. }) && control.live {
                        e.image.functions[f].peak = e.image.functions[f].peak.max(height + 1);
                    }
                    if let Operator::CallIndirect {
                        type_index,
                        table_index,
                    }
                    | Operator::ReturnCallIndirect {
                        type_index,
                        table_index,
                    } = op
                    {
                        if control.live {
                            let tail = matches!(op, Operator::ReturnCallIndirect { .. });
                            let types = validated_types.as_ref();
                            let has_target = if tail {
                                indirect_calls.lower_tail(
                                    &mut e,
                                    types,
                                    type_index,
                                    table_index,
                                    scratch,
                                    height,
                                )?
                            } else {
                                indirect_calls.lower(
                                    &mut e,
                                    types,
                                    type_index,
                                    table_index,
                                    scratch,
                                )?
                            };
                            control.live = !tail && has_target;
                            // The lookup duplicates the index. Comparisons, if
                            // present, also push a handle and its expected value.
                            let extra = 1 + u32::from(has_target);
                            let function = &mut e.image.functions[f];
                            function.peak = function.peak.max(height + extra);
                            if control.live {
                                function.peak = function.peak.max(fv.operand_stack_height());
                            }
                        }
                        continue;
                    }
                    let handled = control.lower(&mut e, &op, height, &types)?;
                    if control.live {
                        let function = &mut e.image.functions[f];
                        function.peak = function.peak.max(fv.operand_stack_height());
                    }
                    if handled {
                        continue;
                    }
                    e.dead = !control.live;
                    if target & c1_isa::BULK == 0 && bulk_helpers.lower(&mut e, &op)? {
                        continue;
                    }
                    if table_helpers.lower(&mut e, &op)? {
                        continue;
                    }
                    if resources::lower(&mut e, &op, bytes, offset, &globals)? {
                        continue;
                    }
                    match op {
                        Operator::I32Const { value } => e.constant(value as u32 as u64, true),
                        Operator::I64Const { value } => e.constant(value as u64, false),
                        Operator::F32Const { value } => e.constant(value.bits() as u64, true),
                        Operator::F64Const { value } => e.constant(value.bits(), false),
                        Operator::LocalGet { local_index } => {
                            e.index(0x20, 0x30, local_index as u64)
                        }
                        Operator::LocalSet { local_index } => {
                            e.index(0x21, 0x31, local_index as u64)
                        }
                        Operator::LocalTee { local_index } => {
                            e.index(0x22, 0x32, local_index as u64)
                        }
                        Operator::Call { function_index } => {
                            if let Some(abi) = system_imports.get(function_index as usize) {
                                abi.lower(&mut e);
                                if !e.dead {
                                    e.image.functions[f].peak = e.image.functions[f].peak.max(
                                        fv.operand_stack_height() + u32::from(abi.drops_status()),
                                    );
                                }
                            } else {
                                e.index(0x18, 0x1c, function_index as u64)
                            }
                        }
                        Operator::Drop => {
                            e.emit(0x02000001);
                        }
                        Operator::Select | Operator::TypedSelect { .. } => {
                            e.emit(0x03000000);
                        }
                        Operator::Nop => {
                            e.emit(0x01000000);
                        }
                        _ => {
                            let code = bytes[offset];
                            let group = match code {
                                0x45..=0x5a | 0x67..=0x8a | 0xa7 | 0xac..=0xad | 0xc0..=0xc4 => 8,
                                0x5b..=0x66 | 0x8b..=0xa6 | 0xa8..=0xab | 0xae..=0xbb => 9,
                                0xbc..=0xbf => continue,
                                0xfc if matches!(
                                    op,
                                    Operator::I32TruncSatF32S
                                        | Operator::I32TruncSatF32U
                                        | Operator::I32TruncSatF64S
                                        | Operator::I32TruncSatF64U
                                        | Operator::I64TruncSatF32S
                                        | Operator::I64TruncSatF32U
                                        | Operator::I64TruncSatF64S
                                        | Operator::I64TruncSatF64U
                                ) =>
                                {
                                    10
                                }
                                _ => bail!("unsupported operator at {offset}: {op:?}"),
                            };
                            let selector = if group == 10 {
                                bytes[offset + 1] & 0x7f
                            } else {
                                code
                            };
                            if !e.dead && group >= 9 {
                                if target & c1_isa::FP == 0 && fp_helpers.lower(&mut e, selector) {
                                    continue;
                                }
                                e.image.required |= c1_isa::FP;
                            }
                            if !e.dead
                                && let Some(op) = division::Op::decode(code)
                            {
                                if target & c1_isa::DIV == 0 {
                                    division_helpers.lower(&mut e, op);
                                    continue;
                                }
                                e.image.required |= c1_isa::DIV;
                            }
                            e.emit(group << 24 | (selector as u32) << 16);
                        }
                    }
                }
            }
            Payload::CustomSection(c) => {
                if let wasmparser::KnownCustom::Name(reader) = c.as_known() {
                    for subsection in reader {
                        if let wasmparser::Name::Function(map) = subsection? {
                            for name in map {
                                let name = name?;
                                names.insert(name.index as usize, name.name.to_owned());
                            }
                        }
                    }
                }
            }
            Payload::CodeSectionStart { .. } | Payload::End(_) => {}
            _ => bail!("unsupported module section"),
        }
    }
    for (name, index) in &e.image.exports {
        names.entry(*index).or_insert_with(|| name.clone());
    }
    for (i, f) in e.image.functions.iter_mut().enumerate() {
        f.name = names.remove(&i).unwrap_or_else(|| format!("func[{i}]"));
    }
    ensure!(
        e.image.required & !target == 0,
        "target features missing required mask {:#x}",
        e.image.required & !target
    );
    division_helpers.finish(&mut e)?;
    bulk_helpers.finish(&mut e)?;
    fp_helpers.finish(&mut e)?;
    table_helpers.finish(&mut e)?;
    e.finish()
}

/// Publication checks reject malformed records and unproved local allocation.
#[cfg(test)]
mod publication {
    use super::Emitter;

    /// Extended records must include every slot and keep reserved padding zero.
    #[test]
    fn d2_rejects_nonzero_record_padding_before_publication() {
        for (padding, valid) in [(0, true), (1 << 32, false), (1 << 63, false)] {
            let mut producer = Emitter::default();
            producer.record(0x60, &[65536, padding]);
            assert_eq!(producer.finish().is_ok(), valid);
        }
        let mut truncated = Emitter::default();
        truncated.record(0x60, &[65536]);
        assert!(truncated.finish().is_err());
    }

    /// Only zero-initialized local allocation can pass this producer's publication gate.
    #[test]
    fn s2_rejects_unproved_local_read_before_publication() {
        for (allocation, valid) in [(0x3c000000, true), (0x3d000001, false)] {
            let mut producer = Emitter::default();
            producer.emit(allocation);
            producer.emit(0x20000000); // local.get 0
            producer.emit(0x16000001);
            assert_eq!(producer.finish().is_ok(), valid);
        }
    }
}
