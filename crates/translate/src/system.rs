//! Fixed typed import ABI for checked requests and runtime calls.
use super::*;

/// Reject every escape before reachability pruning, including dead tail calls.
pub(super) fn check_operator(op: &Operator<'_>, imports: usize) -> Result<()> {
    if imports == 0 {
        return Ok(());
    }
    match op {
        Operator::RefFunc { function_index } | Operator::ReturnCall { function_index } => {
            ensure!(
                *function_index as usize >= imports,
                "system import reference/tail escape"
            );
        }
        Operator::CallIndirect { .. }
        | Operator::ReturnCallIndirect { .. }
        | Operator::CallRef { .. }
        | Operator::ReturnCallRef { .. } => {
            bail!("indirect calls unsupported in system-import modules");
        }
        _ => {}
    }
    Ok(())
}

/// Check reference initializers before resource collection can encode handles.
fn check_expr(expr: wasmparser::ConstExpr<'_>, imports: usize) -> Result<()> {
    let mut reader = expr.get_operators_reader();
    while !reader.eof() {
        check_operator(&reader.read()?, imports)?;
    }
    Ok(())
}

/// Import functions may neither be exported, used at instantiation, nor tabled.
pub(super) fn check_section(payload: &Payload<'_>, imports: usize) -> Result<()> {
    if imports == 0 {
        return Ok(());
    }
    match payload {
        Payload::ExportSection(reader) => {
            for export in reader.clone() {
                let export = export?;
                ensure!(
                    export.kind != wasmparser::ExternalKind::Func
                        || export.index as usize >= imports,
                    "system import reexport unsupported"
                );
            }
        }
        Payload::StartSection { .. } => bail!("start unsupported in system-import modules"),
        Payload::GlobalSection(reader) => {
            for global in reader.clone() {
                check_expr(global?.init_expr, imports)?;
            }
        }
        Payload::ElementSection(reader) => {
            for element in reader.clone() {
                match element?.items {
                    wasmparser::ElementItems::Functions(reader) => {
                        for function in reader {
                            ensure!(
                                function? as usize >= imports,
                                "system import element escape"
                            );
                        }
                    }
                    wasmparser::ElementItems::Expressions(_, reader) => {
                        for expr in reader {
                            check_expr(expr?, imports)?;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// A direct Wasm import and the native request it emits. It grants no authority.
#[derive(Clone, Copy)]
pub struct SystemImport {
    /// Field name in the `c1` module.
    pub name: &'static str,
    /// Fixed checked instruction, never supplied by a guest operand.
    pub word: u32,
    /// Wasm arguments in deepest-first order.
    pub params: &'static [Ty],
    /// Wasm results after any convenience status drop.
    pub results: &'static [Ty],
}

/// Attach the checked request selector to a statically typed import.
const fn request(
    name: &'static str,
    form: u16,
    params: &'static [Ty],
    results: &'static [Ty],
) -> SystemImport {
    SystemImport {
        name,
        word: 0xe0300000 | form as u32,
        params,
        results,
    }
}

/// Runtime imports have fixed native encodings and require explicit approval.
/// They are deliberately separate from the checked-request catalog below.
const RUNTIME_IMPORTS: &[SystemImport] = {
    use Ty::{I32, I64};
    &[
        SystemImport {
            name: "context_switch",
            word: 0xe0030000,
            params: &[I64],
            results: &[I32],
        },
        SystemImport {
            name: "irq_schedule",
            word: 0xe0310003,
            params: &[],
            results: &[I32],
        },
        SystemImport {
            name: "context_yield",
            word: 0xe0310000,
            params: &[],
            results: &[I32],
        },
        request(
            "grant_issue_handle",
            0x0040,
            &[I64, I64, I64, I64, I32],
            &[I64],
        ),
        SystemImport {
            name: "device_write32",
            word: 0xe0330006,
            params: &[I64, I64, I32],
            results: &[I32],
        },
        SystemImport {
            name: "device_write64",
            word: 0xe0330007,
            params: &[I64, I64, I64],
            results: &[I32],
        },
    ]
};

/// The same fixed signatures drive admission, translation and the debugger reference.
pub const SYSTEM_IMPORTS: &[SystemImport] = {
    use Ty::{I32, I64};
    &[
        request("domain_create", 0x0001, &[I64], &[I64]),
        request("domain_create_checked", 0x0001, &[I64], &[I64, I32]),
        request("auth_grant", 0x0002, &[I64, I32, I64], &[I32]),
        request("auth_drop", 0x0003, &[I32, I64], &[I32]),
        request("domain_retire", 0x0004, &[I64], &[I32]),
        request("image_seal", 0x0010, &[I64, I64], &[I64, I32]),
        request("instance_bind", 0x0011, &[I64, I64, I64], &[I64, I32]),
        request("bind_replace", 0x0012, &[I64, I64, I64], &[I32]),
        request("object_retire", 0x0013, &[I64], &[I32]),
        request(
            "context_create",
            0x0020,
            &[I64, I64, I64, I64, I64],
            &[I64, I32],
        ),
        request("context_release", 0x0021, &[I64], &[I32]),
        request("stack_extend", 0x0022, &[I64, I64], &[I32]),
        request("route_bind", 0x0023, &[I32, I64, I64], &[I32]),
        request("memory_publish", 0x0030, &[I64, I64, I64, I64], &[I32]),
        request("table_back", 0x0031, &[I64, I64, I64], &[I32]),
        request("page_surrender", 0x0032, &[I64, I64], &[I32]),
        request("page_reacquire", 0x0033, &[I64, I64, I64], &[I32]),
        request("map_publish", 0x0034, &[I64, I64, I64], &[I32]),
        request(
            "grant_issue",
            0x0040,
            &[I64, I64, I64, I64, I32],
            &[I64, I32],
        ),
        request(
            "grant_delegate",
            0x0041,
            &[I64, I64, I64, I64, I32],
            &[I64, I32],
        ),
        request(
            "window_map",
            0x0042,
            &[I64, I64, I64, I64, I64, I32],
            &[I32],
        ),
        request("window_release", 0x0043, &[I64, I64, I64], &[I32]),
        request("grant_revoke", 0x0044, &[I64], &[I32]),
        request("fault_accept", 0x0050, &[I64], &[I32]),
        request("fault_resolve", 0x0051, &[I64, I32], &[I32]),
        request("device_assign", 0x0060, &[I64, I64, I64], &[I64, I32]),
        request("device_withdraw", 0x0061, &[I64], &[I32]),
    ]
};

impl SystemImport {
    /// Single-result conveniences hide only the topmost native status slot.
    pub(super) fn drops_status(&self) -> bool {
        matches!(self.name, "domain_create" | "grant_issue_handle")
    }
    /// Copy the small fixed signature into the image's function descriptor.
    pub fn signature(&self) -> Signature {
        Signature {
            params: self.params.to_vec(),
            results: self.results.to_vec(),
        }
    }

    /// Inline the native operation at the caller, preserving its source origin.
    pub(super) fn lower(&self, e: &mut Emitter) {
        e.emit(self.word);
        if self.drops_status() {
            e.emit(0x02000001);
        }
    }
}

/// Resolve only exact approved module/field pairs with the specified Wasm type.
pub(super) fn admit(
    import: &wasmparser::Import<'_>,
    types: &[Signature],
    allowed: &[&str],
) -> Result<SystemImport> {
    ensure!(
        import.module == "c1" && allowed.contains(&import.name),
        "unapproved system import {}::{}",
        import.module,
        import.name
    );
    let wasmparser::TypeRef::Func(index) = import.ty else {
        bail!("system imports must be direct functions")
    };
    let abi = SYSTEM_IMPORTS
        .iter()
        .chain(RUNTIME_IMPORTS.iter())
        .copied()
        .find(|abi| abi.name == import.name)
        .ok_or_else(|| anyhow::anyhow!("unknown system import {}", import.name))?;
    ensure!(
        types.get(index as usize) == Some(&abi.signature()),
        "wrong signature for system import {}",
        import.name
    );
    Ok(abi)
}
