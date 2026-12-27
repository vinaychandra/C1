//! Explicit guest linking executes ordinary C1 calls, never host callbacks.
use c1_cpu::{Config, Cpu};
use c1_translate::link::translate_linked;

/// Execute an exported entry using real CPU state and a finite instruction budget.
fn run(image: &c1_isa::Image, export: &str, args: &[u64]) -> Vec<u64> {
    let mut cpu = Cpu::with_config(
        image,
        export,
        args,
        Config {
            features: image.required,
            ..Config::default()
        },
    )
    .unwrap();
    for _ in 0..10000 {
        cpu.step().unwrap();
        if let Some(result) = &cpu.result {
            return result.clone();
        }
    }
    panic!("linked guest failed to finish");
}

/// Repeated imports share one body while every caller reference retains its meaning.
#[test]
fn repeated_imports_preserve_caller_resources_and_references() {
    let provider = wat::parse_str(
        r#"(module
      (type $sig (func (param i32) (result i32)))
      (func $helper (type $sig) local.get 0 i32.const 2 i32.mul)
      (func (export "adjust") (type $sig)
        local.get 0 block (type $sig) call $helper end i32.const 3 i32.add))"#,
    )
    .unwrap();
    let caller = wat::parse_str(
        r#"(module
      (type $unrelated (func (result i64)))
      (type $sig (func (param i32) (result i32)))
      (type $same (func (param i32) (result i32)))
      (import "math" "adjust" (func $a (type $sig)))
      (import "math" "adjust" (func $b (type $same)))
      (memory 1) (data (i32.const 0) "\07\00\00\00")
      (global $g (mut i32) (i32.const 0))
      (table 3 funcref)
      (elem (i32.const 0) func $a $b $local)
      (func $start i32.const 5 global.set $g) (start $start)
      (func $local (type $sig) local.get 0 i32.const 1 i32.add)
      (export "alias" (func $b))
      (func (export "reference") (result funcref) ref.func $b)
      (func (export "run") (result i32)
        i32.const 0 i32.load call $a call $b
        i32.const 0 call_indirect (type $same)
        call $local global.get $g i32.add))"#,
    )
    .unwrap();
    let image = translate_linked(&caller, "math", &provider, 0).unwrap();
    assert_eq!(run(&image, "run", &[]), [83]);
    assert_eq!(run(&image, "alias", &[19]), [41]);
    assert_eq!(
        run(&image, "reference", &[]),
        [image.exports["alias"] as u64 + 1]
    );
    assert_eq!(
        image.tables[0].elements[0].1[0],
        image.tables[0].elements[0].1[1]
    );
    assert!(!image.exports.contains_key("adjust"));
    assert!(
        image
            .wasm
            .iter()
            .any(|op| op.text.starts_with("[linked:caller "))
    );
    assert!(
        image
            .wasm
            .iter()
            .any(|op| op.text.starts_with("[linked:provider "))
    );
    for op in &image.wasm {
        assert!(op.text.contains(&format!("offset={}]", op.offset)));
    }
    assert!(
        c1_translate::translate(&caller).is_err(),
        "default translation must not acquire a binding registry"
    );
}

/// Mixed scalar results survive local calls; FP target requirements remain enforced.
#[test]
fn provider_supports_all_scalar_numeric_types() {
    let provider = wat::parse_str(
        r#"(module
      (func $twice (param f64) (result f64) local.get 0 f64.const 2 f64.mul)
      (func (export "mixed") (param i32 i64 f32 f64) (result i32 i64 f32 f64)
        (local f64)
        local.get 3 call $twice local.set 4
        local.get 0 i32.const 1 i32.add
        local.get 1 i64.const 3 i64.mul
        local.get 2 f32.const 0.5 f32.add local.get 4))"#,
    )
    .unwrap();
    let caller = wat::parse_str(
        r#"(module
      (import "math" "mixed" (func $f (param i32 i64 f32 f64) (result i32 i64 f32 f64)))
      (export "run" (func $f)))"#,
    )
    .unwrap();
    assert!(translate_linked(&caller, "math", &provider, 0).is_err());
    let image = translate_linked(&caller, "math", &provider, c1_isa::FP).unwrap();
    assert_eq!(image.required, c1_isa::FP);
    assert_eq!(
        run(
            &image,
            "run",
            &[8, 9, 4.0f32.to_bits() as u64, 7.0f64.to_bits()]
        ),
        [9, 27, 4.5f32.to_bits() as u64, 14.0f64.to_bits()]
    );
}

