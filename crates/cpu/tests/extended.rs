use c1_cpu::{Config, Cpu};
use c1_isa::{Function, Image};
fn image(words: Vec<u32>) -> Image {
    let mut i = Image {
        words,
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 8,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i
}
#[test]
fn extended_locals_moves_and_return() {
    let mut i = image(vec![
        0x3d000002, 0x0400002a, 0x31000000, 0x30000000, 0x2e000000, 0x07000000, 0x2f000000,
    ]);
    for (word, addr) in [(2, 64), (3, 64), (4, 72), (5, 88), (6, 96)] {
        i.words[word] |= (addr - ((word as u32 * 4) & !7)) / 8;
    }
    i.records
        .extend([(64, 0), (72, 3), (80, 1), (88, 1), (96, 2)]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    for _ in 0..7 {
        c.step().unwrap();
    }
    assert_eq!(c.result, Some(vec![42, 0]));
}
#[test]
fn feature_gate_before_missing_record() {
    let i = image(vec![0xc4000001]);
    let mut c = Cpu::with_config(
        &i,
        "run",
        &[],
        Config {
            features: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0), (0, 0xc4000001));
}
#[test]
fn tail_stack_preserves_pair_until_placed() {
    let mut i = image(vec![
        0x04000007, 0x23000000, 0x59000000, 0x5c000000, 0x16000001,
    ]);
    i.functions.push(Function {
        entry: 16,
        sig: c1_isa::Signature {
            params: vec![c1_isa::Ty::I32],
            results: vec![c1_isa::Ty::I32],
        },
        peak: 0,
        ..Default::default()
    });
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
    for _ in 0..5 {
        c.step().unwrap();
    }
    assert_eq!(c.result, Some(vec![7]));
    assert_eq!(c.depth, 0);
}
