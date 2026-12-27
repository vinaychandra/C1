//! Native bulk-memory execution: chunk progress, overlap, and segment endpoints.

use c1_cpu::Cpu;
use c1_isa::{Function, Image, Memory};

/// Places a bulk instruction at `run` with two linear-memory pages.
fn image(w: u32) -> Image {
    let mut i = Image {
        words: vec![w],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 8,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i.memories.push(Memory {
        min: 2,
        ..Default::default()
    });
    i
}

/// A fill stops at the page edge, then advances by up to 256 bytes without retiring early.
#[test]
fn fill_exposes_progress_and_page_boundary() {
    let i = image(0xc1000000);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![65530, 0x1234, 300];
    c.step().unwrap();
    assert_eq!((c.pc, c.stack.clone()), (0, vec![65536, 0x1234, 294]));
    assert_eq!(&c.memories[0][65530..65536], &[0x34; 6]);
    c.step().unwrap();
    assert_eq!(c.stack, vec![65792, 0x1234, 38]);
    c.step().unwrap();
    assert!(c.stack.is_empty());
    assert_eq!(c.pc, 4);
}

/// Copying into a higher overlapping range preserves the original source across chunks.
#[test]
fn overlapping_copy_is_backward_and_preserves_original() {
    let i = image(0xc2000000);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    for n in 0..600 {
        c.memories[0][n] = (n % 251) as u8;
    }
    let original = c.memories[0][..500].to_vec();
    c.stack = vec![100, 0, 500];
    c.step().unwrap();
    assert_eq!(c.stack, vec![100, 0, 244]);
    assert_eq!(c.pc, 0);
    c.step().unwrap();
    assert_eq!(&c.memories[0][100..600], original.as_slice());
}

/// Empty transfers accept exact endpoints, but a past-end segment offset still faults.
#[test]
fn init_and_zero_length_endpoints() {
    let mut i = image(0xc3000000);
    i.data_segments = vec![vec![4, 5, 6]];
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![10, 1, 2];
    c.step().unwrap();
    assert_eq!(&c.memories[0][10..12], &[5, 6]);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![131072, 3, 0];
    c.step().unwrap();
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![131073, 4, 0];
    let e = c.step().unwrap_err();
    assert_eq!(e.cause, 0x20);
    assert_eq!(e.info0, 4);
}
