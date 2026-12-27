//! Explicit static linking of one ordinary guest function provider.
//!
//! This is not a module registry or a host callback API. Every caller import must
//! resolve against the supplied provider; the normal translation APIs are unchanged.
//! Provider definitions are appended once, and repeated imports alias the same
//! definition. Caller tables, element references, exports, starts and direct calls
//! are reindexed together. Custom sections are discarded rather than preserving
//! stale indices. Debug offsets refer to the **re-encoded linked binary**, not either
//! input; operation text labels the originating module and that offset domain.

use anyhow::{Context, Result, bail, ensure};
use std::{collections::BTreeMap, convert::Infallible};
use wasm_encoder::{self as enc, reencode::Reencode};
use wasmparser::{ExternalKind, FuncType, Parser, Payload, TypeRef, Validator};

/// Signatures, local declarations and exported function indices of one input.
#[derive(Default)]
struct Shape {
    /// Structural function signatures, in original type-index order.
    types: Vec<FuncType>,
    /// Type indices for locally defined functions (imports are separate).
    functions: Vec<u32>,
    /// All imports, retained even when no instruction references them.
    imports: Vec<(String, String, u32)>,
    /// Function exports offered for explicit binding.
    exports: BTreeMap<String, u32>,
}

/// Validate each independent input before examining indices or re-encoding it.
fn shape(bytes: &[u8]) -> Result<Shape> {
    Validator::new().validate_all(bytes)?;
    let mut shape = Shape::default();
    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::TypeSection(reader) => {
                shape.types = reader
                    .into_iter_err_on_gc_types()
                    .collect::<std::result::Result<_, _>>()?;
            }
            Payload::FunctionSection(reader) => {
                shape.functions = reader.into_iter().collect::<std::result::Result<_, _>>()?;
            }
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    let import = import?;
                    let TypeRef::Func(ty) = import.ty else {
                        bail!("linking supports only function imports")
                    };
                    shape
                        .imports
                        .push((import.module.into(), import.name.into(), ty));
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export?;
                    if export.kind == ExternalKind::Func {
                        shape.exports.insert(export.name.into(), export.index);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(shape)
}

/// Accept only the four scalar Wasm value types, never vectors or references.
fn numeric(ty: wasmparser::ValType) -> bool {
    matches!(
        ty,
        wasmparser::ValType::I32
            | wasmparser::ValType::I64
            | wasmparser::ValType::F32
            | wasmparser::ValType::F64
    )
}

/// Refuse instance state and reference operations, including unreachable bodies.
fn pure_provider(bytes: &[u8], shape: &Shape) -> Result<()> {
    ensure!(
        shape.functions.len() <= 4096,
        "provider function limit is 4096"
    );
    for ty in &shape.types {
        ensure!(
            ty.params().iter().chain(ty.results()).copied().all(numeric),
            "provider signatures must be numeric"
        );
    }
    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::Version { .. }
            | Payload::End(_)
            | Payload::CustomSection(_)
            | Payload::TypeSection(_)
            | Payload::FunctionSection(_)
            | Payload::ExportSection(_)
            | Payload::CodeSectionStart { .. } => {}
            Payload::CodeSectionEntry(body) => {
                for local in body.get_locals_reader()? {
                    ensure!(numeric(local?.1), "provider locals must be numeric");
                }
                for op in body.get_operators_reader()? {
                    use wasmparser::Operator::*;
                    let op = op?;
                    let allowed = match &op {
                        Block { blockty } | Loop { blockty } | If { blockty } => match blockty {
                            wasmparser::BlockType::Type(ty) => numeric(*ty),
                            _ => true, // Indexed signatures were checked above.
                        },
                        Unreachable
                        | Nop
                        | Else
                        | End
                        | Br { .. }
                        | BrIf { .. }
                        | BrTable { .. }
                        | Return
                        | Call { .. }
                        | ReturnCall { .. }
                        | Drop
                        | Select
                        | LocalGet { .. }
                        | LocalSet { .. }
                        | LocalTee { .. } => true,
                        TypedSelect { ty } => numeric(*ty),
                        _ => {
                            let name = crate::mnemonic(&op);
                            ["i32.", "i64.", "f32.", "f64."]
                                .iter()
                                .any(|prefix| name.starts_with(prefix))
                                && !name.contains("load")
                                && !name.contains("store")
                                && !name.contains("atomic")
                        }
                    };
                    ensure!(
                        allowed,
                        "provider must use pure numeric operations: {}",
                        crate::mnemonic(&op)
                    );
                }
            }
            _ => bail!("provider must have no imports, instance state, start or resource sections"),
        }
    }
    Ok(())
}

