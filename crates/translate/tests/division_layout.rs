//! Division helper layout, source attribution, and operand-stack preflight.

use c1_cpu::{Config, Cpu};
use c1_isa::{Ty, branch_target, record_address};
use c1_translate::{translate, translate_with_features};

/// Give each expansion its own Wasm origin and reject a short stack before changing the call frame.
#[test]
fn nested_helpers_keep_distinct_call_site_origins_and_fit_their_declared_frames() {
    let bytes = wat::parse_str(
        r#"(module
      (func $run (export "run") (param i32 i32) (result i32) (local i32)
        i32.const 5 local.set 2 local.get 2
        local.get 0 local.get 1 i32.div_u
        local.get 1 call $second i32.add)
      (func $second (param i32 i32) (result i32)
        local.get 0 local.get 1 i32.div_u))"#,
    )
    .unwrap();
    let base = translate_with_features(&bytes, 0).unwrap();
    let native = translate(&bytes).unwrap();
    assert_eq!(base.exports, native.exports);
    assert_eq!(base.functions.len(), 4);
    assert_eq!(base.words.len(), base.origins.len());
    for (a, b) in base.functions.iter().zip(&native.functions) {
        assert_eq!(
            (&a.name, a.entry, &a.sig, a.locals, a.peak),
            (&b.name, b.entry, &b.sig, b.locals, b.peak)
        );
    }
    let mut call_sites = vec![];
    for (index, helper) in base.functions.iter().enumerate().skip(2) {
        assert_eq!(helper.sig.params, [Ty::I32; 2]);
        assert_eq!(helper.sig.results, [Ty::I32]);
        assert_eq!((helper.locals, helper.peak), (2, 3));
        let start = (helper.entry / 4) as usize;
        let end = base
            .functions
            .get(index + 1)
            .map_or(base.words.len(), |f| (f.entry / 4) as usize);
        let origin = base.origins[start].unwrap();
        assert_eq!(base.wasm[origin].text, "i32.div_u");
        assert_eq!(base.wasm[origin].function, index - 2);
        let call = base
            .words
            .iter()
            .position(|&word| word == 0x18000000 | index as u32)
            .unwrap();
        assert_eq!(base.origins[call], Some(origin));
        call_sites.push((call, index, origin));
        for i in start..end {
            assert_eq!(base.origins[i], Some(origin));
            let word = base.words[i];
            let pc = i as u64 * 4;
            let payload = (word << 8) as i32 >> 8;
            if matches!(word >> 24, 0x10..=0x12) {
                let target = branch_target(pc, i64::from(payload)).unwrap();
                assert!((helper.entry..end as u64 * 4).contains(&target));
            } else if word >> 24 == 6 {
                let addr = record_address(word, pc).unwrap();
                assert!(addr >= base.words.len() as u64 * 4);
                assert_eq!(base.records[&addr], 0x086e0000);
            }
        }
    }

    let config = Config {
        features: 0,
        operand_bytes: 13 * 8,
        ..Config::default()
    };
    let mut cpu = Cpu::with_config(&base, "run", &[100, 3], config.clone()).unwrap();
    let mut entries = 0;
    let mut peak = 0;
    for _ in 0..4096 {
        let call = call_sites
            .iter()
            .find(|&&(call, _, _)| call as u64 * 4 == cpu.pc);
        cpu.step().unwrap();
        peak = peak.max(cpu.stack.len());
        if let Some(&(_, target, origin)) = call {
            entries += 1;
            assert_eq!(cpu.function, target);
            assert_eq!(cpu.pc, base.functions[target].entry);
            assert_eq!(base.origins[(cpu.pc / 4) as usize], Some(origin));
        }
        if cpu.result.is_some() {
            break;
        }
    }
    assert_eq!(entries, 2);
    assert_eq!(peak, 13);
    assert_eq!(cpu.result, Some(vec![16]));

    let mut cpu = Cpu::with_config(
        &base,
        "run",
        &[100, 3],
        Config {
            operand_bytes: 10 * 8,
            ..config
        },
    )
    .unwrap();
    let (call, _, _) = call_sites[0];
    for _ in 0..call {
        cpu.step().unwrap();
    }
    let before = (cpu.pc, cpu.stack.clone(), cpu.fp, cpu.depth);
    let fault = cpu.step().unwrap_err();
    assert_eq!(fault.cause, 0x30);
    assert_eq!((cpu.pc, cpu.stack, cpu.fp, cpu.depth), before);
}

/// Ignore dirty upper input bits and return a zero-extended `i32` remainder in either profile.
#[test]
fn i32_remainders_produce_width_clean_slots() {
    for op in ["rem_s", "rem_u"] {
        let bytes = wat::parse_str(format!(
            "(module (func (export \"run\") (param i32 i32) (result i32)
            local.get 0 local.get 1 i32.{op}))"
        ))
        .unwrap();
        for features in [0, c1_isa::DIV] {
            let image = translate_with_features(&bytes, features).unwrap();
            let config = Config {
                features,
                ..Config::default()
            };
            // The raw CPU harness doesn't clear ingress slot bits. Wasm sees 1 % 2.
            let mut cpu =
                Cpu::with_config(&image, "run", &[0xffff_ffff_0000_0001, 2], config).unwrap();
            for _ in 0..4096 {
                cpu.step().unwrap();
                if cpu.result.is_some() {
                    break;
                }
            }
            assert_eq!(cpu.result, Some(vec![1]), "{op}, features={features}");
        }
    }
}
