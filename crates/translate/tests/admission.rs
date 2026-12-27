//! Wasm admission, resource ceilings, and the debug view of accepted code.

use c1_translate::{translate, translate_with_features};

/// Keep the NaN sign and payload visible instead of printing a generic `nan`.
#[test]
fn nan_debug_text_preserves_sign_and_payload() {
    let bytes = wat::parse_str(
        "(module (func f32.const -nan:0x12345 drop f64.const nan:0x123456789 drop))",
    )
    .unwrap();
    let i = translate(&bytes).unwrap();
    assert_eq!(i.wasm[0].text, "f32.const -nan:0x12345");
    assert_eq!(i.wasm[2].text, "f64.const nan:0x123456789");
}

/// Charge signature slots per function even when all functions share one type.
#[test]
fn repeated_large_signatures_have_an_amplification_limit() {
    let params = "i32 ".repeat(1000);
    let functions = "(func (type 0)) ".repeat(1001);
    let source = format!("(module (type (func (param {params}))) {functions})");
    let error = match translate(&wat::parse_str(source).unwrap()) {
        Ok(_) => panic!("oversized signatures must be rejected"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("signature slot limit"));
}

/// Show the memory index, byte offset, and byte alignment for scalar and atomic loads.
#[test]
fn debug_memory_immediates_and_atomic_wat_spelling() {
    let bytes = wat::parse_str("(module (memory 1 1 shared) (func i32.const 0 i32.atomic.load offset=8 drop i32.const 0 i32.load offset=17 align=1 drop))").unwrap();
    let i = translate(&bytes).unwrap();
    assert!(
        i.wasm
            .iter()
            .any(|o| o.text == "i32.atomic.load 0 offset=8 align=4")
    );
    assert!(
        i.wasm
            .iter()
            .any(|o| o.text == "i32.load 0 offset=17 align=1")
    );
}

/// Derive requirements from live lowering, not from dead operators or the target mask alone.
#[test]
fn target_feature_gate_checks_actual_emitted_words() {
    let bytes =
        wat::parse_str("(module (func (result i32) i32.const 4 i32.const 2 i32.div_s))").unwrap();
    assert_eq!(translate_with_features(&bytes, 0).unwrap().required, 0);
    assert_eq!(
        translate_with_features(&bytes, c1_isa::DIV)
            .unwrap()
            .required,
        c1_isa::DIV
    );
    assert!(
        translate_with_features(&bytes, 1 << 63)
            .unwrap_err()
            .to_string()
            .contains("unknown target features")
    );
    for (source, feature) in [
        (
            "(module (func (result f32) f32.const 1 f32.sqrt))",
            c1_isa::FP,
        ),
        (
            "(module (memory 1) (data \"a\") (func i32.const 0 i32.const 0 i32.const 1 memory.init 0))",
            c1_isa::BULK,
        ),
    ] {
        let bytes = wat::parse_str(source).unwrap();
        assert_eq!(
            translate_with_features(&bytes, feature).unwrap().required,
            feature
        );
        assert!(
            translate_with_features(&bytes, 0)
                .unwrap_err()
                .to_string()
                .contains(&format!("missing required mask {feature:#x}"))
        );
    }
    let dead = wat::parse_str(
        "(module (memory 1 1 shared) (data \"a\") (func unreachable
         f32.const 1 f32.sqrt drop i64.div_u drop memory.fill memory.copy memory.init 0))",
    )
    .unwrap();
    let image = translate_with_features(&dead, 0).unwrap();
    assert_eq!(image.required, 0);
    assert_eq!(image.functions.len(), 1);
}

