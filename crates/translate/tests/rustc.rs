//! End-to-end lowering of actual rustc Wasm, independent of hand-written WAT fixtures.

mod support;

/// Require a loop and a native call at both optimization levels, with distinct zero-input behavior.
#[test]
fn actual_rustc_no_std_debug_and_optimized_loops() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for opt in [0, 1] {
        let out = root
            .join("target")
            .join(format!("rustc-{}-{opt}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let wasm = out.join("loops.wasm");
        let result = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--target=wasm32-unknown-unknown",
                "--crate-type=cdylib",
                "-Cpanic=abort",
                "-Cdebuginfo=2",
                &format!("-Copt-level={opt}"),
            ])
            .arg(root.join("tests/fixtures/loops.rs"))
            .arg("-o")
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let image = c1_translate::translate(&std::fs::read(&wasm).unwrap()).unwrap();
        assert!(image.functions.len() >= 2);
        assert!(image.words.iter().any(|w| w >> 24 == 0x18));
        assert!(image.wasm.iter().any(|o| o.text.starts_with("loop")));
        assert_eq!(support::run(&image, &[5]), [30]);
        assert_eq!(support::run(&image, &[0]), [7]);
        std::fs::remove_dir_all(&out).unwrap();
    }
}
