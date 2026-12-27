//! Real-Cpu coverage for bounded growth and private scalar table bulk helpers.
use c1_cpu::{Config, Cpu};
use c1_translate::translate_with_features;

/// Execute native instructions until completion or a precise synchronous fault.
fn run(cpu: &mut Cpu<'_>) -> Result<Vec<u64>, c1_isa::Fault> {
    for _ in 0..100_000 {
        cpu.step()?;
        if let Some(result) = &cpu.result {
            return Ok(result.clone());
        }
    }
    panic!("table operation did not terminate");
}

/// Read table entries through real native TABLE.GET, including after a range trap.
fn entries(cpu: &mut Cpu<'_>, table: u32, count: usize) -> Vec<u64> {
    cpu.result = None;
    (0..count)
        .map(|i| {
            cpu.stack.push(i as u64);
            cpu.step_word(0x28000000 | table).unwrap();
            cpu.stack.pop().unwrap()
        })
        .collect()
}

/// Fill preserves opaque references, guards and the caller's live operand prefix.
#[test]
fn fill_private_tables() {
    for (width, table) in [("i32", ""), ("i64", "i64")] {
        for reference in ["funcref", "externref"] {
            let wasm = wat::parse_str(format!(
                r#"(module
              (table 1 funcref) (table $t {table} 5 {reference})
              (func (export "run") (param {width} {reference} {width}) (result i64)
                i64.const 77 local.get 0 local.get 1 local.get 2 table.fill $t))"#
            ))
            .unwrap();
            let image = translate_with_features(&wasm, 0).unwrap();
            let mut cpu = Cpu::with_config(
                &image,
                "run",
                &[1, 0xfedcba9876543210, 3],
                Config {
                    features: 0,
                    ..Config::default()
                },
            )
            .unwrap();
            assert_eq!(run(&mut cpu).unwrap(), [77]);
            assert_eq!(
                entries(&mut cpu, 1, 5),
                [
                    0,
                    0xfedcba9876543210,
                    0xfedcba9876543210,
                    0xfedcba9876543210,
                    0
                ]
            );
        }
    }
}

/// Range errors trap before stores; empty ranges accept exactly one-past-end.
#[test]
fn fill_preflight_and_empty_ranges() {
    for (width, table) in [("i32", ""), ("i64", "i64")] {
        let wasm = wat::parse_str(format!(
            r#"(module
          (table 1 funcref) (table $t {table} 5 externref)
          (func (export "run") (param {width} {width})
            local.get 0 ref.null extern local.get 1 table.fill $t))"#
        ))
        .unwrap();
        let image = translate_with_features(&wasm, 0).unwrap();
        for (start, len, valid) in [
            (0, 0, true),
            (5, 0, true),
            (6, 0, false),
            (4, 2, false),
            (u64::MAX, 1, false),
            (1, u64::MAX, false),
        ] {
            let mut cpu = Cpu::new(&image, "run", &[start, len]).unwrap();
            for i in 0..5 {
                cpu.stack.extend([i, 17]);
                cpu.step_word(0x29000001).unwrap();
            }
            // Native fixture writes advance PC; restart at the translated export.
            cpu.pc = image.functions[image.exports["run"]].entry;
            let result = run(&mut cpu);
            if valid {
                result.unwrap();
            } else {
                let fault = result.unwrap_err();
                let normalized = if width == "i32" {
                    start as u32 as u64
                } else {
                    start
                };
                assert_eq!(
                    (fault.cause, fault.info0, fault.info1),
                    (0x40, normalized, 1)
                );
                let origin = image.origins[(fault.pc / 4) as usize].unwrap();
                assert!(image.wasm[origin].text.starts_with("table.fill"));
            }
            assert_eq!(entries(&mut cpu, 1, 5), [17; 5]);
        }
    }
}

