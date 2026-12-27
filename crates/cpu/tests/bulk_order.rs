//! Fault priority for a bulk copy between two memory bindings.

use c1_cpu::{Config, Cpu, MemoryPolicy, PageState};
use c1_isa::{Function, Image, Memory};

/// A denied destination write wins over an unmapped source page without consuming operands.
#[test]
fn bulk_checks_both_bindings_before_source_pages() {
    let mut i = Image {
        words: vec![0xc2000001],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 3,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i.memories = vec![
        Memory {
            min: 1,
            ..Default::default()
        };
        2
    ];
    let dst = MemoryPolicy {
        rights: 1,
        ..Default::default()
    };
    let mut src = MemoryPolicy::default();
    src.pages.insert(0, PageState::Unmapped);
    let mut c = Cpu::with_config(
        &i,
        "run",
        &[],
        Config {
            memory_policy: vec![dst, src],
            ..Default::default()
        },
    )
    .unwrap();
    c.stack = vec![8, 16, 1];
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0, e.info1 & 0xffffffff), (0x21, 8, 0));
    assert_eq!(c.stack, vec![8, 16, 1]);
}
