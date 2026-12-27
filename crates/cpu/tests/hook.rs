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
fn raw_step_obeys_decode_and_pc() {
    let i = image(vec![]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.step_word(0x0400002a).unwrap();
    assert_eq!((c.pc, c.stack.clone()), (4, vec![42]));
    let e = c.step_word(0x03000001).unwrap_err();
    assert_eq!((e.pc, e.cause, e.info0), (4, 0, 0x03000001));
}
#[test]
fn cpu_info_reports_configured_features() {
    let i = image(vec![0xe0140000; 4]);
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
    for (query, result) in [(0, 1u64 << 32), (1, 0), (2, 0), (3, 40)] {
        c.stack = vec![query];
        c.step().unwrap();
        assert_eq!(c.stack, vec![result]);
    }
}
#[test]
fn alignment_fetch_fault_and_committed_jump() {
    let i = image(vec![0x10000004]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.step().unwrap();
    assert_eq!(c.pc, 16);
    let e = c.step().unwrap_err();
    assert_eq!((e.pc, e.cause, e.info0), (16, 0x60, 0));
    c.pc = 1;
    let e = c.step().unwrap_err();
    assert_eq!(e.cause, 0x60);
    assert_eq!((e.info1 >> 16) & 255, 6);
}
