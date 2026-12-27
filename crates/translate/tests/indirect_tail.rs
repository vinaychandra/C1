//! Real-CPU checks for sealed table dispatch followed by frame-reusing tail entry.

use c1_cpu::{Config, Cpu, SharedBindings};
use c1_isa::{Fault, Image, validate_word};
use c1_translate::translate_with_features;

/// Chunked overlapping placement and extended frame offsets preserve every argument.
#[test]
fn large_argument_placement_preserves_order() {
    for locals in [0, 1100] {
        let types = "i64 ".repeat(40);
        let arguments = (0..40)
            .map(|i| format!("i64.const {i} "))
            .collect::<String>();
        let results = (0..40)
            .map(|i| format!("local.get {i} "))
            .collect::<String>();
        let local_types = "i64 ".repeat(locals);
        let source = format!(
            r#"(module
          (type $sig (func (param {types}) (result {types})))
          (table 1 funcref)
          (func $target (type $sig) {results})
          (elem (i32.const 0) func $target)
          (func (export "run") (result {types}) (local {local_types})
            {arguments} i32.const 0 return_call_indirect (type $sig)))"#
        );
        let image = image(&source);
        let mut cpu = Cpu::with_config(&image, "run", &[], config()).unwrap();
        assert_eq!(run(&mut cpu).unwrap(), (0..40).collect::<Vec<u64>>());
        if locals != 0 {
            assert!(image.words.iter().any(|w| w >> 24 == 0x2e));
        }
    }
}

/// An ordinary caller retains its prefix and return PC while its callee tail-dispatches.
#[test]
fn tail_dispatch_preserves_enclosing_ordinary_frame() {
    let image = image(
        r#"(module
      (type $sig (func (param i32) (result i32))) (table 1 funcref)
      (func $target (type $sig) local.get 0 i32.const 1 i32.add)
      (elem (i32.const 0) func $target)
      (func $trampoline (param i32) (result i32) (local i64)
        i64.const 888 local.set 1
        i64.const 999 local.get 0 i32.const 0 return_call_indirect (type $sig))
      (func (export "run") (result i32 i32)
        i32.const 55 i32.const 19 call $trampoline i32.const 3 i32.add))"#,
    );
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[],
        Config {
            control_bytes: 24,
            ..config()
        },
    )
    .unwrap();
    let mut maximum_depth = 0;
    for _ in 0..1000 {
        cpu.step().unwrap();
        maximum_depth = maximum_depth.max(cpu.depth);
        if cpu.result.is_some() {
            break;
        }
    }
    assert_eq!(maximum_depth, 1);
    assert_eq!(cpu.result.unwrap(), [55, 23]);
}

/// Keep the dispatch in table one and distinguish structural from nominal types.
const MODULE: &str = r#"(module
    (type $actual (func (param i32 i64) (result i64 i32)))
    (type $expected (func (param i32 i64) (result i64 i32)))
    (type $wrong (func (param i64 i32) (result i64 i32)))
    (table 1 funcref)
    (table $dispatch 3 funcref)
    (func $target (type $actual) local.get 1 local.get 0)
    (func $wrong_target (type $wrong) unreachable)
    (elem (table $dispatch) (i32.const 1) func $target $wrong_target)
    (func (export "run") (param i32) (result i64 i32) (local i64)
      i64.const 999 local.set 1
      i32.const 42 i32.const 19 i64.const -7 local.get 0
      return_call_indirect $dispatch (type $expected)))"#;

/// Compile using base instructions and require complete source attribution.
fn image(source: &str) -> Image {
    let image = translate_with_features(&wat::parse_str(source).unwrap(), 0).unwrap();
    assert_eq!(image.required, 0);
    assert!(image.words.iter().all(|&word| validate_word(word, 0)));
    assert_eq!(image.words.len(), image.origins.len());
    image
}

/// Disable extensions and allow no private frame growth beyond root execution.
fn config() -> Config {
    Config {
        features: 0,
        control_bytes: 0,
        ..Config::default()
    }
}

