//! Native BULK and private-memory scalar lowering for Wasm fill and copy.
//!
//! Range faults precede writes, but a later page fault can leave an already committed prefix.

use c1_cpu::{Config, Cpu, MemoryPolicy, PageState};
use c1_isa::{BULK, Fault, Image, validate_word};
use c1_translate::{translate, translate_with_features};

/// Compile WAT and require both an exact feature manifest and valid words for that profile.
fn image(source: &str, features: u64) -> Image {
    let wasm = wat::parse_str(source).unwrap();
    let image = if features == BULK {
        translate(&wasm)
    } else {
        translate_with_features(&wasm, features)
    }
    .unwrap();
    assert_eq!(image.required, features);
    assert!(image.words.iter().all(|&w| validate_word(w, features)));
    image
}

/// Step to completion or the first fault, with a budget to catch a stuck scalar loop.
fn run(cpu: &mut Cpu<'_>) -> Result<(), Fault> {
    for _ in 0..30_000 {
        cpu.step()?;
        if cpu.result.is_some() {
            return Ok(());
        }
    }
    panic!("bulk operation did not finish");
}

/// Instantiate `run` with owned memory and exactly the extensions declared by the image.
fn cpu<'a>(image: &'a Image, args: &[u64]) -> Cpu<'a> {
    Cpu::with_config(
        image,
        "run",
        args,
        Config {
            features: image.required,
            ..Config::default()
        },
    )
    .unwrap()
}

/// Prevent an image lowered for private backing from starting with external memory.
#[test]
fn software_bulk_rejects_external_memory_before_execution() {
    let source = r#"(module (memory 1) (func (export "run")
        i32.const 1 i32.const 0 i32.const 5 memory.copy))"#;
    let program = image(source, 0);
    assert!(Cpu::with_external_memory(&program, "run", &[], Config::default()).is_err());
}

/// Repeat only the low byte across a page boundary, preserving guards and a live stack value.
#[test]
fn fill_executes_on_a_featureless_cpu_and_leaves_the_caller_prefix_intact() {
    let source = r#"(module (memory 2)
        (func (export "run") (param i32 i32 i32) (result i32)
          i32.const 42 local.get 0 local.get 1 local.get 2 memory.fill))"#;
    for features in [0, BULK] {
        let image = image(source, features);
        let mut cpu = cpu(&image, &[65535, 0x1234, 270]);
        run(&mut cpu).unwrap();
        assert_eq!(cpu.result, Some(vec![42]));
        assert_eq!(cpu.memories[0][65534], 0);
        assert_eq!(&cpu.memories[0][65535..65805], &[0x34; 270]);
        assert_eq!(cpu.memories[0][65805], 0);
    }
}

/// Copy as if reading the original bytes whether the destination leads, trails, or equals the source.
#[test]
fn copy_preserves_original_bytes_for_both_overlap_directions_and_identical_ranges() {
    let source = r#"(module (memory 2) (data (i32.const 65530) "abcdefghij")
        (func (export "run") (param i32 i32 i32)
          local.get 0 local.get 1 local.get 2 memory.copy))"#;
    for features in [0, BULK] {
        let image = image(source, features);
        for (dst, src, expected) in [
            (65532, 65530, b"ababcdefgh"),
            (65530, 65532, b"cdefghijij"),
            (65531, 65531, b"abcdefghij"),
        ] {
            let mut cpu = cpu(&image, &[dst, src, 8]);
            run(&mut cpu).unwrap();
            assert_eq!(&cpu.memories[0][65530..65540], expected);
        }
    }
}

