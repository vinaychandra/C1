//! Explicit experimental SIMD scalarization, outside Draft 2 and default admission.
//!
//! Vectors are four little-endian i32 words on the scalar Wasm stack. This path
//! never evaluates guest operands on the host or adds CPU opcodes. It first
//! admits the entire module, then generates and validates ordinary scalar Wasm,
//! and delegates to the normal target-aware translator.
//!
//! The current subset is straight-line functions with scalar signatures and
//! scalar or v128 locals. The complete admitted opcode list is:
//!
//! - `i32.const`, `i64.const`, `f32.const`, `f64.const`, `v128.const`;
//! - `local.get`, `local.set`, `local.tee`, final function `end`;
//! - `i8x16.splat`, `i16x8.splat`, `i32x4.splat`, `i64x2.splat`;
//! - `i8x16.extract_lane_s/u`, `i16x8.extract_lane_s/u`,
//!   `i32x4.extract_lane`, `i64x2.extract_lane`;
//! - `i8x16.relaxed_laneselect`, `i16x8.relaxed_laneselect`,
//!   `i32x4.relaxed_laneselect`, `i64x2.relaxed_laneselect`;
//! - `i8x16.relaxed_swizzle`.
//!
//! Laneselect chooses bitselect `(a & mask) | (b & !mask)` for every width.
//! Swizzle chooses strict byte lookup, returning zero for every index >=16.
//! Both are specification-permitted outcomes, without host-specific choices.
//! Scalar signatures may contain i32/i64/f32/f64 and multiple results, but no
//! scalar arithmetic, vector floating-point arithmetic, drop, select or return
//! opcode is admitted. Integer splats truncate narrow lanes, and extraction
//! extends signed/unsigned narrow lanes to i32. v128 locals initialize to zero.
//! Only type/function/function-export/code/custom sections are accepted; custom
//! sections are discarded. Imports, calls, control flow, memories, tables, globals,
//! start functions, vector signatures and every unlisted opcode are rejected.
//!
//! Limits: 64 KiB input, 32 types, 32 functions, 32 parameters/results per type,
//! 128 declared locals per function (before vector expansion), 4096 source
//! operations per module (including function ends), and 1 MiB generated scalar
//! Wasm. Each function adds twelve i32 and one i64 scratch local. Expansion is
//! checked after each source operator, each function and final module assembly;
//! no emitted opcode has data-dependent expansion. The normal translator's
//! additional image/frame bounds still apply. Debug offsets/text intentionally describe the
//! generated scalar Wasm, NOT offsets into the caller's SIMD input; source-level
//! SIMD stepping is not supported by this experiment.

use anyhow::{Result, bail, ensure};
use wasm_encoder::{
    CodeSection, ExportKind, ExportSection, Function, FunctionSection, Instruction as I, Module,
    TypeSection, ValType as E,
};
use wasmparser::{
    ExternalKind, FuncType, Operator as O, Parser, Payload, ValType as V, Validator, WasmFeatures,
};

/// Hard bound on input bytes before parsing or validation allocates module state.
const INPUT_LIMIT: usize = 64 * 1024;
/// Hard bound on the generated scalar module before native translation.
const OUTPUT_LIMIT: usize = 1024 * 1024;

/// A fully admitted function, retaining source operators without evaluating them.
struct Body<'a> {
    /// Type index in the unchanged scalar signature table.
    signature: u32,
    /// Original Wasm local declarations, excluding parameters.
    locals: Vec<V>,
    /// Whitelisted operators including the final end.
    ops: Vec<O<'a>>,
}

