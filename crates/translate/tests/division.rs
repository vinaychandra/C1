//! Native and base-profile integer division, checked against Rust arithmetic and Wasm trap rules.

use c1_cpu::{Config, Cpu};
use c1_isa::{DIV, Fault, Image};
use c1_translate::{translate, translate_with_features};

/// Return the first result or a fault whose unchanged PC maps to the original divide or remainder.
fn execute(image: &Image, features: u64, args: &[u64]) -> Result<u64, Fault> {
    let mut cpu = Cpu::with_config(
        image,
        "run",
        args,
        Config {
            features,
            ..Config::default()
        },
    )
    .unwrap();
    for _ in 0..4096 {
        if let Err(fault) = cpu.step() {
            assert_eq!(fault.pc, cpu.pc);
            let origin = image.origins[(cpu.pc / 4) as usize].unwrap();
            assert!(
                image.wasm[origin].text.contains(".div_")
                    || image.wasm[origin].text.contains(".rem_")
            );
            return Err(fault);
        }
        if let Some(result) = cpu.result {
            return Ok(result[0]);
        }
    }
    panic!("division did not terminate");
}

/// Compare native and base quotients around bit 63 without allowing DIV words in the base image.
#[test]
fn unsigned_high_bits_execute_on_a_core_without_div() {
    let bytes = wat::parse_str(
        "(module (func (export \"run\") (param i64 i64) (result i64)
          local.get 0 local.get 1 i64.div_u))",
    )
    .unwrap();
    let native = translate(&bytes).unwrap();
    let base = translate_with_features(&bytes, 0).unwrap();
    assert_eq!(native.required, DIV);
    assert!(native.words.contains(&0x08800000));
    assert_eq!(base.required, 0);
    for &word in &base.words {
        assert!(c1_isa::validate_word(word, 0), "{word:08X}");
    }
    for (a, b) in [(u64::MAX, 3), (u64::MAX, 1 << 63), (1 << 63, u64::MAX)] {
        assert_eq!(execute(&base, 0, &[a, b]), Ok(a / b));
        assert_eq!(execute(&native, DIV, &[a, b]), Ok(a / b));
    }
}

/// Check all eight forms, distinguishing divide by zero, signed overflow, and nontrapping remainder.
#[test]
fn all_integer_division_forms_match_wasm_results_and_traps() {
    let edges = [
        0,
        1,
        2,
        3,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_fffd,
        0xffff_ffff,
        0x7fff_ffff_ffff_ffff,
        0x8000_0000_0000_0000,
        u64::MAX - 2,
        u64::MAX,
    ];
    let mut inputs: Vec<_> = edges
        .iter()
        .flat_map(|&a| edges.iter().map(move |&b| (a, b)))
        .collect();
    let mut state = 0xb98d_7026_1372_c93d_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for i in 0..64 {
        inputs.push((next(), next() >> i));
    }
    for (width, mask, first) in [(32, u32::MAX as u64, 0x6d), (64, u64::MAX, 0x7f)] {
        for (i, op) in ["div_s", "div_u", "rem_s", "rem_u"].into_iter().enumerate() {
            let bytes = wat::parse_str(format!(
                "(module (func (export \"run\") (param i{width} i{width}) (result i{width})
                 local.get 0 local.get 1 i{width}.{op}))"
            ))
            .unwrap();
            let native_word = 0x08000000 | (first + i as u32) << 16;
            let native = translate(&bytes).unwrap();
            assert_eq!(native.required, DIV);
            assert!(native.words.contains(&native_word));
            assert!(
                Cpu::with_config(
                    &native,
                    "run",
                    &[0, 1],
                    Config {
                        features: 0,
                        ..Config::default()
                    }
                )
                .is_err()
            );
            let base = translate_with_features(&bytes, 0).unwrap();
            assert_eq!(base.required, 0);
            assert!(
                base.words
                    .iter()
                    .all(|&word| c1_isa::validate_word(word, 0))
            );
            for &(a, b) in &inputs {
                let (a, b) = (a & mask, b & mask);
                let signed = |n: u64| {
                    if width == 32 {
                        n as i32 as i64
                    } else {
                        n as i64
                    }
                };
                let expected = match op {
                    _ if b == 0 => Err(0x10),
                    "div_s" if a == 1 << (width - 1) && b == mask => Err(0x11),
                    "div_s" => Ok((signed(a) / signed(b)) as u64 & mask),
                    "div_u" => Ok(a / b),
                    "rem_s" => Ok(signed(a).wrapping_rem(signed(b)) as u64 & mask),
                    "rem_u" => Ok(a % b),
                    _ => unreachable!(),
                };
                for (image, features) in [(&base, 0), (&native, DIV)] {
                    let actual = execute(image, features, &[a, b]).map_err(|fault| {
                        assert_eq!((fault.info0, fault.info1), (native_word as u64, 0));
                        fault.cause
                    });
                    assert_eq!(
                        actual, expected,
                        "i{width}.{op}, {a:#x}, {b:#x}, features={features}"
                    );
                }
            }
        }
    }
}
