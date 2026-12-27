//! Instance initializers and native scalar, atomic and bulk memory forms.
//!
//! `section` collects bounded resources and checks active segments against their
//! initial extents. `lower` selects inline or record-backed accesses, preserving
//! byte offsets; growth deliberately refuses positive requests without mutation.
use super::*;
mod table_bulk;
use c1_isa::{Memory, Table};
pub(super) use table_bulk::TableHelpers;
use wasmparser::{ConstExpr, DataKind, ElementItems, ElementKind, MemArg, TableInit};

/// Decode a single constant initializer into slot bits, rejecting extended expressions.
pub(super) fn constant(expr: ConstExpr<'_>) -> Result<u64> {
    let mut r = expr.get_operators_reader();
    let value = match r.read()? {
        Operator::I32Const { value } => value as u32 as u64,
        Operator::I64Const { value } => value as u64,
        Operator::F32Const { value } => value.bits() as u64,
        Operator::F64Const { value } => value.bits(),
        Operator::RefNull { .. } => 0,
        Operator::RefFunc { function_index } => function_index as u64 + 1,
        op => bail!("unsupported initializer {op:?}"),
    };
    ensure!(
        matches!(r.read()?, Operator::End) && r.eof(),
        "extended constant expressions unsupported"
    );
    Ok(value)
}

/// Collect supported instance sections and enforce initial resource and segment bounds.
/// Return false when the payload belongs to another stage of translation.
pub(super) fn section(
    e: &mut Emitter,
    payload: &Payload<'_>,
    globals: &mut Vec<Ty>,
) -> Result<bool> {
    match payload {
        Payload::MemorySection(reader) => {
            for m in reader.clone() {
                let m = m?;
                ensure!(
                    m.page_size_log2.is_none(),
                    "custom memory page sizes unsupported"
                );
                ensure!(e.image.memories.len() < 256, "memory count limit exceeded");
                let total = e.image.memories.iter().map(|m| m.min).sum::<u64>();
                ensure!(
                    m.initial <= 4096 && total + m.initial <= 4096,
                    "initial memory exceeds 256 MiB limit"
                );
                e.image.memories.push(Memory {
                    wide: m.memory64,
                    shared: m.shared,
                    min: m.initial,
                    max: m.maximum,
                    data: vec![],
                });
            }
        }
        Payload::GlobalSection(reader) => {
            for g in reader.clone() {
                let g = g?;
                ensure!(!g.ty.shared, "shared globals unsupported");
                globals.push(ty(g.ty.content_type)?);
                e.image.globals.push(constant(g.init_expr)?);
            }
        }
        Payload::DataSection(reader) => {
            for d in reader.clone() {
                let d = d?;
                match d.kind {
                    DataKind::Passive => e.image.data_segments.push(d.data.to_vec()),
                    DataKind::Active {
                        memory_index,
                        offset_expr,
                    } => {
                        let offset = constant(offset_expr)?;
                        let m = &mut e.image.memories[memory_index as usize];
                        ensure!(
                            offset
                                .checked_add(d.data.len() as u64)
                                .is_some_and(|end| end <= m.min * 65536),
                            "active data segment out of bounds"
                        );
                        m.data.push((offset, d.data.to_vec()));
                        e.image.data_segments.push(vec![]);
                    }
                }
            }
        }
        Payload::TableSection(reader) => {
            for t in reader.clone() {
                let t = t?;
                ensure!(
                    t.ty.element_type == wasmparser::RefType::FUNCREF
                        || t.ty.element_type == wasmparser::RefType::EXTERNREF,
                    "unsupported table type"
                );
                ensure!(
                    !t.ty.shared && matches!(t.init, TableInit::RefNull),
                    "non-null/shared table initializers unsupported"
                );
                ensure!(
                    e.image.tables.len() < 256 && t.ty.initial <= 1_000_000,
                    "table limits exceeded"
                );
                ensure!(
                    e.image.tables.iter().map(|t| t.min).sum::<u64>() + t.ty.initial <= 1_000_000,
                    "total table limit exceeded"
                );
                e.image.tables.push(Table {
                    wide: t.ty.table64,
                    min: t.ty.initial,
                    max: t.ty.maximum,
                    elements: vec![],
                });
            }
        }
        Payload::ElementSection(reader) => {
            for elem in reader.clone() {
                let elem = elem?;
                let values = match elem.items {
                    ElementItems::Functions(r) => r
                        .into_iter()
                        .map(|x| Ok(x? as u64 + 1))
                        .collect::<Result<Vec<_>>>()?,
                    ElementItems::Expressions(_, r) => r
                        .into_iter()
                        .map(|x| constant(x?))
                        .collect::<Result<Vec<_>>>()?,
                };
                match elem.kind {
                    ElementKind::Passive => e.image.elem_segments.push(values),
                    ElementKind::Declared => e.image.elem_segments.push(vec![]),
                    ElementKind::Active {
                        table_index,
                        offset_expr,
                    } => {
                        let offset = constant(offset_expr)?;
                        let t = &mut e.image.tables[table_index.unwrap_or(0) as usize];
                        ensure!(
                            offset
                                .checked_add(values.len() as u64)
                                .is_some_and(|end| end <= t.min),
                            "active element segment out of bounds"
                        );
                        t.elements.push((offset, values));
                        e.image.elem_segments.push(vec![]);
                    }
                }
            }
        }
        Payload::StartSection { func, .. } => e.image.start = Some(*func as usize),
        Payload::DataCountSection { .. } => {}
        _ => return Ok(false),
    }
    Ok(true)
}

