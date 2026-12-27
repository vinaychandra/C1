//! Data from [`c1_lab::Program::listing`] consumed by the debugger's Wasm and C1 panes.
//! Checks display names, shared help indices and metadata for words without Wasm origins.

use c1_lab::Program;
use serde_json::Value;

/// Loads the same bytes both ways to check that demangling is enabled only for Rust input.
#[test]
fn rust_private_calls_show_readable_names_without_changing_wat() {
    let wasm =
        wat::parse_str(r#"(module (func $_RNvCsR15Y1JLzhZ_7snippet6double (export "run")))"#)
            .unwrap();
    let literal = Program::from_bytes(wasm.clone(), false, "run", &[]).unwrap();
    assert_eq!(
        literal.image.functions[0].name,
        "_RNvCsR15Y1JLzhZ_7snippet6double"
    );
    let rust = Program::from_bytes(wasm, true, "run", &[]).unwrap();
    assert_eq!(rust.image.functions[0].name, "snippet::double");
}

/// Checks that duplicate rows reuse help and that synthetic setup has no Wasm input count.
#[test]
fn documentation_covers_erased_ops_and_synthetic_words_and_is_shared() {
    let program = Program::load(
        "wat",
        r#"(module
            (func $twice (param i32) (result i32) local.get 0 local.get 0 i32.add)
            (func (export "run") (result i32) (local i32)
                block i32.const 21 local.set 0 end local.get 0 call $twice))"#,
        false,
        "run",
        &[],
    )
    .unwrap();
    let listing = program.listing("fixture", Value::Null);
    let docs = listing["docs"].as_array().expect("instruction reference");
    for pane in ["wasm", "isa"] {
        let rows = listing[pane].as_array().unwrap();
        for row in rows {
            let index = row["doc"].as_u64().unwrap_or_else(|| panic!("{row}"));
            let doc = &docs[index as usize];
            for field in ["summary", "stack"] {
                assert!(!doc[field].as_str().unwrap().is_empty(), "{pane}: {row}");
            }
        }
        assert_eq!(rows[0]["doc"], rows[1]["doc"]);
    }
    let setup = listing["isa"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["op"].is_null())
        .unwrap();
    assert_eq!(setup["function"], 1);
    assert!(setup["inputs"].is_null());
    assert_eq!(listing["isa"][2]["inputs"], 2);
    assert_eq!(listing["functions"][0]["name"], "twice");
}