/// Restrict scalar bulk lowering only when an actual source or destination is exposed.
#[test]
fn software_bulk_rejects_shared_and_exported_operands_but_native_still_accepts_them() {
    for source in [
        "(module (memory 1 1 shared) (func i32.const 0 i32.const 0 i32.const 1 memory.fill))",
        "(module (memory (export \"m\") 1) (func i32.const 0 i32.const 0 i32.const 1 memory.fill))",
        "(module (memory 1) (memory 1 1 shared) (func i32.const 0 i32.const 0 i32.const 1 memory.copy 0 1))",
        "(module (memory 1) (memory (export \"m\") 1) (func i32.const 0 i32.const 0 i32.const 1 memory.copy 1 0))",
    ] {
        let wasm = wat::parse_str(source).unwrap();
        assert_eq!(translate(&wasm).unwrap().required, c1_isa::BULK);
        assert!(
            translate_with_features(&wasm, 0)
                .unwrap_err()
                .to_string()
                .contains("requires a private"),
            "{source}"
        );
    }
    let wasm = wat::parse_str(
        "(module (memory 1) (memory (export \"unrelated\") 1) (func i32.const 0 i32.const 0 i32.const 1 memory.fill))",
    ).unwrap();
    assert_eq!(translate_with_features(&wasm, 0).unwrap().required, 0);
}

/// Reject unsupported resources and invalid types; probe every truncated prefix for panics.
#[test]
fn unsupported_and_malformed_modules_never_publish_images() {
    for source in [
        "(module (import \"env\" \"f\" (func)))",
        "(module (func (result v128) v128.const i32x4 0 0 0 0))",
        "(module (type (struct (field i32))))",
        "(module (memory 1) (data \"x\") (func data.drop 0))",
        "(module (memory 1 1 shared) (func i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32 drop))",
        "(module (table 1 externref) (func i32.const 0 return_call_indirect))",
        "(module (table 1 externref) (func i32.const 0 call_indirect))",
        "(module (import \"env\" \"table\" (table 1 funcref)) (func i32.const 0 call_indirect))",
        "(module (import \"env\" \"f\" (func $f)) (table 1 funcref) (elem (i32.const 0) func $f) (func i32.const 0 call_indirect))",
        "(module (memory 4097))",
        "(module (memory 0) (data (i32.const 0) \"x\"))",
    ] {
        assert!(
            translate(&wat::parse_str(source).unwrap()).is_err(),
            "accepted {source}"
        );
    }
    let bytes = wat::parse_str("(module (func (result i32) i32.const 1))").unwrap();
    for end in 0..bytes.len() {
        let _ = translate(&bytes[..end]);
    }
    assert!(translate(b"not wasm").is_err());
    assert!(
        translate(&wat::parse_str("(module (func (result i32) i64.const 1))").unwrap()).is_err()
    );
}

/// Keep the function name and structured branch text at offsets inside the original binary.
#[test]
fn debug_preserves_names_labels_and_erased_instructions() {
    let bytes = wat::parse_str(
        r#"(module (func $named (export "run") (result i32)
      block (result i32) i32.const 3 br 0 end))"#,
    )
    .unwrap();
    let i = translate(&bytes).unwrap();
    assert_eq!(i.functions[0].name, "named");
    assert!(i.wasm.iter().any(|o| o.text == "br 0"));
    assert!(i.wasm.iter().any(|o| o.text == "block (result i32)"));
    for o in &i.wasm {
        assert!(o.offset < bytes.len());
    }
}

/// Accept 250 sites with 1,000 candidate arms each, then reject the next site.
#[test]
fn indirect_dispatch_limits_total_arms_across_sites() {
    let targets = "(func (type $sig))".repeat(1000);
    let sites = "i32.const 0 call_indirect (type $sig) ";
    let module = |n| {
        wat::parse_str(format!(
            "(module (type $sig (func)) (table 1 funcref) {targets} (func (param i32) {}))",
            sites.repeat(n)
        ))
        .unwrap()
    };
    assert!(translate_with_features(&module(250), 0).is_ok());
    assert!(
        translate_with_features(&module(251), 0)
            .unwrap_err()
            .to_string()
            .contains("call_indirect dispatch arm limit exceeded")
    );
}
