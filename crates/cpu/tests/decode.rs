use c1_cpu::Cpu;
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
fn numeric_trap_is_precise() {
    let i = image(vec![0x086d0000]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![7, 0];
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0), (0x10, 0x086d0000));
    assert_eq!(c.stack, vec![7, 0]);
    assert_eq!(c.pc, 0);
}
#[test]
fn numeric_add_and_select() {
    let i = image(vec![0x086a0000, 0x03000000]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![u32::MAX as u64, 2];
    c.step().unwrap();
    assert_eq!(c.stack, vec![1]);
    c.stack.extend([99, 1u64 << 40]);
    c.step().unwrap();
    assert_eq!(c.stack, vec![1]);
}
#[test]
fn traps_keep_diagnostics() {
    let i = image(vec![0x1f000042]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![9, 3];
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0, e.info1), (0x42, 9, 3));
    assert_eq!(c.stack, vec![9, 3]);
}
#[test]
fn malformed_word_precedes_inputs_and_records() {
    for w in [0x08000000, 0x03000001, 0x1f000060, 0xc0000001] {
        let i = image(vec![w]);
        let mut c = Cpu::new(&i, "run", &[]).unwrap();
        let e = c.step().unwrap_err();
        assert_eq!((e.cause, e.info0), (0, w as u64));
    }
}
