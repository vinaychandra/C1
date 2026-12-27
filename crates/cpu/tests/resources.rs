//! Direct native access to globals and table entries, including width and bounds rules.

use c1_cpu::Cpu;
use c1_isa::{Function, Image, Table};

/// Creates an entry frame for direct access; tests add and seed the target resources.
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

/// A 32-bit write preserves both the adjacent upper half and the next global.
#[test]
fn global_width_does_not_overwrite_neighbor() {
    let mut i = image(vec![0x25000000, 0x24800000]);
    i.globals = vec![0xaaaa_bbbb_1234_5678, 99];
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack.push(0xcccc_dddd_8765_4321);
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.stack, vec![0xaaaa_bbbb_8765_4321]);
    assert_eq!(c.globals[1], 99);
}

/// The stored entry reads back, while an all-ones index faults as unsigned `u32::MAX` without a pop.
#[test]
fn table_unsigned_bounds_and_set_get() {
    let mut i = image(vec![0x29000000, 0x28000000, 0x28000000]);
    i.tables.push(Table {
        min: 2,
        elements: vec![(0, vec![1, 0])],
        ..Default::default()
    });
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![1, 1];
    c.step().unwrap();
    c.stack.push(1);
    c.step().unwrap();
    assert_eq!(c.stack, vec![1]);
    c.stack.push(u64::MAX);
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0, e.info1), (0x40, u32::MAX as u64, 0));
    assert_eq!(c.stack, vec![1, u64::MAX]);
}