/// Aliasing admission refuses table bulk instead of exposing intermediate stores.
#[test]
fn fill_requires_private_backing() {
    let source = r#"(module (table $t 3 externref)
      (func (export "run") i32.const 0 ref.null extern i32.const 3 table.fill $t))"#;
    let image = translate_with_features(&wat::parse_str(source).unwrap(), 0).unwrap();
    assert!(image.requires_owned_table);
    let bindings = c1_cpu::SharedBindings::from_image(&image).unwrap();
    let mut cpu = Cpu::new(&image, "run", &[]).unwrap();
    assert!(cpu.attach_shared_resources(bindings).is_err());
    let exported = source.replace("(table $t 3", "(table $t (export \"t\") 3");
    let error = translate_with_features(&wat::parse_str(exported).unwrap(), 0).unwrap_err();
    assert!(error.to_string().contains("private"), "{error}");
}

/// Copy uses memmove ordering for left, right and identical overlapping ranges.
#[test]
fn copy_private_tables_memmove() {
    for (width, table) in [("i32", ""), ("i64", "i64")] {
        let wasm = wat::parse_str(format!(
            r#"(module (table $t {table} 6 externref)
          (func (export "run") (param {width} {width} {width}) (result i64)
            i64.const 77 local.get 0 local.get 1 local.get 2 table.copy $t $t))"#
        ))
        .unwrap();
        let image = translate_with_features(&wasm, 0).unwrap();
        for (dst, src, expected) in [
            (2, 0, [1, 2, 1, 2, 3, 4]),
            (0, 2, [3, 4, 5, 6, 5, 6]),
            (1, 1, [1, 2, 3, 4, 5, 6]),
        ] {
            let mut cpu = Cpu::new(&image, "run", &[dst, src, 4]).unwrap();
            for i in 0..6 {
                cpu.stack.extend([i, i + 1]);
                cpu.step_word(0x29000000).unwrap();
            }
            cpu.pc = image.functions[image.exports["run"]].entry;
            assert_eq!(run(&mut cpu).unwrap(), [77]);
            assert_eq!(entries(&mut cpu, 0, 6), expected);
        }
    }
}

/// Cross-table copies use each table's width and the narrower length type.
#[test]
fn copy_distinct_tables_widths_and_preflight() {
    for (dst_ty, dst_width) in [("i32", ""), ("i64", "i64")] {
        for (src_ty, src_width) in [("i32", ""), ("i64", "i64")] {
            let len_ty = if dst_ty == "i32" || src_ty == "i32" {
                "i32"
            } else {
                "i64"
            };
            let wasm = wat::parse_str(format!(
                r#"(module
              (table $dst {dst_width} 6 externref) (table $src {src_width} 6 externref)
              (func (export "run") (param {dst_ty} {src_ty} {len_ty})
                local.get 0 local.get 1 local.get 2 table.copy $dst $src))"#
            ))
            .unwrap();
            let image = translate_with_features(&wasm, 0).unwrap();
            for (dst, src, len, fault_table) in [
                (1, 2, 3, None),
                (6, 6, 0, None),
                (5, 4, 2, Some(0)),
                (4, 5, 2, Some(1)),
                (7, 7, 0, Some(1)),
                (7, 6, 0, Some(0)),
                (0, 0, u64::MAX, Some(1)),
            ] {
                let mut cpu = Cpu::new(&image, "run", &[dst, src, len]).unwrap();
                for i in 0..6 {
                    cpu.stack.extend([i, 100 + i]);
                    cpu.step_word(0x29000001).unwrap();
                }
                cpu.pc = image.functions[image.exports["run"]].entry;
                let result = run(&mut cpu);
                if let Some(table) = fault_table {
                    let fault = result.unwrap_err();
                    assert_eq!(
                        (fault.cause, fault.info0, fault.info1),
                        (0x40, if table == 0 { dst } else { src }, table)
                    );
                    assert_eq!(entries(&mut cpu, 0, 6), [0; 6]);
                } else {
                    result.unwrap();
                    assert_eq!(
                        entries(&mut cpu, 0, 6),
                        if len == 0 {
                            vec![0; 6]
                        } else {
                            vec![0, 102, 103, 104, 0, 0]
                        }
                    );
                }
                assert_eq!(entries(&mut cpu, 1, 6), [100, 101, 102, 103, 104, 105]);
            }
        }
    }
}

