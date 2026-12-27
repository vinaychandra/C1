//! Large native frames: bounded argument moves and independent operand/control capacity checks.

use c1_cpu::{Config, Cpu};
use c1_isa::{Function, Image, Signature, Ty};

/// Three moves shift 70 distinct arguments downward over junk slots without changing their order.
#[test]
fn seventy_argument_tail_placement_uses_bounded_moves() {
    let mut i = Image {
        words: vec![
            0x23000000,
            0x59000000,
            0x2d000000 | (82 << 14) | (72 << 5) | 31,
            0x2d000000 | (50 << 14) | (40 << 5) | 31,
            0x2d000000 | (18 << 14) | (8 << 5) | 5,
            0x5c000000,
            0x17000046,
        ],
        ..Default::default()
    };
    i.functions = vec![
        Function {
            peak: 82,
            ..Default::default()
        },
        Function {
            entry: 24,
            sig: Signature {
                params: vec![Ty::I64; 70],
                results: vec![Ty::I64; 70],
            },
            ..Default::default()
        },
    ];
    i.exports.insert("run".into(), 0);
    let mut c = Cpu::with_config(
        &i,
        "run",
        &[],
        Config {
            bindings: vec![1],
            ..Default::default()
        },
    )
    .unwrap();
    c.stack = vec![999; 10];
    c.stack.extend(0..70);
    for _ in 0..7 {
        c.step().unwrap();
    }
    assert_eq!(c.result, Some((0..70).collect()));
    assert_eq!(c.depth, 0);
}

/// One rejected call reports both byte shortages without modifying either frame state or PC.
#[test]
fn preflight_reports_simultaneous_byte_deficits() {
    let mut i = Image {
        words: vec![0x18000001],
        ..Default::default()
    };
    i.functions = vec![
        Function {
            peak: 8,
            ..Default::default()
        },
        Function {
            locals: 10,
            ..Default::default()
        },
    ];
    i.exports.insert("run".into(), 0);
    let mut c = Cpu::with_config(
        &i,
        "run",
        &[],
        Config {
            operand_bytes: 64,
            control_bytes: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0, e.info1), (0x30, 16, 24));
    assert!(c.stack.is_empty());
    assert_eq!((c.fp, c.depth, c.pc), (0, 0, 0));
}