/// Preserve passive data indices and reindex expression-form element function refs.
#[test]
fn caller_bulk_segments_survive_linking() {
    let provider = wat::parse_str(
        r#"(module
      (func (export "f") (param i32) (result i32) local.get 0 i32.const 1 i32.add))"#,
    )
    .unwrap();
    let caller = wat::parse_str(
        r#"(module
      (type $sig (func (param i32) (result i32)))
      (import "math" "f" (func $f (type $sig)))
      (memory 1) (data $data "\29\00\00\00")
      (table 1 funcref) (elem (i32.const 0) funcref (ref.func $f))
      (func (export "run") (result i32)
        i32.const 0 i32.const 0 i32.const 4 memory.init $data
        i32.const 0 i32.load i32.const 0 call_indirect (type $sig)))"#,
    )
    .unwrap();
    let image = translate_linked(&caller, "math", &provider, c1_isa::BULK).unwrap();
    assert_eq!(run(&image, "run", &[]), [42]);
}

/// Linking refuses unsupported caller sections before publishing executable code.
#[test]
fn unsupported_caller_section_fails_before_execution() {
    let caller = wat::parse_str(
        r#"(module
      (import "math" "f" (func)) (tag $exception)
      (func (export "run") throw $exception))"#,
    )
    .unwrap();
    let provider = wat::parse_str(r#"(module (func (export "f")))"#).unwrap();
    let error = translate_linked(&caller, "math", &provider, c1_isa::DEFAULT_FEATURES).unwrap_err();
    assert!(
        format!("{error:#}").contains("unsupported caller section"),
        "{error:#}"
    );
}