/// Both source and destination exports disqualify copy; dead operations emit no helper.
#[test]
fn copy_admission_and_dead_code() {
    for exported in ["dst", "src"] {
        let source = format!(
            r#"(module (table $dst 1 funcref) (table $src 1 funcref)
          (export "table" (table ${exported}))
          (func (export "run") i32.const 0 i32.const 0 i32.const 1 table.copy $dst $src))"#
        );
        let wasm = wat::parse_str(&source).unwrap();
        assert!(
            translate_with_features(&wasm, 0)
                .unwrap_err()
                .to_string()
                .contains("private")
        );
        let dead = source.replace(
            "i32.const 0 i32.const 0",
            "unreachable i32.const 0 i32.const 0",
        );
        let image = translate_with_features(&wat::parse_str(dead).unwrap(), 0).unwrap();
        assert!(!image.requires_owned_table);
        assert_eq!(image.functions.len(), 1);
    }
}

/// Fill can install a real function reference for sealed indirect dispatch.
#[test]
fn fill_function_reference_and_null() {
    let wasm = wat::parse_str(
        r#"(module
      (type $sig (func (result i32))) (table $t 3 funcref)
      (func $value (type $sig) i32.const 123) (elem declare func $value)
      (func (export "run") (result i32)
        i32.const 0 ref.func $value i32.const 3 table.fill $t
        i32.const 0 ref.null func i32.const 1 table.fill $t
        i32.const 2 call_indirect (type $sig)))"#,
    )
    .unwrap();
    let image = translate_with_features(&wasm, 0).unwrap();
    let mut cpu = Cpu::new(&image, "run", &[]).unwrap();
    assert_eq!(run(&mut cpu).unwrap(), [123]);
    assert_eq!(entries(&mut cpu, 0, 3), [0, 1, 1]);
}

/// Empty tables permit only zero-length fill/copy starting at zero.
#[test]
fn empty_tables_and_narrow_operand_normalization() {
    let wasm = wat::parse_str(
        r#"(module (table 0 externref)
      (func (export "run") (param i32 i32)
        local.get 0 ref.null extern local.get 1 table.fill
        local.get 0 local.get 0 local.get 1 table.copy))"#,
    )
    .unwrap();
    let image = translate_with_features(&wasm, 0).unwrap();
    let mut cpu = Cpu::new(&image, "run", &[1 << 32, 1 << 32]).unwrap();
    run(&mut cpu).unwrap();
}

/// Refusal does not change existing function entries or require private table backing.
#[test]
fn grow_preserves_function_entries_and_normalizes_delta() {
    let wasm = wat::parse_str(
        r#"(module
      (table $t (export "t") 2 9 funcref)
      (func $value) (elem (i32.const 0) func $value)
      (func (export "run") (param i32) (result i32 i32)
        ref.null func local.get 0 table.grow $t table.size $t))"#,
    )
    .unwrap();
    let image = translate_with_features(&wasm, 0).unwrap();
    assert!(!image.requires_owned_table);
    for (delta, expected) in [(1 << 32, 2), (1, u32::MAX as u64)] {
        let shared = c1_cpu::SharedBindings::from_image(&image).unwrap();
        let mut cpu = Cpu::new(&image, "run", &[delta]).unwrap();
        cpu.attach_shared_resources(shared).unwrap();
        assert_eq!(run(&mut cpu).unwrap(), [expected, 2]);
        assert_eq!(entries(&mut cpu, 0, 2), [1, 0]);
    }
}

/// Growth consumes the initializer and reports either current size or bounded refusal.
#[test]
fn grow_is_bounded_and_width_correct() {
    for (width, table, failure) in [("i32", "", u32::MAX as u64), ("i64", "i64", u64::MAX)] {
        let wasm = wat::parse_str(format!(
            r#"(module
          (table 1 funcref) (table $t {table} 3 8 externref)
          (func (export "run") (param externref {width}) (result i64 {width} {width})
            i64.const 77 local.get 0 local.get 1 table.grow $t table.size $t))"#
        ))
        .unwrap();
        let image = translate_with_features(&wasm, 0).unwrap();
        for (delta, expected) in [(0, 3), (1, failure), (u64::MAX, failure)] {
            let mut cpu = Cpu::with_config(
                &image,
                "run",
                &[0x123456789, delta],
                Config {
                    features: 0,
                    ..Config::default()
                },
            )
            .unwrap();
            assert_eq!(run(&mut cpu).unwrap(), [77, expected, 3]);
        }
    }
}
