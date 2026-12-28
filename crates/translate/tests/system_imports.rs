//! Typed system imports preserve Wasm indices while emitting only host-approved effects.
use c1_translate::translate_with_system_imports;

/// Each imported descriptor consumes the same admission budget as a local function.
#[test]
fn imports_and_definitions_share_function_and_signature_limits() {
    use wasm_encoder::{
        CodeSection, EntityType, FunctionSection, ImportSection, Module, TypeSection, ValType,
    };
    for (imports, definitions, params, message) in [
        (100_000, 1, 0, "function count limit"),
        (1, 1000, 1000, "signature slot limit"),
    ] {
        let mut types = TypeSection::new();
        types.ty().function([ValType::I64], [ValType::I64]);
        types.ty().function(vec![ValType::I32; params], []);
        let mut names = ImportSection::new();
        for _ in 0..imports {
            names.import("c1", "domain_create", EntityType::Function(0));
        }
        let mut funcs = FunctionSection::new();
        let mut code = CodeSection::new();
        for _ in 0..definitions {
            funcs.function(1);
            code.raw(&[0, 0x0b]);
        }
        let mut module = Module::new();
        module
            .section(&types)
            .section(&names)
            .section(&funcs)
            .section(&code);
        let result = translate_with_system_imports(&module.finish(), 0, &["domain_create"]);
        let Err(error) = result else {
            panic!("accepted a module exceeding the {message}");
        };
        assert!(error.to_string().contains(message), "{error}");
    }
}

/// Host approval matches exact fields, never debug names, aliases or raw opcodes.
#[test]
fn rejects_unapproved_unused_aliases_and_wrong_import_kinds() {
    for (module, field, declaration, allowed) in [
        (
            "c1",
            "domain_create",
            "(func (param i64) (result i64))",
            vec![],
        ),
        (
            "env",
            "domain_create",
            "(func (param i64) (result i64))",
            vec!["domain_create"],
        ),
        (
            "c1",
            "DOMAIN_CREATE",
            "(func (param i64) (result i64))",
            vec!["DOMAIN_CREATE"],
        ),
        (
            "c1",
            "domain_create_checked",
            "(func (param i64) (result i64 i32))",
            vec!["domain_create"],
        ),
        (
            "c1",
            "domain_create",
            "(func (param i64) (result i64))",
            vec!["domain_create_checked"],
        ),
        (
            "c1",
            "e0300001",
            "(func (param i64) (result i64))",
            vec!["e0300001"],
        ),
        (
            "c1",
            "domain_create",
            "(func (param i32) (result i64))",
            vec!["domain_create"],
        ),
        (
            "c1",
            "domain_create",
            "(func (param f64) (result i64))",
            vec!["domain_create"],
        ),
        (
            "c1",
            "domain_create",
            "(func (param i64) (result i64 i32))",
            vec!["domain_create"],
        ),
        ("c1", "domain_create", "(memory 1)", vec!["domain_create"]),
        (
            "c1",
            "domain_create",
            "(table 1 funcref)",
            vec!["domain_create"],
        ),
        ("c1", "domain_create", "(global i64)", vec!["domain_create"]),
    ] {
        let bytes = wat::parse_str(format!(
            r#"(module (import "{module}" "{field}" {declaration}))"#
        ))
        .unwrap();
        assert!(
            translate_with_system_imports(&bytes, 0, &allowed).is_err(),
            "accepted {module}::{field} {declaration}"
        );
    }
    let bytes = wat::parse_str(
        r#"(module
        (import "c1" "domain_create" (func $approved (param i64) (result i64)))
        (import "c1" "domain_retire" (func $domain_create (param i64) (result i32))))"#,
    )
    .unwrap();
    assert!(translate_with_system_imports(&bytes, 0, &["domain_create"]).is_err());
}