/// Missing names, wrong shapes and unresolved unused imports are all admission errors.
#[test]
fn binding_rejections_are_complete() {
    let provider =
        wat::parse_str(r#"(module (func (export "f") (param i32) (result i32) local.get 0))"#)
            .unwrap();
    for (caller, message) in [
        (
            r#"(module (import "math" "missing" (func)))"#,
            "missing provider export",
        ),
        (
            r#"(module (import "math" "f" (func (param i64) (result i64))))"#,
            "signature mismatch",
        ),
        (
            r#"(module (import "other" "f" (func (param i32) (result i32))))"#,
            "unbound import",
        ),
        (
            r#"(module (import "math" "f" (func (param i32) (result i32))) (import "unused" "f" (func)))"#,
            "unbound import",
        ),
        (r#"(module (import "c1" "yield" (func)))"#, "unbound import"),
        (
            r#"(module (import "math" "memory" (memory 1)))"#,
            "only function imports",
        ),
        (r#"(module (func (export "run")))"#, "no imports"),
    ] {
        let error =
            translate_linked(&wat::parse_str(caller).unwrap(), "math", &provider, 0).unwrap_err();
        assert!(format!("{error:#}").contains(message), "{error:#}");
    }
    assert!(
        translate_linked(&[], "c1", &provider, 0)
            .unwrap_err()
            .to_string()
            .contains("reserved")
    );
    assert!(translate_linked(&[], "math", &provider, 0).is_err());
    let caller = wat::parse_str(r#"(module (import "math" "f" (func)))"#).unwrap();
    assert!(translate_linked(&caller, "math", b"not wasm", 0).is_err());
}

/// Provider state is refused even when its exported function never touches it.
#[test]
fn provider_has_no_instance_state_or_privileges() {
    let caller = wat::parse_str(r#"(module (import "math" "f" (func)))"#).unwrap();
    for declaration in [
        "(memory 1)",
        "(table 1 funcref)",
        "(global i32 (i32.const 0))",
        "(data \"unused\")",
        "(elem func)",
        "(start 0)",
        "(import \"c1\" \"yield\" (func))",
        "(import \"math\" \"other\" (func))",
        "(tag (param i32))",
    ] {
        let provider =
            wat::parse_str(format!("(module {declaration} (func (export \"f\")))")).unwrap();
        assert!(
            translate_linked(&caller, "math", &provider, 0).is_err(),
            "accepted {declaration}"
        );
    }
    let provider = wat::parse_str(format!(
        "(module {} (func (export \"f\")))",
        "(func)".repeat(4096)
    ))
    .unwrap();
    assert!(
        translate_linked(&caller, "math", &provider, 0)
            .unwrap_err()
            .to_string()
            .contains("function limit")
    );
}

/// Provider tail recursion and caller tail entry both use remapped local indices.
#[test]
fn tail_calls_and_imported_start_are_reindexed() {
    let provider = wat::parse_str(
        r#"(module
      (func (export "init"))
      (func $sum (export "sum") (param i32 i32) (result i32)
        local.get 0 i32.eqz if (result i32) local.get 1 else
          local.get 0 i32.const 1 i32.sub
          local.get 0 local.get 1 i32.add return_call $sum end))"#,
    )
    .unwrap();
    let caller = wat::parse_str(
        r#"(module
      (import "math" "sum" (func $sum (param i32 i32) (result i32)))
      (import "math" "init" (func $init)) (start $init)
      (func (export "run") (result i32) i32.const 10 i32.const 0 return_call $sum))"#,
    )
    .unwrap();
    let image = translate_linked(&caller, "math", &provider, 0).unwrap();
    assert_eq!(run(&image, "run", &[]), [55]);
    assert_eq!(image.start, Some(1));
}

/// Reject oversized callers before parsing, matching the ordinary API limit.
#[test]
fn caller_input_is_bounded() {
    let error = translate_linked(&vec![0; 16 * 1024 * 1024 + 1], "math", &[], 0).unwrap_err();
    assert!(error.to_string().contains("caller byte limit"), "{error:#}");
}

/// Reject oversized providers before parsing or allocating validator state.
#[test]
fn provider_input_is_bounded() {
    let error = translate_linked(&[], "math", &vec![0; 1_048_577], 0).unwrap_err();
    assert!(
        error.to_string().contains("provider byte limit"),
        "{error:#}"
    );
}

/// Reject reference-bearing providers even if their exported entry is numeric.
#[test]
fn provider_is_numeric_only() {
    let caller = wat::parse_str(
        r#"(module
      (import "math" "adjust" (func $f (result i32)))
      (export "run" (func $f)))"#,
    )
    .unwrap();
    for provider in [
        r#"(module (func (export "adjust") (result i32) (local funcref) i32.const 1))"#,
        r#"(module (type (func (param externref))) (func (export "adjust") (result i32) i32.const 1))"#,
        r#"(module (func (export "adjust") (result i32) ref.null func drop i32.const 1))"#,
        r#"(module (func (export "adjust") (result i32) block (result externref) unreachable end drop i32.const 1))"#,
    ] {
        let error = translate_linked(&caller, "math", &wat::parse_str(provider).unwrap(), 0)
            .expect_err("reference provider must not be linked");
        assert!(format!("{error:#}").contains("numeric"), "{error:#}");
    }
}

/// Compile separate binaries and execute the linked entry on the base CPU.
#[test]
fn separate_provider_with_local_calls() {
    let provider = wat::parse_str(
        r#"(module
      (func $twice (param i32) (result i32) local.get 0 i32.const 2 i32.mul)
      (func (export "adjust") (param i32) (result i32)
        local.get 0 call $twice i32.const 3 i32.add))"#,
    )
    .unwrap();
    let caller = wat::parse_str(
        r#"(module
      (import "math" "adjust" (func $adjust (param i32) (result i32)))
      (func (export "run") (result i32) i32.const 19 call $adjust))"#,
    )
    .unwrap();
    let image = translate_linked(&caller, "math", &provider, 0).unwrap();
    assert_eq!(run(&image, "run", &[]), [41]);
}
