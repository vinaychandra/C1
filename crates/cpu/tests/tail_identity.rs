//! Negative controls for the proof carried from tail-call preflight to placed entry.

use c1_cpu::{Config, Cpu};
use c1_isa::{Function, Image};

/// Swapping to another binding for the same function is rejected without consuming the pair.
#[test]
fn tail_must_enter_exact_checked_pair() {
    let mut i = Image {
        words: vec![0x23000000, 0x59000000, 0x5c000000],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 4,
        ..Default::default()
    });
    i.functions.push(Function {
        entry: 64,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    let mut c = Cpu::with_config(
        &i,
        "run",
        &[],
        Config {
            bindings: vec![1, 1],
            ..Default::default()
        },
    )
    .unwrap();
    c.step().unwrap();
    c.step().unwrap();
    c.stack[0] = 2;
    let e = c.step().unwrap_err();
    assert_eq!(e.cause, 0);
    assert_eq!(c.pc, 8);
    assert_eq!(c.stack, vec![2, 1]);
}

/// Returning from an intervening ordinary call does not restore the old tail-entry proof.
#[test]
fn tail_proof_cannot_survive_unrelated_call() {
    let mut i = Image {
        words: vec![0x57000000, 0x18000001, 0x5a000000, 0x16000000],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 4,
        ..Default::default()
    });
    i.functions.push(Function {
        entry: 12,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.step().unwrap();
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.step().unwrap_err().cause, 0);
}
