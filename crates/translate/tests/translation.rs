//! Small image-level checks for C1 encodings, resource manifests, and Wasm debug offsets.

use c1_translate::translate;

/// Check local and call words and keep large literals in aligned records outside executable code.
#[test]
fn scalar_locals_calls_and_large_constants() {
    let bytes = wat::parse_str(
        r#"(module
      (func $twice (param i32) (result i32) local.get 0 i32.const 2 i32.mul)
      (func (export "run") (result i64) (local i32 i64)
        i32.const 21 local.tee 0 call $twice drop
        i64.const 9223372036854775807 local.set 1 local.get 1))"#,
    )
    .unwrap();
    let image = translate(&bytes).unwrap();
    assert_eq!(image.functions[0].peak, 2);
    assert_eq!(image.functions[1].locals, 2);
    assert!(image.words.contains(&0x086c0000));
    assert!(image.words.contains(&0x18000000));
    assert!(image.words.contains(&0x3c000001));
    assert!(image.records.values().any(|x| *x == i64::MAX as u64));
    assert_eq!(image.required, 0);
    for &addr in image.records.keys() {
        assert_eq!(addr % 8, 0);
        assert!(addr >= image.words.len() as u64 * 4);
    }
}

/// Require FP and DIV for live arithmetic, but keep reinterpretation only in the Wasm debug view.
#[test]
fn scalar_feature_manifest_and_reinterpret_erasure() {
    let bytes = wat::parse_str("(module (func (result i32) f64.const 3.5 f64.sqrt i32.trunc_sat_f64_s i32.const 2 i32.div_s))").unwrap();
    let image = translate(&bytes).unwrap();
    assert_eq!(image.required, c1_isa::FP | c1_isa::DIV);
    assert!(image.words.contains(&0x099f0000));
    assert!(image.words.contains(&0x0a020000));
    let bytes =
        wat::parse_str("(module (func (result i32) f32.const -0 i32.reinterpret_f32))").unwrap();
    let image = translate(&bytes).unwrap();
    assert_eq!(image.required, 0);
    assert!(image.wasm.iter().any(|op| op.text == "i32.reinterpret_f32"));
    assert_eq!(image.words.len(), 2);
}

/// Pin the minimal constant-and-return image and resolve its debug offset into the original bytes.
#[test]
fn constant_function_has_native_words_and_absolute_debug_offsets() {
    let bytes =
        wat::parse_str("(module (func (export \"run\") (result i32) i32.const 42))").unwrap();
    let image = translate(&bytes).unwrap();
    assert_eq!(image.words, vec![0x0400002a, 0x16000001]);
    assert_eq!(image.functions[0].peak, 1);
    assert_eq!(image.exports["run"], 0);
    assert_eq!(image.origins.len(), image.words.len());
    assert_eq!(bytes[image.wasm[0].offset], 0x41);
    assert_eq!(image.wasm[0].text, "i32.const 42");
    assert_eq!(image.wasm[1].text, "end");
}