/// Map only function and type spaces; caller resource spaces remain untouched.
struct Indices {
    /// Explicit old-to-new map, including every imported function.
    functions: Vec<u32>,
    /// Provider types follow the caller's original type section.
    type_base: u32,
}
impl Reencode for Indices {
    type Error = Infallible;

    /// Rewrite calls, tail calls, function references, exports and starts alike.
    fn function_index(
        &mut self,
        index: u32,
    ) -> std::result::Result<u32, enc::reencode::Error<Self::Error>> {
        Ok(self.functions[index as usize])
    }

    /// Rewrite function declarations, block signatures and indirect-call types.
    fn type_index(
        &mut self,
        index: u32,
    ) -> std::result::Result<u32, enc::reencode::Error<Self::Error>> {
        Ok(self.type_base + index)
    }
}

/// Translate ordinary imports using an explicitly host-selected guest provider.
///
/// The selected module cannot be `c1`; this path grants no system privileges.
/// Every caller import must be a function from `module`, with an exported provider
/// name and an equal structural signature. Extra provider exports are harmless;
/// unresolved imports are errors even when unused. Provider exports are not added
/// to the caller's public namespace. Both inputs and the combined module are
/// validated, and unsupported C1 instructions fail during translation, never at
/// guest execution. `target` has the same meaning as in [`crate::translate_with_features`].
///
/// # Supported provider and limits
///
/// The provider is a core module of at most 1 MiB and 4096 defined functions. It
/// may use scalar `i32`, `i64`, `f32`, and `f64` signatures, locals, arithmetic,
/// structured control flow, direct calls and direct tail calls. All definitions
/// are checked, including unused types and unreachable code. It cannot contain
/// imports, memories, globals, tables, data/element segments, tags, a start,
/// reference values, SIMD or resource operations. Empty resource sections are
/// also rejected. Numeric functions may still trap or loop: purity does not
/// promise termination, bounded execution time, or a successful result.
///
/// The caller may retain resources and a start supported by ordinary translation,
/// but must import at least one function and cannot mix providers or system imports.
/// Both the caller input and the linked output are limited to 16 MiB. GC types,
/// components and other unsupported sections are rejected. Custom sections
/// (including original names) are dropped. Debug `offset` values and the offsets
/// printed in operation text belong to the linked binary; they must not be used
/// to index either input. Caller export names are preserved.
///
/// # Example
///
/// ```
/// let caller = wat::parse_str(r#"(module
///   (import "math" "twice" (func $twice (param i32) (result i32)))
///   (func (export "run") (result i32) i32.const 21 call $twice))"#)?;
/// let provider = wat::parse_str(r#"(module
///   (func (export "twice") (param i32) (result i32)
///     local.get 0 i32.const 2 i32.mul))"#)?;
/// let image = c1_translate::link::translate_linked(&caller, "math", &provider, 0)?;
/// assert!(image.exports.contains_key("run"));
/// # Ok::<(), anyhow::Error>(())
/// ```
pub fn translate_linked(
    caller: &[u8],
    module: &str,
    provider: &[u8],
    target: u64,
) -> Result<c1_isa::Image> {
    ensure!(module != "c1", "c1 is reserved for system imports");
    ensure!(provider.len() <= 1_048_576, "provider byte limit is 1 MiB");
    ensure!(
        caller.len() <= 16 * 1024 * 1024,
        "caller byte limit is 16 MiB"
    );
    let c = shape(caller).context("invalid caller")?;
    let p = shape(provider).context("invalid provider")?;
    ensure!(p.imports.is_empty(), "provider imports are unsupported");
    pure_provider(provider, &p)?;
    ensure!(!c.imports.is_empty(), "caller has no imports to bind");
    let base = u32::try_from(c.functions.len())?;
    let mut caller_map = Vec::new();
    for (namespace, name, ty) in &c.imports {
        ensure!(
            namespace == module && namespace != "c1",
            "unbound import {namespace}::{name}"
        );
        let index = *p
            .exports
            .get(name)
            .with_context(|| format!("missing provider export {name}"))?;
        ensure!(
            c.types[*ty as usize] == p.types[p.functions[index as usize] as usize],
            "signature mismatch for {module}::{name}"
        );
        caller_map.push(base + index);
    }
    caller_map.extend(0..base);
    let mut ci = Indices {
        functions: caller_map,
        type_base: 0,
    };
    let mut pi = Indices {
        functions: (0..u32::try_from(p.functions.len())?)
            .map(|i| base + i)
            .collect(),
        type_base: u32::try_from(c.types.len())?,
    };
    let mut types = enc::TypeSection::new();
    let mut functions = enc::FunctionSection::new();
    let mut tables = enc::TableSection::new();
    let mut memories = enc::MemorySection::new();
    let mut globals = enc::GlobalSection::new();
    let mut exports = enc::ExportSection::new();
    let mut elements = enc::ElementSection::new();
    let mut data = enc::DataSection::new();
    let mut code = enc::CodeSection::new();
    let mut start = None;
    let mut data_count = None;
    for (bytes, indices, is_provider) in [(caller, &mut ci, false), (provider, &mut pi, true)] {
        for payload in Parser::new(0).parse_all(bytes) {
            match payload? {
                Payload::Version {
                    encoding: wasmparser::Encoding::Module,
                    ..
                }
                | Payload::End(_)
                | Payload::CustomSection(_)
                | Payload::CodeSectionStart { .. } => {}
                Payload::TypeSection(r) => indices.parse_type_section(&mut types, r)?,
                Payload::FunctionSection(r) => indices.parse_function_section(&mut functions, r)?,
                Payload::CodeSectionEntry(body) => indices.parse_function_body(&mut code, body)?,
                Payload::ExportSection(r) if !is_provider => {
                    indices.parse_export_section(&mut exports, r)?
                }
                Payload::ExportSection(_) if is_provider => {}
                Payload::ImportSection(_) if !is_provider => {}
                Payload::TableSection(r) if !is_provider => {
                    indices.parse_table_section(&mut tables, r)?
                }
                Payload::MemorySection(r) if !is_provider => {
                    indices.parse_memory_section(&mut memories, r)?
                }
                Payload::GlobalSection(r) if !is_provider => {
                    indices.parse_global_section(&mut globals, r)?
                }
                Payload::ElementSection(r) if !is_provider => {
                    indices.parse_element_section(&mut elements, r)?
                }
                Payload::DataSection(r) if !is_provider => {
                    indices.parse_data_section(&mut data, r)?
                }
                Payload::StartSection { func, .. } if !is_provider => {
                    start = Some(indices.function_index(func)?)
                }
                Payload::DataCountSection { count, .. } if !is_provider => data_count = Some(count),
                _ => bail!(
                    "unsupported {} section in linked module",
                    if is_provider { "provider" } else { "caller" }
                ),
            }
        }
    }
    let mut linked = enc::Module::new();
    linked
        .section(&types)
        .section(&functions)
        .section(&tables)
        .section(&memories)
        .section(&globals)
        .section(&exports);
    if let Some(function_index) = start {
        linked.section(&enc::StartSection { function_index });
    }
    linked.section(&elements);
    if let Some(count) = data_count {
        linked.section(&enc::DataCountSection { count });
    }
    linked.section(&code).section(&data);
    let mut image = crate::translate_with_features(&linked.finish(), target)
        .context("translate linked module")?;
    for op in &mut image.wasm {
        let source = if op.function < base as usize {
            "caller"
        } else {
            "provider"
        };
        op.text = format!("[linked:{source} offset={}] {}", op.offset, op.text);
    }
    Ok(image)
}