/// Binary/type validation remains mandatory before any import can emit an effect.
#[test]
fn malformed_modules_fail_without_panicking() {
    let bytes = wat::parse_str(
        r#"(module
        (import "c1" "domain_create" (func $c (param i64) (result i64)))
        (func (result i64) call $c))"#,
    )
    .unwrap();
    assert!(translate_with_system_imports(&bytes, 0, &["domain_create"]).is_err());
    for bytes in [
        b"not wasm".as_slice(),
        &bytes[..bytes.len() - 1],
        &[0, 97, 115, 109, 1, 0, 0, 0, 2, 1, 255],
    ] {
        assert!(translate_with_system_imports(bytes, 0, &["domain_create"]).is_err());
    }
}

/// Repeated imports retain distinct trap slots and dead calls neither emit nor inflate peaks.
#[test]
fn duplicates_local_tails_and_dead_calls_preserve_indices() {
    let bytes = wat::parse_str(
        r#"(module
        (import "c1" "domain_create" (func $a (param i64) (result i64)))
        (import "c1" "domain_create" (func $b (param i64) (result i64)))
        (func $local (param i64) (result i64) local.get 0)
        (func (export "run") (result i64) i64.const 99 call $b return_call $local)
        (func (export "dead") unreachable i64.const 0 call $a drop))"#,
    )
    .unwrap();
    let image = translate_with_system_imports(&bytes, 0, &["domain_create"]).unwrap();
    assert_ne!(image.functions[0].entry, image.functions[1].entry);
    for f in &image.functions[..2] {
        assert_eq!(image.words[f.entry as usize / 4], 0x1e000000);
    }
    assert_eq!(image.exports["run"], 3);
    assert!(image.words.contains(&0x5a000002));
    assert_eq!(image.words.iter().filter(|&&w| w == 0xe0300001).count(), 1);
    assert_eq!(image.functions[4].peak, 0);
}

/// Actual rustc imports and local calls keep original binary offsets at both optimization levels.
#[test]
fn actual_rust_imports_keep_function_indices_and_origins() {
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!("system-imports-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    let source = out.join("system.rs");
    std::fs::write(&source, r#"
        #![no_std]
        #![no_main]
        /// Supply the no-runtime panic path.
        #[panic_handler] fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
        #[link(wasm_import_module = "c1")]
        unsafe extern "C" { fn domain_create(launch: u64) -> u64; fn domain_retire(domain: u64) -> u32; }
        /// Preserve an ordinary call alongside imported effects.
        #[inline(never)] fn local(x: u64) -> u64 { x.wrapping_add(1) }
        /// Call both imported effects and return their combined result.
        #[unsafe(no_mangle)] pub extern "C" fn run(x: u64) -> u64 {
            unsafe { let d = domain_create(local(x)); d.wrapping_add(domain_retire(d) as u64) }
        }
    "#).unwrap();
    for opt in [0, 1] {
        let wasm = out.join(format!("system-{opt}.wasm"));
        let result = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--target=wasm32-unknown-unknown",
                "--crate-type=cdylib",
                "-Cpanic=abort",
                "-Cdebuginfo=2",
                &format!("-Copt-level={opt}"),
            ])
            .arg(&source)
            .arg("-o")
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let bytes = std::fs::read(wasm).unwrap();
        let image = translate_with_system_imports(
            &bytes,
            c1_isa::DEFAULT_FEATURES,
            &["domain_create", "domain_retire"],
        )
        .unwrap();
        assert!(image.exports["run"] >= 2);
        assert!(image.words.iter().any(|w| w >> 24 == 0x18));
        for word in [0xe0300001, 0xe0300004] {
            let pc = image.words.iter().position(|&w| w == word).unwrap();
            let op = &image.wasm[image.origins[pc].unwrap()];
            assert!(op.function >= 2);
            assert_eq!(bytes[op.offset], 0x10);
            let index: usize = op.text.strip_prefix("call ").unwrap().parse().unwrap();
            assert!(index < 2);
            assert_eq!(
                image.words[image.functions[index].entry as usize / 4],
                0x1e000000
            );
        }
    }
    std::fs::remove_dir_all(out).unwrap();
}

