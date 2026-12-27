//! Per-instance data-segment lifetime on the native memory initialization path.

use c1_cpu::Cpu;
use c1_isa::{Function, Image, Memory};

/// After a drop, one instance can copy zero bytes but only its peer can still read the segment byte.
#[test]
fn segment_drop_is_per_instance_and_zero_length_is_valid() {
    let mut i = Image {
        words: vec![0xc3000000],
        data_segments: vec![vec![7]],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 3,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i.memories.push(Memory {
        min: 1,
        ..Default::default()
    });
    let mut a = Cpu::new(&i, "run", &[]).unwrap();
    let mut b = Cpu::new(&i, "run", &[]).unwrap();
    a.drop_data_segment(0).unwrap();
    a.stack = vec![0, 0, 1];
    assert_eq!(a.step().unwrap_err().cause, 0x20);
    b.stack = vec![0, 0, 1];
    b.step().unwrap();
    assert_eq!(b.memories[0][0], 7);
    a.stack = vec![65536, 0, 0];
    a.step().unwrap();
    assert!(a.stack.is_empty());
}
