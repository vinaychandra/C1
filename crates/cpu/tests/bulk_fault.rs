//! Fault precision at a bulk fill's chunk boundary.

use c1_cpu::{Config, Cpu, MemoryPolicy, PageState};
use c1_isa::{Function, Image, Memory};

/// An unmapped second page leaves the first six bytes written and the retry operands intact.
#[test]
fn bulk_fault_preserves_confirmed_progress() {
    let mut i = Image {
        words: vec![0xc1000000],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 3,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i.memories.push(Memory {
        min: 2,
        ..Default::default()
    });
    let mut policy = MemoryPolicy::default();
    policy.pages.insert(1, PageState::Unmapped);
    let mut c = Cpu::with_config(
        &i,
        "run",
        &[],
        Config {
            memory_policy: vec![policy],
            ..Default::default()
        },
    )
    .unwrap();
    c.stack = vec![65530, 7, 300];
    c.step().unwrap();
    let before = c.stack.clone();
    let e = c.step().unwrap_err();
    assert_eq!((e.pc, e.cause, e.info0), (0, 0x22, 65536));
    assert_eq!(c.stack, before);
    assert_eq!(&c.memories[0][65530..65536], &[7; 6]);
    assert_eq!(c.memories[0][65536], 0);
}