/// Every §6.3 checked form has a fixed scalar signature and constant selector.
#[test]
fn checked_whitelist_has_exact_signatures_and_selectors() {
    for (name, form, params, results) in [
        ("domain_create_checked", 0x0001, "i64", "i64 i32"),
        ("auth_grant", 0x0002, "i64 i32 i64", "i32"),
        ("auth_drop", 0x0003, "i32 i64", "i32"),
        ("domain_retire", 0x0004, "i64", "i32"),
        ("image_seal", 0x0010, "i64 i64", "i64 i32"),
        ("instance_bind", 0x0011, "i64 i64 i64", "i64 i32"),
        ("bind_replace", 0x0012, "i64 i64 i64", "i32"),
        ("object_retire", 0x0013, "i64", "i32"),
        ("context_create", 0x0020, "i64 i64 i64 i64 i64", "i64 i32"),
        ("context_release", 0x0021, "i64", "i32"),
        ("stack_extend", 0x0022, "i64 i64", "i32"),
        ("route_bind", 0x0023, "i32 i64 i64", "i32"),
        ("memory_publish", 0x0030, "i64 i64 i64 i64", "i32"),
        ("table_back", 0x0031, "i64 i64 i64", "i32"),
        ("page_surrender", 0x0032, "i64 i64", "i32"),
        ("page_reacquire", 0x0033, "i64 i64 i64", "i32"),
        ("map_publish", 0x0034, "i64 i64 i64", "i32"),
        ("grant_issue", 0x0040, "i64 i64 i64 i64 i32", "i64 i32"),
        ("grant_delegate", 0x0041, "i64 i64 i64 i64 i32", "i64 i32"),
        ("window_map", 0x0042, "i64 i64 i64 i64 i64 i32", "i32"),
        ("window_release", 0x0043, "i64 i64 i64", "i32"),
        ("grant_revoke", 0x0044, "i64", "i32"),
        ("fault_accept", 0x0050, "i64", "i32"),
        ("fault_resolve", 0x0051, "i64 i32", "i32"),
        ("device_assign", 0x0060, "i64 i64 i64", "i64 i32"),
        ("device_withdraw", 0x0061, "i64", "i32"),
    ] {
        let args = params
            .split_whitespace()
            .enumerate()
            .map(|(i, _)| format!("local.get {i} "))
            .collect::<String>();
        let source = format!(
            r#"(module (import "c1" "{name}" (func $request (param {params}) (result {results})))
            (func (export "run") (param {params}) (result {results}) {args} call $request))"#
        );
        let bytes = wat::parse_str(source).unwrap();
        let image = translate_with_system_imports(&bytes, 0, &[name])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let pc = image
            .words
            .iter()
            .position(|&w| w == 0xe0300000 | form)
            .unwrap();
        assert_ne!(image.words[pc + 1], 0x02000001, "{name} discarded status");
        assert_eq!(
            image.functions[1].peak as usize,
            params
                .split_whitespace()
                .count()
                .max(results.split_whitespace().count())
        );
        let wrong = wat::parse_str(format!(r#"(module (import "c1" "{name}" (func)))"#)).unwrap();
        assert!(translate_with_system_imports(&wrong, 0, &[name]).is_err());
        assert!(translate_with_system_imports(&bytes, 0, &[]).is_err());
    }
}

/// Approved imports cannot escape direct-call lowering through any reference path.
#[test]
fn rejects_import_escape_paths_even_in_dead_code() {
    for body in [
        r#"(export "alias" (func $create))"#,
        "(table 1 funcref) (elem (i32.const 0) $create)",
        "(elem declare func $create)",
        "(elem funcref (ref.func $create))",
        "(global funcref (ref.func $create))",
        "(func (result funcref) ref.func $create) (elem declare func $create)",
        "(func (result i64) i64.const 0 return_call $create)",
        "(func unreachable i64.const 0 return_call $create)",
        "(table 1 funcref) (func i64.const 0 i32.const 0 call_indirect (param i64) (result i64) drop)",
        "(table 1 funcref) (func (result i64) i64.const 0 i32.const 0 return_call_indirect (param i64) (result i64))",
        "(func $start) (start $start)",
    ] {
        let bytes = wat::parse_str(format!(
            r#"(module
            (import "c1" "domain_create" (func $create (param i64) (result i64)))
            {body})"#
        ))
        .unwrap();
        assert!(
            translate_with_system_imports(&bytes, c1_isa::DEFAULT_FEATURES, &["domain_create"])
                .is_err(),
            "accepted escape: {body}"
        );
    }
}