/// Execute until results or a precise fault, checking tail dispatch never pushes a frame.
fn run(cpu: &mut Cpu<'_>) -> Result<Vec<u64>, Fault> {
    for _ in 0..100_000 {
        cpu.step()?;
        assert_eq!(cpu.depth, 0);
        if let Some(results) = &cpu.result {
            return Ok(results.clone());
        }
    }
    panic!("tail dispatch did not finish");
}

/// Remove dead prefix and locals, retain argument order, and reuse the root return frame.
#[test]
fn structural_dispatch_reuses_frame_and_discards_prefix() {
    let image = image(MODULE);
    let mut cpu = Cpu::with_config(&image, "run", &[1], config()).unwrap();
    assert_eq!(run(&mut cpu).unwrap(), [(-7i64) as u64, 19]);
    assert!(image.words.iter().any(|w| w >> 24 == 0x57));
    assert!(image.words.iter().any(|w| w >> 24 == 0x5a));
}

/// Preserve narrow index normalization, table identity and source on all dispatch traps.
#[test]
fn traps_keep_index_table_and_origin() {
    let image = image(MODULE);
    for (index, cause) in [(0, 0x41), (2, 0x42), (3, 0x40), (u32::MAX as u64, 0x40)] {
        let mut cpu = Cpu::with_config(&image, "run", &[index], config()).unwrap();
        let fault = run(&mut cpu).unwrap_err();
        assert_eq!((fault.cause, fault.info0, fault.info1), (cause, index, 1));
        let origin = image.origins[(fault.pc / 4) as usize].unwrap();
        assert_eq!(
            image.wasm[origin].text,
            "return_call_indirect table=1 type=1"
        );
    }
    let mut cpu = Cpu::with_config(&image, "run", &[(1 << 32) | 1], config()).unwrap();
    assert_eq!(run(&mut cpu).unwrap(), [(-7i64) as u64, 19]);
}

/// Root admission includes scratch and every transient comparison slot, without surplus.
#[test]
fn peak_is_exact_and_one_slot_less_is_rejected() {
    let image = image(MODULE);
    let root_index = image.exports["run"];
    let root = &image.functions[root_index];
    assert_eq!((root.locals, root.peak), (2, 6));
    let slots = root.sig.params.len() + root.locals as usize + root.peak as usize;
    let limited = |slots| Config {
        operand_bytes: slots * 8,
        ..config()
    };
    assert!(Cpu::with_config(&image, "run", &[1], limited(slots - 1)).is_err());
    let mut cpu = Cpu::with_config(&image, "run", &[1], limited(slots)).unwrap();
    let mut observed = 0;
    for _ in 0..1000 {
        cpu.step().unwrap();
        if cpu.function == root_index {
            observed = observed.max(cpu.stack.len());
        }
        if cpu.result.is_some() {
            break;
        }
    }
    assert_eq!(cpu.result.unwrap(), [(-7i64) as u64, 19]);
    assert_eq!(observed, slots);
}

/// Many recursive table tails use fixed operand and control backing.
#[test]
fn recursive_indirect_tails_have_bounded_stack() {
    let image = image(
        r#"(module
      (type $sig (func (param i32 i32) (result i32)))
      (table 1 funcref)
      (func $sum (type $sig)
        local.get 0 i32.eqz if local.get 1 return end
        local.get 0 i32.const 1 i32.sub
        local.get 0 local.get 1 i32.add i32.const 0
        return_call_indirect (type $sig))
      (elem (i32.const 0) func $sum)
      (func (export "run") (param i32) (result i32)
        local.get 0 i32.const 0 i32.const 0 return_call_indirect (type $sig)))"#,
    );
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[1000],
        Config {
            operand_bytes: 64,
            ..config()
        },
    )
    .unwrap();
    assert_eq!(run(&mut cpu).unwrap(), [500500]);
}

/// The table64 operand stays full-width through native bounds checks and software traps.
#[test]
fn wide_indices_are_not_truncated() {
    let image = image(
        r#"(module
      (type $sig (func (result i64))) (table i64 2 funcref)
      (func $target (type $sig) i64.const 99)
      (elem (i64.const 0) func $target)
      (func (export "run") (param i64) (result i64)
        local.get 0 return_call_indirect (type $sig)))"#,
    );
    let mut cpu = Cpu::with_config(&image, "run", &[0], config()).unwrap();
    assert_eq!(run(&mut cpu).unwrap(), [99]);
    for (index, cause) in [(1, 0x41), (1 << 32, 0x40)] {
        let mut cpu = Cpu::with_config(&image, "run", &[index], config()).unwrap();
        let fault = run(&mut cpu).unwrap_err();
        assert_eq!((fault.cause, fault.info0, fault.info1), (cause, index, 0));
    }
}