/// Report copy source bounds before destination bounds and leave all memory unchanged on failure.
#[test]
fn bounds_faults_name_the_first_invalid_range_without_writing_a_prefix() {
    let copy = r#"(module (memory $dst 1) (memory $src 1)
        (data (memory $src) (i32.const 65535) "s")
        (func (export "run") (param i32 i32 i32)
          local.get 0 local.get 1 local.get 2 memory.copy $dst $src))"#;
    let fill = r#"(module (memory 1)
        (func (export "run") (param i32 i32 i32)
          local.get 0 local.get 1 local.get 2 memory.fill))"#;
    for features in [0, BULK] {
        for (source, args, offset, access, origin) in [
            (
                copy,
                [65535, 65535, 2],
                65535,
                1 | 1 << 32,
                "memory.copy 0 1",
            ),
            (copy, [65535, 65534, 2], 65535, 2 << 32, "memory.copy 0 1"),
            (
                copy,
                [65537, 65538, 0],
                65538,
                1 | 1 << 32,
                "memory.copy 0 1",
            ),
            (copy, [65537, 65536, 0], 65537, 2 << 32, "memory.copy 0 1"),
            (fill, [65535, 0x7f, 2], 65535, 2 << 32, "memory.fill 0"),
        ] {
            let image = image(source, features);
            let mut cpu = cpu(&image, &args);
            let before = cpu.memories.clone();
            let fault = run(&mut cpu).unwrap_err();
            assert_eq!(
                (fault.cause, fault.info0, fault.info1),
                (0x20, offset, 7 << 41 | access)
            );
            assert_eq!(cpu.memories, before);
            assert_eq!(
                image.wasm[image.origins[(cpu.pc / 4) as usize].unwrap()].text,
                origin
            );
        }
    }
}

/// Accept empty ranges at the endpoint, but reject past-end offsets and nonempty protected ranges.
#[test]
fn empty_ranges_allow_the_endpoint_without_access_even_with_no_permissions() {
    for features in [0, BULK] {
        for op in ["memory.copy", "memory.fill"] {
            for pages in [0, 1] {
                let image = image(
                    &format!(
                        r#"(module (memory {pages})
                    (func (export "run") (param i32 i32 i32)
                      local.get 0 local.get 1 local.get 2 {op}))"#
                    ),
                    features,
                );
                let end = pages * 65536;
                let run_with_policy = |args: &[u64]| {
                    let mut cpu = Cpu::with_config(
                        &image,
                        "run",
                        args,
                        Config {
                            features,
                            memory_policy: vec![MemoryPolicy {
                                rights: 0,
                                ..MemoryPolicy::default()
                            }],
                            ..Config::default()
                        },
                    )
                    .unwrap();
                    run(&mut cpu)
                };
                run_with_policy(&[end, end, 0]).unwrap();
                assert_eq!(run_with_policy(&[end + 1, end, 0]).unwrap_err().cause, 0x20);
                if pages != 0 {
                    // Identical nonempty ranges must not skip protection checks.
                    assert_eq!(run_with_policy(&[0, 0, 1]).unwrap_err().cause, 0x21);
                }
            }
        }
    }
}

/// Select the correct memory banks and ignore dirty high bits only on `i32` operands.
#[test]
fn copy_handles_distinct_memory32_and_memory64_bindings_in_all_width_combinations() {
    for features in [0, BULK] {
        for (dst, d) in [("", "i32"), ("i64", "i64")] {
            for (src, s) in [("", "i32"), ("i64", "i64")] {
                let len = if d == s { d } else { "i32" };
                let image = image(
                    &format!(
                        r#"(module (memory $unused 0) (memory $src {src} 1) (memory $dst {dst} 1)
                    (data (memory $src) ({s}.const 3) "wasm")
                    (func (export "run") (param {d} {s} {len})
                      local.get 0 local.get 1 local.get 2 memory.copy $dst $src))"#
                    ),
                    features,
                );
                // The raw CPU entry accepts dirty i32 slots: only their low 32 bits count.
                let dirty = |ty, value| {
                    if ty == "i32" {
                        0xdead_beef_0000_0000 | value
                    } else {
                        value
                    }
                };
                let mut cpu = cpu(&image, &[dirty(d, 2), dirty(s, 3), dirty(len, 4)]);
                run(&mut cpu).unwrap();
                assert_eq!(&cpu.memories[1][3..7], b"wasm");
                assert_eq!(&cpu.memories[2][1..7], b"\0wasm\0");
            }
        }
    }
}

/// Preserve 64-bit fault offsets and flag inclusive-end overflow separately from ordinary bounds failures.
#[test]
fn memory64_preflight_detects_wrapping_ends_and_does_not_truncate_addresses() {
    let source = r#"(module (memory 0) (memory $wide i64 1)
        (func (export "run") (param i64 i32 i64)
          local.get 0 local.get 1 local.get 2 memory.fill $wide))"#;
    for features in [0, BULK] {
        let image = image(source, features);
        for (dst, len, overflow) in [
            (u64::MAX, 2, true),
            (2, u64::MAX, true),
            (1, u64::MAX, false),
            (u64::MAX, 1, false),
            (u64::MAX, 0, false),
            (1 << 32, 1, false),
        ] {
            let mut cpu = cpu(&image, &[dst, 0xff, len]);
            let fault = run(&mut cpu).unwrap_err();
            assert_eq!(
                (fault.cause, fault.info0, fault.info1),
                (0x20, dst, 1 | 2 << 32 | u64::from(overflow) << 40 | 7 << 41)
            );
            assert!(cpu.memories[1].iter().all(|&byte| byte == 0));
        }
        let mut cpu = cpu(&image, &[65535, 0x1267, 1]);
        run(&mut cpu).unwrap();
        assert_eq!(cpu.memories[1][65535], 0x67);
    }
}