/// Runtime imports use fixed single-word encodings and preserve their status.
#[test]
fn allowlisted_runtime_imports_lower_to_exact_words_without_dropping_status() {
    let cases = [
        ("context_switch", "i64", "i32", 0xe0030000),
        ("irq_schedule", "", "i32", 0xe0310003),
        ("device_write32", "i64 i64 i32", "i32", 0xe0330006),
        ("device_write64", "i64 i64 i64", "i32", 0xe0330007),
        ("context_yield", "", "i32", 0xe0310000),
    ];
    for (name, params, results, word) in cases {
        let args = params
            .split_whitespace()
            .map(|ty| format!("{ty}.const 0 "))
            .collect::<String>();
        let signature = if params.is_empty() {
            String::new()
        } else {
            format!("(param {params})")
        };
        let bytes = wat::parse_str(format!(
            r#"(module (import "c1" "{name}" (func $runtime {signature} (result {results})))
                (func (export "run") {signature} (result {results}) {args} call $runtime))"#
        ))
        .unwrap();
        let image = translate_with_system_imports(&bytes, 0, &[name]).unwrap();
        assert_eq!(
            image.words.iter().filter(|&&w| w == word).count(),
            1,
            "{name}"
        );
        let pc = image.words.iter().position(|&w| w == word).unwrap();
        let origin = &image.wasm[image.origins[pc].unwrap()];
        assert_eq!(origin.function, 1);
        assert_eq!(origin.text, "call 0");
        assert_ne!(
            image.words.get(pc + 1),
            Some(&0x02000001),
            "{name} discarded status"
        );
        assert!(translate_with_system_imports(&bytes, 0, &[]).is_err());
        assert!(c1_translate::translate(&bytes).is_err());
        assert!(
            c1_translate::SYSTEM_IMPORTS
                .iter()
                .all(|abi| abi.name != name)
        );
    }
    assert_eq!(c1_translate::SYSTEM_IMPORTS.len(), 27);
}

/// Runtime import approval is by exact field name and signature.
#[test]
fn runtime_imports_reject_wrong_types_and_reexports() {
    for (field, decl, allowed) in [
        (
            "context_switch",
            "(func (param i32) (result i32))",
            "context_switch",
        ),
        ("irq_schedule", "(func (result i64))", "irq_schedule"),
        ("context_yield", "(func (result i64))", "context_yield"),
        (
            "context_yield",
            "(func (param i64) (result i32))",
            "context_yield",
        ),
        ("context_yield", "(func (result i32))", "irq_schedule"),
        (
            "grant_issue_handle",
            "(func (param i64 i64 i64 i64 i64) (result i64))",
            "grant_issue_handle",
        ),
        (
            "grant_issue_handle",
            "(func (param i64 i64 i64 i64 i32) (result i64 i32))",
            "grant_issue_handle",
        ),
        (
            "device_write32",
            "(func (param i64 i64 i64) (result i32))",
            "device_write32",
        ),
        (
            "device_write64",
            "(func (param i64 i64 i32) (result i32))",
            "device_write64",
        ),
        (
            "device_write32",
            "(func (param i64 i64 i32) (result i32))",
            "device_write64",
        ),
    ] {
        let bytes = wat::parse_str(format!(r#"(module (import "c1" "{field}" {decl}))"#)).unwrap();
        let error = translate_with_system_imports(&bytes, 0, &[allowed]).unwrap_err();
        let expected = if field == allowed {
            "wrong signature"
        } else {
            "unapproved system import"
        };
        assert!(
            error.to_string().contains(expected),
            "{field} {decl}: {error}"
        );
    }
    let bytes = wat::parse_str(
        r#"(module
        (import "c1" "context_switch" (func $switch (param i64) (result i32)))
        (export "escape" (func $switch)))"#,
    )
    .unwrap();
    assert!(translate_with_system_imports(&bytes, 0, &["context_switch"]).is_err());
}

/// The grant alias returns only the native handle and leaves its bits intact.
#[test]
fn grant_issue_handle_drops_only_status_at_the_call_origin() {
    use c1_isa::Ty::{I32, I64};

    let name = "grant_issue_handle";
    let bytes = wat::parse_str(
        r#"(module
        (import "c1" "grant_issue_handle" (func $issue (param i64 i64 i64 i64 i32) (result i64)))
        (func (export "run") (param i64 i64 i64 i64 i32) (result i64)
            local.get 0 local.get 1 local.get 2 local.get 3 local.get 4 call $issue))"#,
    )
    .unwrap();
    let image = translate_with_system_imports(&bytes, 0, &[name]).unwrap();
    assert_eq!(image.functions[0].sig.params, [I64, I64, I64, I64, I32]);
    assert_eq!(image.functions[0].sig.results, [I64]);
    assert_eq!(image.functions[1].peak, 5);
    let pc = image.words.iter().position(|&w| w == 0xe0300040).unwrap();
    assert_eq!(&image.words[pc + 1..], &[0x02000001, 0x16000001]);
    assert_eq!(image.origins[pc], image.origins[pc + 1]);
    let origin = &image.wasm[image.origins[pc].unwrap()];
    assert_eq!(origin.function, 1);
    assert_eq!(origin.text, "call 0");
    assert_eq!(bytes[origin.offset], 0x10);
    assert!(c1_translate::translate(&bytes).is_err());
    assert!(translate_with_system_imports(&bytes, 0, &["grant_issue", "context_yield"]).is_err());
    assert!(
        c1_translate::SYSTEM_IMPORTS
            .iter()
            .all(|abi| abi.name != name)
    );
}

