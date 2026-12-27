//! Explicit command-line profiles keep the normal translator closed to imports and vectors.
use std::process::Command;

/// Run the shipped examples through the binary rather than calling a translator helper.
fn lab(args: &[&str], success: bool) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_c1-lab"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Use the same approved request with and without a runtime grant.
#[test]
fn checked_domain_launch() {
    let args = ["examples/domain.wat", "run", "$launch"];
    lab(&["run", args[0], args[1], args[2]], false);
    let run = |preset| {
        lab(
            &["run", "--system", preset, args[0], args[1], args[2]],
            true,
        )
    };
    assert!(run("denied").starts_with(r#"["0","1","0","1"]"#));
    assert!(run("domain").contains(r#"","0","0","1"]"#));
    assert!(
        lab(
            &["disasm", "--system", "domain", args[0], args[1], args[2]],
            true
        )
        .contains("E0300001")
    );
}

/// The ordinary caller can only bind the provider chosen by the invoker.
#[test]
fn link_provider_by_name() {
    lab(&["run", "examples/import.wat", "run", "6"], false);
    let run = |name, ok| {
        lab(
            &[
                "run",
                "--link",
                name,
                "examples/provider.wat",
                "examples/import.wat",
                "run",
                "6",
            ],
            ok,
        )
    };
    run("wrong", false);
    assert!(run("arithmetic", true).starts_with(r#"["13"]"#));
}

/// Relaxed vectors cannot silently change the default C1 profile.
#[test]
fn vectors_require_an_experiment() {
    lab(&["run", "examples/relaxed.wat", "run", "9", "7"], false);
    let result = lab(
        &["run", "--relaxed", "examples/relaxed.wat", "run", "9", "7"],
        true,
    );
    assert!(result.starts_with(r#"["9","7"]"#));
}

/// Verify the Rust ABI and its zero sentinel using the actual sandbox compiler.
#[cfg(target_os = "macos")]
#[test]
fn rust_import_lowers_to_a_real_request() {
    let run = |mode, preset| {
        lab(
            &[
                mode,
                "--system",
                preset,
                "examples/domain.rs",
                "run",
                "$launch",
            ],
            true,
        )
    };
    assert!(run("disasm", "domain").contains("E0300001"));
    assert!(run("run", "denied").starts_with(r#"["0"]"#));
    assert!(!run("run", "domain").starts_with(r#"["0"]"#));
}
