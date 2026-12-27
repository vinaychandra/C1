//! Cross-checks native execution against Node's independent Wasm engine through [`c1_lab::verify`].
//! A deliberately altered native word shows that the comparison can reject a run.

use c1_lab::{Program, verify};

/// Checks that `verify` matches a normal result and distinguishes arithmetic, memory and explicit traps.
#[test]
fn reference_compares_native_results_and_trap_classes() {
    let mut failures = Vec::new();
    for body in [
        "i32.const 3 i32.const 4 i32.add",
        "i32.const 3 i32.const 0 i32.div_s",
        "i32.const 3 i32.const 0 i32.rem_u",
        "i32.const -2147483648 i32.const -1 i32.div_s",
        "f32.const nan i32.trunc_f32_s",
        "f64.const inf i32.trunc_f64_u",
        "i32.const 65534 i32.load",
        "unreachable",
    ] {
        let source = format!("(module (memory 1) (func (export \"run\") (result i32) {body}))");
        let p = Program::load("wat", &source, false, "run", &[]).unwrap();
        let result = verify(&p);
        if result["status"] != "match" {
            failures.push(format!("{body}: {result}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Checks that 32- and 64-bit division and remainder agree with Node with or without `DIV`.
#[test]
fn node_agrees_with_both_division_paths() {
    for (width, op, a, b) in [
        (32, "div_s", "-2147483648", "-1"),
        (32, "div_u", "4294967295", "3"),
        (32, "rem_s", "-2147483648", "-1"),
        (32, "rem_u", "7", "0"),
        (64, "div_s", "-9223372036854775808", "3"),
        (64, "div_u", "18446744073709551615", "9223372036854775808"),
        (64, "rem_s", "-19", "7"),
        (64, "rem_u", "18446744073709551615", "11"),
    ] {
        let wat = format!(
            r#"(module (func (export "run") (param i{width} i{width}) (result i{width})
                local.get 0 local.get 1 i{width}.{op}))"#
        );
        let mut p = Program::load("wat", &wat, false, "run", &[a.into(), b.into()]).unwrap();
        for features in [c1_isa::DIV, 0] {
            p.image = c1_translate::translate_with_features(&p.bytes, features).unwrap();
            assert_eq!(p.image.required, features);
            let check = verify(&p);
            assert_eq!(
                check["status"], "match",
                "{wat} features={features}: {check}"
            );
        }
    }
}

/// Changes only the C1 image so that an incorrect result must produce a mismatch.
#[test]
fn a_wrong_native_constant_is_detected() {
    let mut p = Program::load(
        "wat",
        "(module (func (export \"run\") (result i32) i32.const 1))",
        false,
        "run",
        &[],
    )
    .unwrap();
    p.image.words[0] = 0x04000002;
    assert_eq!(verify(&p)["status"], "mismatch");
}
