//! Structured Wasm control tested by executing the emitted C1 words in an independent harness.

mod support;
use c1_translate::translate;

/// Move 70 results in three extended chunks without disturbing their order past 1,100 locals.
#[test]
fn wide_placement_is_chunked_and_extended_without_reordering() {
    let results = "i32 ".repeat(70);
    let constants = (0..70)
        .map(|n| format!("i32.const {n} "))
        .collect::<String>();
    let locals = "i64 ".repeat(1100);
    let source =
        format!("(module (func (export \"run\") (result {results}) (local {locals}) {constants}))");
    let image = translate(&wat::parse_str(&source).unwrap()).unwrap();
    assert_eq!(support::run(&image, &[]), (0..70).collect::<Vec<_>>());
    assert_eq!(image.functions[0].locals, 1100);
    assert_eq!(image.functions[0].peak, 70);
    assert_eq!(image.words.iter().filter(|w| **w >> 24 == 0x2e).count(), 3);
    assert!(image.words.contains(&0x17000046));
}

/// Feed the updated value into a loop back edge and preserve two results across a dead nested block.
#[test]
fn loop_carried_parameters_and_unreachable_nested_markers() {
    check(
        r#"(module (func (export "run") (param i32) (result i32) (local i32)
      local.get 0 loop $again (param i32) (result i32)
        local.tee 1 i32.const 1 i32.sub local.get 1 br_if $again
      end))"#,
        &[4],
        &[u32::MAX as u64],
    );
    check(
        r#"(module (func (export "run") (result i32 i32)
      block (result i32 i32) i32.const 999 i32.const 7 i32.const 8 br 1
        block unreachable end end))"#,
        &[],
        &[7, 8],
    );
}

/// Translate a WAT fixture and compare all returned slots in the independent interpreter.
fn check(wat: &str, args: &[u64], expected: &[u64]) {
    let image = translate(&wat::parse_str(wat).unwrap()).unwrap();
    assert_eq!(support::run(&image, args), expected);
}

/// Check zero-trip and repeated loops, cleanup on a taken branch, and the false-arm join value.
#[test]
fn loops_branch_cleanup_and_joins() {
    let source = r#"(module (func (export "run") (param i32) (result i32) (local i32)
      block $done loop $again
        local.get 0 i32.eqz br_if $done
        local.get 1 local.get 0 i32.add local.set 1
        local.get 0 i32.const 1 i32.sub local.set 0 br $again
      end end local.get 1))"#;
    check(source, &[5], &[15]);
    check(source, &[0], &[0]);
    check(
        r#"(module (func (export "run") (param i32) (result i32)
      block (result i32) i32.const 99 i32.const 42 local.get 0 br_if 0 drop drop i32.const 7 end))"#,
        &[1],
        &[42],
    );
    check(
        r#"(module (func (export "run") (param i32) (result i32)
      local.get 0 if (result i32) i32.const 10 else i32.const 20 end))"#,
        &[0],
        &[20],
    );
}

/// Distinguish indexed and default branch targets while keeping two results in order.
#[test]
fn multivalue_loop_parameters_br_table_and_returns() {
    let source = r#"(module (func (export "run") (param i32) (result i32 i32)
      block $outer (result i32 i32)
        block $inner (result i32 i32)
          i32.const 999 i32.const 11 i32.const 22 local.get 0 br_table $inner $outer
        end
        drop drop i32.const 33 i32.const 44
      end))"#;
    check(source, &[0], &[33, 44]);
    check(source, &[1], &[11, 22]);
    check(source, &[u32::MAX as u64], &[11, 22]);
    check(
        r#"(module (func (export "run") (result i32 i32)
      i32.const 2 i32.const 3 loop (param i32 i32) (result i32 i32) end))"#,
        &[],
        &[2, 3],
    );
}

/// Exercise recursive return values and require both a preflight and a tail-call word.
#[test]
fn recursion_and_tail_preflight() {
    check(
        r#"(module (func $fact (export "run") (param i32) (result i32)
      local.get 0 i32.eqz if (result i32) i32.const 1 else
        local.get 0 local.get 0 i32.const 1 i32.sub call $fact i32.mul end))"#,
        &[5],
        &[120],
    );
    let source = r#"(module (func $sum (param i32 i32) (result i32)
      local.get 0 i32.eqz if local.get 1 return end
      local.get 0 i32.const 1 i32.sub local.get 0 local.get 1 i32.add return_call $sum)
      (func (export "run") (param i32) (result i32) local.get 0 i32.const 0 return_call $sum))"#;
    check(source, &[10], &[55]);
    let image = translate(&wat::parse_str(source).unwrap()).unwrap();
    assert!(image.words.contains(&0x57000000));
    assert!(image.words.contains(&0x5a000000));
}
