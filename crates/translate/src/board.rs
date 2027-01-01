//! Explicit board-memory translation for externally provisioned shared guest pairs.
use anyhow::{Result, bail, ensure};
use c1_isa::Image;
use wasmparser::{MemoryType, Operator, Parser, Payload, TypeRef};

/// Translate binary Wasm for the board's shared-memory execution path.
/// The trusted instantiator must supply the ownership-backed resource via
/// `Machine::provision_mapped`; translation neither allocates it nor grants access.
pub fn translate(bytes: &[u8], features: u64) -> Result<Image> {
    let image = super::translate_scoped(bytes, features, &["context_yield"], true)?;
    ensure!(
        !image.requires_owned_memory && !image.requires_owned_table,
        "board cannot use owned-only helpers"
    );
    Ok(image)
}

/// Check the bounded board contract after validating the original binary module.
/// No rewriting means memory/function indices and debug offsets remain original.
pub(super) fn check(bytes: &[u8], features: u64) -> Result<()> {
    let mut memories = 0;
    let mut yields = 0;
    for payload in Parser::new(0).parse_all(bytes) {
        match payload? {
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    let import = import?;
                    match import.ty {
                        TypeRef::Memory(memory) => {
                            ensure!(
                                import.module == "board" && import.name == "memory",
                                "board memory import must be board.memory"
                            );
                            check_memory(memory, true)?;
                            memories += 1;
                        }
                        TypeRef::Func(_) => {
                            ensure!(
                                import.module == "c1" && import.name == "context_yield",
                                "board permits only c1.context_yield function imports"
                            );
                            yields += 1;
                            ensure!(
                                yields <= 1,
                                "board permits at most one context_yield import"
                            );
                            // The existing system ABI gate checks the exact signature
                            // and rejects reference, reexport, and tail-call escapes.
                        }
                        _ => bail!("board unsupported import"),
                    }
                }
            }
            Payload::MemorySection(reader) => {
                for memory in reader {
                    check_memory(memory?, false)?;
                    memories += 1;
                }
            }
            Payload::StartSection { .. } => bail!("board start function unsupported"),
            Payload::TableSection(_) | Payload::ElementSection(_) => {
                bail!("board tables/elements unsupported")
            }
            Payload::DataSection(_) | Payload::DataCountSection { .. } => {
                bail!("board initial/passive data unsupported")
            }
            Payload::CodeSectionEntry(body) if features & c1_isa::BULK == 0 => {
                let mut reader = body.get_operators_reader()?;
                while !reader.eof() {
                    ensure!(
                        !matches!(
                            reader.read()?,
                            Operator::MemoryCopy { .. } | Operator::MemoryFill { .. }
                        ),
                        "board bulk operations require native BULK; owned-only fallback forbidden"
                    );
                }
            }
            _ => {}
        }
    }
    ensure!(
        memories == 1,
        "board memory requires exactly one two-page memory"
    );
    Ok(())
}

/// Imported memory has an exact limit; a local editing declaration may omit max.
fn check_memory(memory: MemoryType, imported: bool) -> Result<()> {
    ensure!(
        !memory.memory64
            && !memory.shared
            && memory.page_size_log2.is_none()
            && memory.initial == 2
            && (memory.maximum == Some(2) || (!imported && memory.maximum.is_none())),
        "board memory must be unshared Memory32 with two pages and max=2 (optional for a definition)"
    );
    Ok(())
}