/// An absent structural signature traps without allocating hypothetical result slots.
#[test]
fn empty_candidate_bucket_has_only_lookup_peak() {
    let image = image(
        r#"(module
      (type $absent (func (param i64) (result i32 i32 i32 i32)))
      (table 1 funcref) (func $wrong unreachable)
      (elem (i32.const 0) func $wrong)
      (func (export "run") (result i32 i32 i32 i32)
        i64.const 7 i32.const 0 return_call_indirect (type $absent)))"#,
    );
    let root = &image.functions[image.exports["run"]];
    assert_eq!((root.locals, root.peak), (1, 3));
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[],
        Config {
            operand_bytes: 32,
            ..config()
        },
    )
    .unwrap();
    assert_eq!(run(&mut cpu).unwrap_err().cause, 0x42);
}

/// Host-interleaved native table mutation after capture cannot redirect this tail transfer.
#[test]
fn captured_target_is_not_looked_up_again() {
    let image = image(
        r#"(module
      (type $sig (func (result i32))) (table 1 funcref)
      (func $first (type $sig) i32.const 3)
      (func $second (type $sig) i32.const 7)
      (elem (i32.const 0) func $first) (elem declare func $second)
      (func (export "mutate") i32.const 0 ref.func $second table.set 0)
      (func (export "run") (result i32)
        i32.const 0 return_call_indirect (type $sig)))"#,
    );
    let shared = SharedBindings::from_image(&image).unwrap();
    let mut cpu = Cpu::with_config(&image, "run", &[], config()).unwrap();
    cpu.attach_shared_resources(shared.clone()).unwrap();
    let mut reads = 0;
    for _ in 0..1000 {
        let word = image.words[(cpu.pc / 4) as usize];
        cpu.step().unwrap();
        if word >> 24 == 0x28 {
            reads += 1;
            let mut mutator = Cpu::with_config(&image, "mutate", &[], config()).unwrap();
            mutator.attach_shared_resources(shared.clone()).unwrap();
            assert_eq!(run(&mut mutator).unwrap(), []);
            assert_eq!(shared.read_table(0, 0).unwrap(), 2);
        }
        if cpu.result.is_some() {
            break;
        }
    }
    assert_eq!(reads, 1);
    assert_eq!(cpu.result.unwrap(), [3]);
    let mut next = Cpu::with_config(&image, "run", &[], config()).unwrap();
    next.attach_shared_resources(shared).unwrap();
    assert_eq!(run(&mut next).unwrap(), [7]);
}

/// Tail admission fails before any argument placement overwrites the caller's locals.
#[test]
fn preflight_precedes_destructive_placement() {
    let image = image(
        r#"(module
      (type $sig (func (param i64) (result i64))) (table 1 funcref)
      (func $target (type $sig) (local i64 i64 i64 i64 i64 i64 i64 i64)
        local.get 0)
      (elem (i32.const 0) func $target)
      (func (export "run") (param i32) (result i64)
        i64.const 123 i32.const 0 return_call_indirect (type $sig)))"#,
    );
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[77],
        Config {
            operand_bytes: 48,
            ..config()
        },
    )
    .unwrap();
    for _ in 0..1000 {
        if image.words[(cpu.pc / 4) as usize] >> 24 == 0x57 {
            let stack = cpu.stack.clone();
            let pc = cpu.pc;
            let fault = cpu.step().unwrap_err();
            assert_eq!(fault.cause, 0x30);
            assert_eq!(fault.info1, 0);
            assert!(fault.info0 > 0);
            assert_eq!(cpu.stack, stack);
            assert_eq!(cpu.stack[0], 77);
            assert_eq!(cpu.pc, pc);
            assert_eq!(cpu.depth, 0);
            return;
        }
        cpu.step().unwrap();
    }
    panic!("missing tail preflight");
}
