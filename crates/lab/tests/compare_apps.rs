//! Exercise the independent comparison path used by the multi-app debugger.
use c1_lab::compare_app;

/// Use the same compiler and example sources as the editor.
#[cfg(target_os = "macos")]
#[test]
fn rust_workloads_agree_with_node_on_both_targets() {
    for (source, args) in [
        (include_str!("../../../examples/apps/parser.rs"), [3]),
        (include_str!("../../../examples/apps/compress.rs"), [14]),
        (include_str!("../../../examples/apps/database.rs"), [7]),
    ] {
        let bytes = c1_frontend::compile(source, true).unwrap();
        let result = compare_app(&bytes, &args);
        assert_eq!(result["status"], "match", "{result}");
    }
}

/// Unsupported observations must not turn into a partial match.
#[test]
fn rejects_unobservable_unsupported_and_unbounded_apps() {
    for module in [
        r#"(module (memory 1) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (memory (export "a") (export "b") 1) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (memory (export "memory") 3) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (memory (export "memory") 1 2 shared) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (memory (export "memory") i64 1) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (memory 1) (memory 1) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (memory (export "memory") 1) (func (export "run") (result i32) i32.const 65535 memory.grow))"#,
        r#"(module (table 1 funcref) (func (export "run") (result i32) ref.null func i32.const 1000000000 table.grow))"#,
        r#"(module (table 100000 funcref) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (func $s) (start $s) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (import "host" "f" (func)) (func (export "run") (result i32) i32.const 0))"#,
        r#"(module (func (export "run") (result i64) i64.const 0))"#,
    ] {
        let bytes = wat::parse_str(module).unwrap();
        let result = compare_app(&bytes, &[]);
        assert_eq!(result["status"], "unavailable", "{module}: {result}");
    }
    assert_eq!(
        compare_app(&vec![0; (16 << 20) + 1], &[])["status"],
        "unavailable"
    );
    assert_eq!(compare_app(&[0], &[])["status"], "unavailable");
    let bytes =
        wat::parse_str(r#"(module (func (export "run") (param i32) (result i32) local.get 0))"#)
            .unwrap();
    for args in [vec![], vec![u64::MAX], vec![0; 5]] {
        assert_eq!(compare_app(&bytes, &args)["status"], "unavailable");
    }
}

/// Return control even when the guest never reaches a terminal instruction.
#[test]
fn bounds_nonterminating_reference() {
    let bytes =
        wat::parse_str(r#"(module (func (export "run") (result i32) (loop br 0) i32.const 0))"#)
            .unwrap();
    let start = std::time::Instant::now();
    let result = compare_app(&bytes, &[]);
    assert_eq!(result["status"], "unavailable", "{result}");
    assert!(
        result["detail"].as_str().unwrap().contains("timed out"),
        "{result}"
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

/// Repeated runs must not inherit memory or arguments from an earlier instance.
#[test]
fn handles_zero_pages_four_args_and_fresh_instances() {
    let bytes = wat::parse_str(
        r#"(module (memory (export "heap") 0)
      (func (export "run") (param i32 i32 i32 i32) (result i32)
        local.get 0 local.get 1 i32.add local.get 2 i32.xor local.get 3 i32.add))"#,
    )
    .unwrap();
    assert_eq!(
        compare_app(&bytes, &[u32::MAX as u64, 1, 3, 4])["status"],
        "match"
    );
    let bytes = wat::parse_str(r#"(module (memory (export "memory") 1)
      (func (export "run") (result i32) i32.const 0 i32.const 0 i32.load i32.const 1 i32.add i32.store i32.const 0 i32.load))"#).unwrap();
    let first = compare_app(&bytes, &[]);
    assert_eq!(first["status"], "match");
    assert_eq!(compare_app(&bytes, &[]), first);
}

/// Compare two complete pages without returning a two-page diagnostic.
#[test]
fn compares_all_memory_including_high_writes_before_traps() {
    for ending in [
        "i32.const -1",
        "unreachable",
        "i32.const 131072 i32.load",
        "i32.const 1 i32.const 0 i32.div_s",
    ] {
        let bytes = wat::parse_str(format!(
            r#"(module (memory (export "memory") 2)
          (data (i32.const 90000) "seed")
          (func (export "run") (result i32)
            i32.const 131071 i32.const 173 i32.store8 {ending}))"#
        ))
        .unwrap();
        let result = compare_app(&bytes, &[]);
        assert_eq!(result["status"], "match", "{ending}: {result}");
        assert!(
            result["detail"].as_str().unwrap().contains("131072 bytes"),
            "{result}"
        );
        assert!(
            result["detail"].as_str().unwrap().len() < 1024,
            "evidence must be compact"
        );
    }
}

/// Division exercises distinct software and native lowering paths.
#[test]
fn compares_fresh_exact_bytes_on_both_targets() {
    let bytes = wat::parse_str(
        r#"(module (func (export "run") (param i32 i32) (result i32)
        local.get 0 local.get 1 i32.div_u))"#,
    )
    .unwrap();
    let result = compare_app(&bytes, &[100, 3]);
    assert_eq!(result["status"], "match", "{result}");
    let detail = result["detail"].as_str().unwrap();
    assert!(detail.contains("Node") && detail.contains("base") && detail.contains("extended"));
    assert!(detail.contains("33"), "{detail}");
}