/// Translate the documented bounded experiment; default translation is unchanged.
///
/// `target` is forwarded unchanged to scalar translation. Rejected modules never
/// reach native code generation. Returned debug offsets refer to generated Wasm.
pub fn translate_experimental(bytes: &[u8], target: u64) -> Result<c1_isa::Image> {
    ensure!(
        bytes.len() <= INPUT_LIMIT,
        "experimental input exceeds 64 KiB"
    );
    let features = WasmFeatures::SIMD
        | WasmFeatures::RELAXED_SIMD
        | WasmFeatures::MULTI_VALUE
        | WasmFeatures::FLOATS;
    Validator::new_with_features(features).validate_all(bytes)?;
    let mut types = Vec::<FuncType>::new();
    let mut signatures = Vec::new();
    let mut exports = Vec::new();
    let mut bodies = Vec::new();
    let mut operations = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::Version { .. } | Payload::End(_) | Payload::CustomSection(_) => {}
            Payload::TypeSection(reader) => {
                ensure!(reader.count() <= 32, "experimental type limit is 32");
                for ty in reader.into_iter_err_on_gc_types() {
                    let ty = ty?;
                    ensure!(
                        ty.params().len() <= 32 && ty.results().len() <= 32,
                        "experimental signature limit is 32 parameters/results"
                    );
                    for &v in ty.params().iter().chain(ty.results()) {
                        scalar_type(v)?;
                    }
                    types.push(ty);
                }
            }
            Payload::FunctionSection(reader) => {
                ensure!(reader.count() <= 32, "experimental function limit is 32");
                for index in reader {
                    signatures.push(index?);
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export?;
                    ensure!(
                        export.kind == ExternalKind::Func,
                        "experiment supports only function exports"
                    );
                    exports.push((export.name, export.index));
                }
            }
            Payload::CodeSectionStart { .. } => {}
            Payload::CodeSectionEntry(body) => {
                let mut locals = Vec::new();
                for declaration in body.get_locals_reader()? {
                    let (count, ty) = declaration?;
                    ensure!(
                        locals.len() + count as usize <= 128,
                        "experimental local limit is 128"
                    );
                    if ty != V::V128 {
                        scalar_type(ty)?;
                    }
                    locals.extend(std::iter::repeat_n(ty, count as usize));
                }
                let mut ops = Vec::new();
                for op in body.get_operators_reader()? {
                    let op = op?;
                    operations += 1;
                    ensure!(operations <= 4096, "experimental operation limit is 4096");
                    admit(&op)?;
                    ops.push(op);
                }
                bodies.push(Body {
                    signature: signatures[bodies.len()],
                    locals,
                    ops,
                });
            }
            _ => bail!("unsupported experimental section (imports and resources are forbidden)"),
        }
    }
    let mut ts = TypeSection::new();
    for ty in &types {
        ts.ty().function(
            ty.params().iter().map(|&v| scalar_type(v).unwrap()),
            ty.results().iter().map(|&v| scalar_type(v).unwrap()),
        );
    }
    let mut fs = FunctionSection::new();
    let mut code = CodeSection::new();
    for body in bodies {
        fs.function(body.signature);
        code.function(&lower(&types[body.signature as usize], body)?);
        ensure!(
            code.byte_len() <= OUTPUT_LIMIT,
            "experimental scalar output exceeds 1 MiB"
        );
    }
    let mut es = ExportSection::new();
    for (name, index) in exports {
        es.export(name, ExportKind::Func, index);
    }
    let mut module = Module::new();
    module.section(&ts).section(&fs).section(&es).section(&code);
    let scalar = module.finish();
    ensure!(
        scalar.len() <= OUTPUT_LIMIT,
        "experimental scalar output exceeds 1 MiB"
    );
    crate::translate_with_features(&scalar, target)
}

/// Accept only the four scalar value types used by unchanged public signatures.
fn scalar_type(ty: V) -> Result<E> {
    Ok(match ty {
        V::I32 => E::I32,
        V::I64 => E::I64,
        V::F32 => E::F32,
        V::F64 => E::F64,
        _ => bail!("experimental signatures must be scalar"),
    })
}

/// Reject unsupported operators during preflight, before emitting any scalar code.
fn admit(op: &O<'_>) -> Result<()> {
    match op {
        O::End
        | O::LocalGet { .. }
        | O::LocalSet { .. }
        | O::LocalTee { .. }
        | O::I32Const { .. }
        | O::I64Const { .. }
        | O::F32Const { .. }
        | O::F64Const { .. }
        | O::I8x16RelaxedSwizzle
        | O::V128Const { .. }
        | O::I8x16Splat
        | O::I16x8Splat
        | O::I64x2Splat
        | O::I8x16ExtractLaneS { .. }
        | O::I8x16ExtractLaneU { .. }
        | O::I16x8ExtractLaneS { .. }
        | O::I16x8ExtractLaneU { .. }
        | O::I64x2ExtractLane { .. }
        | O::I32x4Splat
        | O::I32x4ExtractLane { .. }
        | O::I8x16RelaxedLaneselect
        | O::I16x8RelaxedLaneselect
        | O::I32x4RelaxedLaneselect
        | O::I64x2RelaxedLaneselect => Ok(()),
        _ => bail!("unsupported experimental operator: {op:?}"),
    }
}

