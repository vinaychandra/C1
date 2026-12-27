use c1_cpu::Cpu;
use c1_isa::{Function, Image, Signature, Ty};
fn image(words: Vec<u32>) -> Image {
    let mut i = Image {
        words,
        ..Default::default()
    };
    i.functions.push(Function {
        sig: Signature {
            params: vec![],
            results: vec![Ty::I32],
        },
        peak: 64,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i
}
#[test]
fn locals_move_branch_and_records() {
    let mut i = image(vec![
        0x3c000001, 0x06000004, 0x21000000, 0x20000000, 0x2d004020, 0x04000000, 0x01000000,
        0x11000002, 0x1e000000, 0x16000001,
    ]);
    i.records.insert(32, 42);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    for _ in 0..10 {
        if c.result.is_some() {
            break;
        }
        c.step().unwrap();
    }
    assert_eq!(c.result, Some(vec![42]));
}
#[test]
fn calls_preflight_and_restore() {
    let mut i = image(vec![
        0x04000009, 0x18000001, 0x16000001, 0x20000000, 0x16000001,
    ]);
    i.functions.push(Function {
        entry: 12,
        sig: Signature {
            params: vec![Ty::I32],
            results: vec![Ty::I32],
        },
        peak: 1,
        ..Default::default()
    });
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!((c.pc, c.fp, c.depth), (12, 0, 1));
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!((c.pc, c.depth), (8, 0));
    c.step().unwrap();
    assert_eq!(c.result, Some(vec![9]));
}
#[test]
fn constant_return() {
    let i = image(vec![0x04fffff9, 0x16000001]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.step().unwrap();
    assert_eq!(c.stack, vec![0xfffffff9]);
    c.step().unwrap();
    assert_eq!(c.result, Some(vec![0xfffffff9]));
}
