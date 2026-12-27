//! Base-profile indirect dispatch: table lookups, structural type checks, and call-frame sizing.

use c1_cpu::{Config, Cpu};
use c1_isa::{Fault, Image, validate_word};
use c1_translate::translate_with_features;

/// A second table with null, structurally matching, and incompatible slots in that order.
const MODULE: &str = r#"(module
    (type $actual (func (param i32 i64) (result i64 i32)))
    (type $expected (func (param i32 i64) (result i64 i32)))
    (type $wrong (func (param i64 i32) (result i64 i32)))
    (table 1 funcref)
    (table $dispatch 3 funcref)
    (func $target (type $actual) local.get 1 local.get 0)
    (func $wrong_target (type $wrong) unreachable)
    (elem (table $dispatch) (i32.const 1) func $target $wrong_target)
    (func (export "run") (param i32) (result i32 i64 i32)
      i32.const 42 i32.const 19 i64.const -7 local.get 0
      call_indirect $dispatch (type $expected)))"#;

/// Compile a fixture, requiring only base words and one origin slot per word.
fn image(source: &str) -> Image {
    let image = translate_with_features(&wat::parse_str(source).unwrap(), 0).unwrap();
    assert_eq!(image.required, 0);
    assert!(image.words.iter().all(|&word| validate_word(word, 0)));
    assert_eq!(image.words.len(), image.origins.len());
    image
}

/// Use the default CPU limits but disable every optional extension.
fn base_config() -> Config {
    Config {
        features: 0,
        ..Config::default()
    }
}

/// Collect all result slots or the first dispatch fault within a fixed step budget.
fn run(cpu: &mut Cpu<'_>) -> Result<Vec<u64>, Fault> {
    for _ in 0..1000 {
        cpu.step()?;
        if let Some(results) = &cpu.result {
            return Ok(results.clone());
        }
    }
    panic!("dispatch did not finish");
}

/// Accept equal signatures with distinct type indices and keep one table read attributed to the call.
#[test]
fn indirect_call_uses_structural_signature_and_preserves_prefix_and_results() {
    let image = image(MODULE);
    let mut cpu = Cpu::with_config(&image, "run", &[1], base_config()).unwrap();
    assert_eq!(run(&mut cpu).unwrap(), [42, (-7i64) as u64, 19]);
    let origin = image
        .wasm
        .iter()
        .position(|op| op.text == "call_indirect table=1 type=1")
        .unwrap();
    assert_eq!(
        image
            .words
            .iter()
            .zip(&image.origins)
            .filter(|&(&word, &source)| word >> 24 == 0x28 && source == Some(origin))
            .count(),
        1
    );
}

/// Distinguish null, type mismatch, and bounds faults while retaining the index, table, and origin.
#[test]
fn indirect_faults_identify_the_attempted_element_and_local_table() {
    let image = image(MODULE);
    for (index, cause) in [(0, 0x41), (2, 0x42), (3, 0x40), (u32::MAX, 0x40)] {
        let mut cpu = Cpu::with_config(&image, "run", &[u64::from(index)], base_config()).unwrap();
        let fault = run(&mut cpu).unwrap_err();
        assert_eq!(
            (fault.cause, fault.info0, fault.info1),
            (cause, u64::from(index), 1)
        );
        let source = image.origins[(fault.pc / 4) as usize].unwrap();
        assert_eq!(image.wasm[source].text, "call_indirect table=1 type=1");
    }
}