/// Store a vector's four stack words in increasing little-endian local order.
fn store(f: &mut Function, base: u32) {
    for lane in (0..4).rev() {
        f.instruction(&I::LocalSet(base + lane));
    }
}

/// Reload one scalarized vector in increasing little-endian word order.
fn load(f: &mut Function, base: u32) {
    for lane in 0..4 {
        f.instruction(&I::LocalGet(base + lane));
    }
}

/// Emit byte lookups with strict zero-out-of-range semantics, including indices >=128.
fn swizzle(f: &mut Function, scratch: u32) {
    store(f, scratch + 4);
    store(f, scratch);
    for word in 0..4 {
        f.instruction(&I::I32Const(0));
        for byte in 0..4 {
            f.instruction(&I::LocalGet(scratch + 4 + word))
                .instruction(&I::I32Const(byte * 8))
                .instruction(&I::I32ShrU)
                .instruction(&I::I32Const(255))
                .instruction(&I::I32And)
                .instruction(&I::LocalSet(scratch + 8));
            f.instruction(&I::LocalGet(scratch));
            for alternative in 1..4 {
                f.instruction(&I::LocalGet(scratch + alternative))
                    .instruction(&I::LocalGet(scratch + 8))
                    .instruction(&I::I32Const(alternative as i32 * 4))
                    .instruction(&I::I32LtU)
                    .instruction(&I::Select);
            }
            f.instruction(&I::LocalGet(scratch + 8))
                .instruction(&I::I32Const(3))
                .instruction(&I::I32And)
                .instruction(&I::I32Const(8))
                .instruction(&I::I32Mul)
                .instruction(&I::I32ShrU)
                .instruction(&I::I32Const(255))
                .instruction(&I::I32And)
                .instruction(&I::I32Const(0))
                .instruction(&I::LocalGet(scratch + 8))
                .instruction(&I::I32Const(16))
                .instruction(&I::I32LtU)
                .instruction(&I::Select)
                .instruction(&I::I32Const(byte * 8))
                .instruction(&I::I32Shl)
                .instruction(&I::I32Or);
        }
    }
}