/// Keep even repeated fills distinct in the source map while running every helper within its declared frame.
#[test]
fn bulk_and_division_helpers_keep_distinct_origins_and_fit_declared_frames() {
    let source = r#"(module (memory 1)
        (func (export "run") (param i32 i32 i32) (result i32)
          local.get 0 local.get 1 local.get 2 memory.fill
          i32.const 84 i32.const 2 i32.div_u
          local.get 0 local.get 1 local.get 2 memory.copy
          local.get 0 local.get 1 local.get 2 memory.fill))"#;
    let image = image(source, 0);
    assert_eq!(image.functions.len(), 5);
    assert_eq!(image.words.len(), image.origins.len());
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[2, 1, 2],
        Config {
            features: 0,
            // Caller params + live division result + copy params + local + peak.
            operand_bytes: (3 + 1 + 3 + 1 + 3) * 8,
            ..Config::default()
        },
    )
    .unwrap();
    let mut sites: Vec<(usize, &str)> = Vec::new();
    let mut bases = vec![None; image.functions.len()];
    for _ in 0..30_000 {
        let pc = (cpu.pc / 4) as usize;
        let word = image.words[pc];
        let origin = image.origins[pc];
        if let Some(base) = bases[cpu.function] {
            let f = &image.functions[cpu.function];
            assert!(
                cpu.stack.len() <= base + f.sig.params.len() + f.locals as usize + f.peak as usize,
                "{} exceeds declared peak",
                f.name
            );
            assert_eq!(origin, Some(sites.last().unwrap().0));
        }
        cpu.step().unwrap();
        if word >> 24 == 0x18 {
            let function = cpu.function;
            assert_eq!(function, (word & 0xffffff) as usize);
            sites.push((origin.unwrap(), image.wasm[origin.unwrap()].text.as_str()));
            bases[function] = Some(cpu.stack.len() - image.functions[function].sig.params.len());
        }
        if cpu.result.is_some() {
            break;
        }
    }
    assert_eq!(cpu.result, Some(vec![42]));
    assert_eq!(
        sites.iter().map(|site| site.1).collect::<Vec<_>>(),
        [
            "memory.fill 0",
            "i32.div_u",
            "memory.copy 0 0",
            "memory.fill 0"
        ]
    );
    assert!(sites.windows(2).all(|pair| pair[0].0 < pair[1].0));
}

/// Preserve the first page's store and reproduce the second page's fault at the same PC and stack.
#[test]
fn a_later_page_fault_preserves_committed_bytes_and_retries_the_scalar_store() {
    let image = image(
        r#"(module (memory 2)
        (func (export "run") (param i32 i32 i32)
          local.get 0 local.get 1 local.get 2 memory.fill))"#,
        0,
    );
    let mut cpu = Cpu::with_config(
        &image,
        "run",
        &[65535, 0xbe, 2],
        Config {
            features: 0,
            memory_policy: vec![MemoryPolicy {
                pages: [(1, PageState::Unmapped)].into(),
                ..MemoryPolicy::default()
            }],
            ..Config::default()
        },
    )
    .unwrap();
    let fault = run(&mut cpu).unwrap_err();
    assert_eq!((fault.cause, fault.info0), (0x22, 65536));
    assert_eq!(&cpu.memories[0][65534..65537], &[0, 0xbe, 0]);
    assert_eq!(image.words[(cpu.pc / 4) as usize], 0x52000000);
    let before = (cpu.pc, cpu.stack.clone());
    let retry = cpu.step().unwrap_err();
    assert_eq!(
        (retry.cause, retry.info0, retry.info1),
        (fault.cause, fault.info0, fault.info1)
    );
    assert_eq!((cpu.pc, cpu.stack), before);
    assert_eq!(&cpu.memories[0][65534..65537], &[0, 0xbe, 0]);
}