/// The IPC runtime aliases cannot escape direct-call lowering.
#[test]
fn ipc_runtime_aliases_reject_escapes() {
    for (name, signature, result) in [
        ("context_yield", "(result i32)", "i32"),
        (
            "grant_issue_handle",
            "(param i64 i64 i64 i64 i32) (result i64)",
            "i64",
        ),
    ] {
        for (body, error) in [
            (r#"(export "alias" (func $alias))"#.into(), "reexport"),
            ("(elem declare func $alias)".into(), "element escape"),
            (
                format!("(func (result {result}) unreachable return_call $alias)"),
                "reference/tail escape",
            ),
        ] {
            let bytes = wat::parse_str(format!(
                r#"(module (import "c1" "{name}" (func $alias {signature})) {body})"#,
            ))
            .unwrap();
            let err = translate_with_system_imports(&bytes, 0, &[name]).unwrap_err();
            assert!(err.to_string().contains(error), "{name}: {err}");
        }
    }
}

/// The convenience ABI drops only status and budgets its transient extra result.
#[test]
fn create_is_inlined_with_origin_and_native_peak() {
    let bytes = wat::parse_str(
        r#"(module
        (import "c1" "domain_create" (func $create (param i64) (result i64)))
        (func $local (param i64) (result i64) local.get 0)
        (func (export "run") (result i64)
            i64.const 7 call $local call $create))"#,
    )
    .unwrap();
    let image = translate_with_system_imports(&bytes, c1_isa::DEFAULT_FEATURES, &["domain_create"])
        .unwrap();
    assert_eq!(image.exports["run"], 2);
    assert_eq!(image.functions.len(), 3);
    assert_eq!(
        image.words[image.functions[0].entry as usize / 4],
        0x1e000000
    );
    assert!(image.words.contains(&0x18000001));
    let pc = image.words.iter().position(|&w| w == 0xe0300001).unwrap();
    assert_eq!(image.words[pc + 1], 0x02000001);
    assert_eq!(image.origins[pc], image.origins[pc + 1]);
    let origin = &image.wasm[image.origins[pc].unwrap()];
    assert_eq!(origin.function, 2);
    assert_eq!(origin.text, "call 0");
    assert_eq!(bytes[origin.offset], 0x10);
    assert_eq!(image.functions[2].peak, 2);
    assert!(c1_translate::translate(&bytes).is_err());
}