/// Lower an admitted straight-line body with private scratch slots per function.
fn lower(signature: &FuncType, body: Body<'_>) -> Result<Function> {
    let mut layout = Vec::new();
    let mut next = 0;
    let mut declarations = Vec::new();
    for (index, &ty) in signature.params().iter().chain(&body.locals).enumerate() {
        layout.push((next, ty));
        let width = if ty == V::V128 { 4 } else { 1 };
        next += width;
        if index >= signature.params().len() {
            declarations.push((
                width,
                if ty == V::V128 {
                    E::I32
                } else {
                    scalar_type(ty)?
                },
            ));
        }
    }
    let scratch = next;
    declarations.push((12, E::I32));
    declarations.push((1, E::I64));
    let mut f = Function::new(declarations);
    for op in body.ops {
        match op {
            O::LocalGet { local_index } => {
                let (base, ty) = layout[local_index as usize];
                if ty == V::V128 {
                    load(&mut f, base);
                } else {
                    f.instruction(&I::LocalGet(base));
                }
            }
            O::LocalSet { local_index } | O::LocalTee { local_index } => {
                let (base, ty) = layout[local_index as usize];
                let tee = matches!(op, O::LocalTee { .. });
                if ty == V::V128 {
                    store(&mut f, base);
                    if tee {
                        load(&mut f, base);
                    }
                } else {
                    f.instruction(&if tee {
                        I::LocalTee(base)
                    } else {
                        I::LocalSet(base)
                    });
                }
            }
            O::I8x16RelaxedSwizzle => swizzle(&mut f, scratch),
            O::V128Const { value } => {
                for word in value.bytes().chunks_exact(4) {
                    f.instruction(&I::I32Const(i32::from_le_bytes(word.try_into().unwrap())));
                }
            }
            O::I64x2Splat => {
                f.instruction(&I::LocalSet(scratch + 12));
                for _ in 0..2 {
                    f.instruction(&I::LocalGet(scratch + 12))
                        .instruction(&I::I32WrapI64);
                    f.instruction(&I::LocalGet(scratch + 12))
                        .instruction(&I::I64Const(32))
                        .instruction(&I::I64ShrU)
                        .instruction(&I::I32WrapI64);
                }
            }
            O::I64x2ExtractLane { lane } => {
                store(&mut f, scratch);
                f.instruction(&I::LocalGet(scratch + lane as u32 * 2))
                    .instruction(&I::I64ExtendI32U);
                f.instruction(&I::LocalGet(scratch + lane as u32 * 2 + 1))
                    .instruction(&I::I64ExtendI32U)
                    .instruction(&I::I64Const(32))
                    .instruction(&I::I64Shl)
                    .instruction(&I::I64Or);
            }
            O::I8x16ExtractLaneS { lane }
            | O::I8x16ExtractLaneU { lane }
            | O::I16x8ExtractLaneS { lane }
            | O::I16x8ExtractLaneU { lane } => {
                let bits = if matches!(
                    op,
                    O::I8x16ExtractLaneS { .. } | O::I8x16ExtractLaneU { .. }
                ) {
                    8
                } else {
                    16
                };
                let signed = matches!(
                    op,
                    O::I8x16ExtractLaneS { .. } | O::I16x8ExtractLaneS { .. }
                );
                let shift = lane as u32 * bits;
                store(&mut f, scratch);
                f.instruction(&I::LocalGet(scratch + shift / 32))
                    .instruction(&I::I32Const((32 - bits - shift % 32) as i32))
                    .instruction(&I::I32Shl)
                    .instruction(&I::I32Const((32 - bits) as i32))
                    .instruction(&if signed { I::I32ShrS } else { I::I32ShrU });
            }
            O::I8x16Splat | O::I16x8Splat | O::I32x4Splat => {
                if !matches!(op, O::I32x4Splat) {
                    let (mask, multiplier) = if matches!(op, O::I8x16Splat) {
                        (255, 0x01010101)
                    } else {
                        (65535, 0x00010001)
                    };
                    f.instruction(&I::I32Const(mask))
                        .instruction(&I::I32And)
                        .instruction(&I::I32Const(multiplier))
                        .instruction(&I::I32Mul);
                }
                f.instruction(&I::LocalSet(scratch));
                for _ in 0..4 {
                    f.instruction(&I::LocalGet(scratch));
                }
            }
            O::I32x4ExtractLane { lane } => {
                store(&mut f, scratch);
                f.instruction(&I::LocalGet(scratch + lane as u32));
            }
            O::I8x16RelaxedLaneselect
            | O::I16x8RelaxedLaneselect
            | O::I32x4RelaxedLaneselect
            | O::I64x2RelaxedLaneselect => {
                store(&mut f, scratch + 8);
                store(&mut f, scratch + 4);
                store(&mut f, scratch);
                for lane in 0..4 {
                    for i in [
                        I::LocalGet(scratch + lane),
                        I::LocalGet(scratch + 8 + lane),
                        I::I32And,
                        I::LocalGet(scratch + 4 + lane),
                        I::LocalGet(scratch + 8 + lane),
                        I::I32Const(-1),
                        I::I32Xor,
                        I::I32And,
                        I::I32Or,
                    ] {
                        f.instruction(&i);
                    }
                }
            }
            O::I32Const { .. } | O::I64Const { .. } | O::F32Const { .. } | O::F64Const { .. } => {
                use wasm_encoder::reencode::{Reencode, RoundtripReencoder};
                f.instruction(&RoundtripReencoder.instruction(op)?);
            }
            O::End => {
                f.instruction(&I::End);
            }
            _ => unreachable!("preflight only admits implemented operators"),
        }
        ensure!(
            f.byte_len() <= OUTPUT_LIMIT,
            "experimental scalar output exceeds 1 MiB"
        );
    }
    Ok(f)
}