/// Match the observed root stack peak exactly and reject entry with one slot fewer.
#[test]
fn exact_peak_accounts_for_dispatch_scratch_and_rejects_one_slot_less() {
    let image = image(MODULE);
    let root = &image.functions[image.exports["run"]];
    assert_eq!((root.locals, root.peak), (1, 6));
    let slots = root.sig.params.len() + root.locals as usize + root.peak as usize;
    let config = |slots: usize| Config {
        operand_bytes: slots * 8,
        ..base_config()
    };
    assert!(Cpu::with_config(&image, "run", &[1], config(slots - 1)).is_err());
    let mut cpu = Cpu::with_config(&image, "run", &[1], config(slots)).unwrap();
    let mut observed = 0;
    for _ in 0..1000 {
        cpu.step().unwrap();
        if cpu.depth == 0 {
            observed = observed.max(cpu.stack.len());
        }
        if cpu.result.is_some() {
            break;
        }
    }
    assert!(cpu.result.is_some());
    assert_eq!(observed, slots);
}

/// With no compatible target, trap before producing results and omit those slots from the peak.
#[test]
fn statically_empty_dispatch_bucket_never_reaches_the_result_stack() {
    let image = image(
        r#"(module
        (type $absent (func (result i32 i32 i32 i32)))
        (table 1 funcref)
        (func $wrong unreachable)
        (elem (i32.const 0) func $wrong)
        (func (export "run") i32.const 0 call_indirect (type $absent)
          drop drop drop drop))"#,
    );
    let root = &image.functions[image.exports["run"]];
    assert_eq!((root.locals, root.peak), (1, 2));
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[],
        Config {
            operand_bytes: 3 * 8,
            ..base_config()
        },
    )
    .unwrap();
    assert_eq!(run(&mut cpu).unwrap_err().cause, 0x42);
}

/// Observe a `table.set` between two identical calls and attribute each lookup to its own offset.
#[test]
fn dispatch_reloads_mutated_entries_on_each_site_and_keeps_origins_separate() {
    let image = image(
        r#"(module
        (type $sig (func (result i32)))
        (table 1 funcref)
        (func $first (type $sig) i32.const 3)
        (func $second (type $sig) i32.const 7)
        (elem (i32.const 0) func $first)
        (elem declare func $second)
        (func (export "run") (result i32 i32)
          i32.const 0 call_indirect (type $sig)
          i32.const 0 ref.func $second table.set 0
          i32.const 0 call_indirect (type $sig)))"#,
    );
    let mut cpu = Cpu::with_config(&image, "run", &[], base_config()).unwrap();
    let mut reads = Vec::new();
    for _ in 0..1000 {
        let pc = (cpu.pc / 4) as usize;
        if image.words[pc] >> 24 == 0x28 {
            let source = image.origins[pc].unwrap();
            assert_eq!(image.wasm[source].text, "call_indirect table=0 type=0");
            reads.push(source);
        }
        cpu.step().unwrap();
        if cpu.result.is_some() {
            break;
        }
    }
    assert_eq!(cpu.result.unwrap(), [3, 7]);
    assert_eq!(reads.len(), 2);
    assert!(image.wasm[reads[0]].offset < image.wasm[reads[1]].offset);
    for (pc, &word) in image.words.iter().enumerate() {
        if matches!(word >> 24, 0x18 | 0x1f) {
            assert!(reads.contains(&image.origins[pc].unwrap()));
        }
    }
}

/// Fault on index `2^32` in a wide table rather than truncating it to the valid index zero.
#[test]
fn wide_table_fault_preserves_full_index() {
    let image = image(
        r#"(module (type $sig (func (result i64)))
        (table i64 1 funcref)
        (func $target (type $sig) i64.const 99)
        (elem (i64.const 0) func $target)
        (func (export "run") (param i64) (result i64)
          local.get 0 call_indirect (type $sig)))"#,
    );
    let mut cpu = Cpu::with_config(&image, "run", &[0], base_config()).unwrap();
    assert_eq!(run(&mut cpu).unwrap(), [99]);
    let index = 1u64 << 32;
    let mut cpu = Cpu::with_config(&image, "run", &[index], base_config()).unwrap();
    let fault = run(&mut cpu).unwrap_err();
    assert_eq!((fault.cause, fault.info0, fault.info1), (0x40, index, 0));
}
