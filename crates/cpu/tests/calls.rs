use c1_cpu::Cpu;
use c1_isa::{Function, Image, Signature, Ty};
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
fn tail_preflight_and_placed_return() {
    let mut i = image(vec![
        0x04000007, 0x57000001, 0x5a000001, 0x04000008, 0x17000002,
    ]);
    i.functions.push(Function {
        entry: 12,
        sig: Signature {
            params: vec![Ty::I32],
            results: vec![Ty::I32, Ty::I32],
        },
        peak: 1,
        ..Default::default()
    });
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    for _ in 0..5 {
        c.step().unwrap();
    }
    assert_eq!(c.depth, 0);
    assert_eq!(c.result, Some(vec![7, 8]));
}
#[test]
fn start_runs_before_export() {
    let mut i = image(vec![
        0x24000000, 0x16000001, 0x0400002a, 0x25000000, 0x16000000,
    ]);
    i.globals = vec![0];
    i.functions.push(Function {
        entry: 8,
        peak: 1,
        ..Default::default()
    });
    i.start = Some(1);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    assert_eq!(c.pc, 8);
    for _ in 0..5 {
        c.step().unwrap();
    }
    assert_eq!(c.result, Some(vec![42]));
}
#[test]
fn binding_pair_calls_and_limits() {
    let mut i = image(vec![
        0x23000000, 0x1a000000, 0x16000001, 0x0400002a, 0x16000001,
    ]);
    i.functions.push(Function {
        entry: 12,
        peak: 2,
        ..Default::default()
    });
    let config = c1_cpu::Config {
        bindings: vec![1],
        control_bytes: 0,
        ..Default::default()
    };
    let mut c = Cpu::with_config(&i, "run", &[], config).unwrap();
    c.step().unwrap();
    let before = c.stack.clone();
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0, e.info1), (0x30, 0, 24));
    assert_eq!(c.stack, before);
    let config = c1_cpu::Config {
        bindings: vec![1],
        ..Default::default()
    };
    let mut c = Cpu::with_config(&i, "run", &[], config).unwrap();
    for _ in 0..5 {
        c.step().unwrap();
    }
    assert_eq!(c.result, Some(vec![42]));
}
#[test]
fn overflow_preserves_state_and_reports_both_deficits() {
    let mut i = image(vec![0x18000001]);
    i.functions.push(Function {
        locals: 131073,
        ..Default::default()
    });
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0, e.info1), (0x30, 8, 0));
    assert_eq!((c.pc, c.fp, c.depth), (0, 0, 0));
    assert!(c.stack.is_empty());
}
