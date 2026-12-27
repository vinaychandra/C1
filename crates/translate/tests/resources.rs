//! C1 encodings and image descriptors for Wasm memories, globals, tables, and atomics.

use c1_isa::{BULK, Image};
use c1_translate::translate;

/// Use the same operation-and-width variant for compact atomics and extended offset records.
#[test]
fn every_atomic_operation_and_shape_has_c1_variant_order() {
    for (operation, name) in [
        "load", "store", "add", "sub", "and", "or", "xor", "xchg", "cmpxchg",
    ]
    .iter()
    .enumerate()
    {
        for (shape, (ty, width)) in [
            ("i32", "8"),
            ("i32", "16"),
            ("i32", ""),
            ("i64", "8"),
            ("i64", "16"),
            ("i64", "32"),
            ("i64", ""),
        ]
        .iter()
        .enumerate()
        {
            let unsigned = if width.is_empty() || operation == 1 {
                ""
            } else {
                "_u"
            };
            let mnemonic = if operation < 2 {
                format!("{ty}.atomic.{name}{width}{unsigned}")
            } else {
                format!("{ty}.atomic.rmw{width}.{name}{unsigned}")
            };
            let inputs = if operation == 0 {
                String::new()
            } else if operation == 8 {
                format!("{ty}.const 1 {ty}.const 2")
            } else {
                format!("{ty}.const 1")
            };
            let drop = if operation == 1 { "" } else { "drop" };
            for offset in [0, 65536] {
                let source = format!(
                    "(module (memory 2 2 shared) (func i32.const 0 {inputs} {mnemonic} offset={offset} {drop}))"
                );
                let i = image(&source);
                let variant = (operation * 7 + shape) as u32;
                if offset == 0 {
                    assert!(i.words.contains(&((0x80 + variant) << 24)), "{mnemonic}");
                } else {
                    let pc = i.words.iter().position(|w| w >> 24 == 0xbf).unwrap();
                    let displacement = ((i.words[pc] << 8) as i32 >> 8) as i64;
                    let address = (((pc as i64 * 4) & !7) + displacement * 8) as u64;
                    assert_eq!(i.records[&address], 65536);
                    assert_eq!(i.records[&(address + 8)], (variant as u64) << 32);
                }
            }
        }
    }
}

/// Translate WAT and validate every emitted word against the image's declared features.
fn image(source: &str) -> Image {
    let image = translate(&wat::parse_str(source).unwrap()).unwrap();
    assert!(
        image
            .words
            .iter()
            .all(|w| c1_isa::validate_word(*w, image.required))
    );
    image
}

/// Put active data in the memory initializer and preserve offsets beyond 32 bits in records.
#[test]
fn globals_active_data_and_memory_encoding() {
    let i = image(
        r#"(module (memory 1) (global $g (mut i32) (i32.const -1)) (global i64 (i64.const 42))
      (data (i32.const 8) "abc")
      (func (export "run") (result i32) global.get $g global.set $g i32.const 8 i32.load8_u offset=2))"#,
    );
    assert_eq!(i.globals, [u32::MAX as u64, 42]);
    assert_eq!(i.memories[0].data, [(8, b"abc".to_vec())]);
    assert!(i.words.contains(&0x24000000));
    assert!(i.words.contains(&0x25000000));
    assert!(i.words.contains(&0x45000002));
    assert!(i.data_segments[0].is_empty());
    let i = image(
        "(module (memory i64 1) (func (param i64) (result i64) local.get 0 i64.load offset=4294967296))",
    );
    assert!(i.memories[0].wide);
    assert!(i.words.iter().any(|w| w >> 24 == 0x61));
    assert!(i.records.values().any(|v| *v == 4294967296));
}

/// Keep passive segment bytes for native init and emit the expected bulk, atomic, and fence words.
#[test]
fn bulk_and_atomic_variants() {
    let i = image(
        r#"(module (memory 1 2 shared) (data "abc")
      (func (param i32 i32 i32)
        local.get 0 local.get 1 local.get 2 memory.fill
        local.get 0 local.get 1 local.get 2 memory.copy
        local.get 0 local.get 1 local.get 2 memory.init 0
        local.get 0 i32.atomic.load drop
        local.get 0 local.get 1 i64.extend_i32_u i64.atomic.rmw8.add_u drop
        local.get 0 local.get 1 local.get 2 i32.atomic.rmw.cmpxchg drop atomic.fence))"#,
    );
    assert_eq!(i.required, BULK);
    for op in [0xc1, 0xc2, 0xc3, 0x82, 0x91, 0xba, 0xc0] {
        assert!(i.words.iter().any(|w| w >> 24 == op), "missing {op:x}");
    }
    assert_eq!(i.data_segments, [b"abc".to_vec()]);
}

/// Preserve the start index and biased function reference, and lower zero growth to a size query.
#[test]
fn tables_start_and_growth_fallback() {
    let i = image(
        r#"(module (memory 1) (table 2 funcref) (func $init) (start $init) (elem (i32.const 1) $init)
      (func (export "run") (result i32) i32.const 0 memory.grow))"#,
    );
    assert_eq!(i.start, Some(0));
    assert_eq!(i.tables[0].elements, [(1, vec![1])]);
    assert!(i.words.contains(&0x2b000000));
}