/// Extract a memory immediate uniformly across wasmparser operator variants.
pub(super) fn memarg(op: &Operator<'_>) -> Option<MemArg> {
    /// Walk an operator's fields until a field named `memarg` is found.
    macro_rules! find {
        () => { None };
        (@arg memarg $value:ident, $($rest:ident),*) => { { $(let _ = $rest;)* Some(*$value) } };
        (@arg $name:ident $value:ident, $($rest:ident),*) => { { let _ = $value; find!($($rest),*) } };
        ($arg:ident $(, $rest:ident)*) => { find!(@arg $arg $arg, $($rest),*) };
    }
    /// Expand the operator inventory into exhaustive immediate extraction arms.
    macro_rules! args {
        ($( @$proposal:ident $name:ident $({ $($arg:ident: $argty:ty),* })? => $visit:ident ($($ann:tt)*))*) => {
            match op { $(Operator::$name $( { $($arg),* } )? => find!($($($arg),*)?),)* _ => None }
        };
    }
    wasmparser::for_each_operator!(args)
}

/// Emit resource operations, rejecting unsupported memory forms and atomic ordering.
/// `offset` is the original byte position used to recover the validated opcode selector.
pub(super) fn lower(
    e: &mut Emitter,
    op: &Operator<'_>,
    bytes: &[u8],
    offset: usize,
    globals: &[Ty],
) -> Result<bool> {
    if let Some(m) = memarg(op) {
        let wasmparser::MemArgTarget::Memory(memory) = m.target else {
            bail!("GC array access unsupported")
        };
        ensure!(
            m.ordering.is_none(),
            "nonstandard atomic ordering unsupported"
        );
        let code = bytes[offset];
        let (opcode, variant) = if (0x28..=0x3e).contains(&code) {
            (code as u32 + 0x18, None)
        } else if code == 0xfe {
            let sub = bytes[offset + 1] & 0x7f;
            ensure!(
                (0x10..=0x4e).contains(&sub),
                "atomic wait/notify unsupported"
            );
            let ordinal = (sub - 0x10) / 7;
            let shape = [2, 6, 0, 1, 3, 4, 5][((sub - 0x10) % 7) as usize];
            let variant = ordinal as u32 * 7 + shape;
            (0x80 + variant, Some(variant))
        } else {
            bail!("unsupported memory operator at {offset}: {op:?}")
        };
        if memory <= 255 && m.offset <= 65535 {
            e.emit(opcode << 24 | memory << 16 | m.offset as u32);
        } else {
            e.record(
                if variant.is_some() {
                    0xbf
                } else {
                    opcode + 0x20
                },
                &[
                    m.offset,
                    memory as u64 | (variant.unwrap_or(0) as u64) << 32,
                ],
            );
        }
        return Ok(true);
    }
    match op {
        Operator::GlobalGet { global_index } | Operator::GlobalSet { global_index } => {
            let width = !matches!(globals[*global_index as usize], Ty::I32 | Ty::F32);
            let opcode = if matches!(op, Operator::GlobalGet { .. }) {
                0x24
            } else {
                0x25
            };
            let offset = *global_index as u64 * 8;
            if offset <= 0x7fffff {
                e.emit(opcode << 24 | u32::from(width) << 23 | offset as u32);
            } else {
                e.record(opcode + 0x10, &[u64::from(width) << 63 | offset]);
            }
        }
        Operator::MemorySize { mem } => e.index(0x2b, 0x3b, *mem as u64),
        Operator::MemoryGrow { mem } => {
            if !e.dead {
                // A valid bounded allocator may refuse every positive growth request.
                let zero = e.emit(0x11000000);
                e.constant(
                    if e.image.memories[*mem as usize].wide {
                        u64::MAX
                    } else {
                        u32::MAX as u64
                    },
                    !e.image.memories[*mem as usize].wide,
                );
                let end = e.emit(0x10000000);
                e.patch_jump(zero, e.image.words.len())?;
                e.index(0x2b, 0x3b, *mem as u64);
                e.patch_jump(end, e.image.words.len())?;
            }
        }
        Operator::TableGrow { table } => {
            if !e.dead {
                // Refuse positive requests without touching backing or published size.
                let wide = e.image.tables[*table as usize].wide;
                if !wide {
                    e.emit(0x08ad0000); // normalize the i32 delta before testing zero
                }
                let zero = e.emit(0x11000000); // consumes delta, leaving initializer
                e.emit(0x02000001); // consume initializer even on refusal
                e.constant(if wide { u64::MAX } else { u32::MAX as u64 }, !wide);
                let end = e.emit(0x10000000);
                e.patch_jump(zero, e.image.words.len())?;
                e.emit(0x02000001); // zero growth also consumes initializer
                e.index(0x2a, 0x3a, *table as u64);
                e.patch_jump(end, e.image.words.len())?;
            }
        }
        Operator::TableGet { table } => e.index(0x28, 0x38, *table as u64),
        Operator::TableSet { table } => e.index(0x29, 0x39, *table as u64),
        Operator::TableSize { table } => e.index(0x2a, 0x3a, *table as u64),
        Operator::RefNull { .. } => e.constant(0, false),
        Operator::RefFunc { function_index } => e.constant(*function_index as u64 + 1, false),
        Operator::RefIsNull => {
            e.emit(0x08500000);
        }
        Operator::AtomicFence { ordering } => {
            ensure!(
                *ordering == wasmparser::Ordering::SeqCst,
                "nonstandard fence ordering unsupported"
            );
            e.emit(0xc0000000);
        }
        Operator::MemoryFill { mem } => {
            if !e.dead {
                e.image.required |= c1_isa::BULK;
            }
            e.index(0xc1, 0xc4, *mem as u64);
        }
        Operator::MemoryCopy { dst_mem, src_mem } => bulk_pair(e, 0xc2, *dst_mem, *src_mem),
        Operator::MemoryInit { mem, data_index } => bulk_pair(e, 0xc3, *mem, *data_index),
        _ => return Ok(false),
    }
    Ok(true)
}
/// Encode two bulk resource indices inline when both fit 12 bits, otherwise in a record.
fn bulk_pair(e: &mut Emitter, opcode: u32, first: u32, second: u32) {
    if !e.dead {
        e.image.required |= c1_isa::BULK;
    }
    if first <= 4095 && second <= 4095 {
        e.emit(opcode << 24 | first << 12 | second);
    } else {
        e.record(opcode + 3, &[(first as u64) << 32 | second as u64]);
    }
}
