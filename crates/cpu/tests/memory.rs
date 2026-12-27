//! Inline scalar and atomic memory operations, including the order of access checks.

use c1_cpu::Cpu;
use c1_isa::{Function, Image, Memory};

/// Starts with one instruction and one linear-memory page for end-of-page probes.
fn image(word: u32) -> Image {
    let mut i = Image {
        words: vec![word],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 8,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i.memories.push(Memory {
        min: 1,
        ..Default::default()
    });
    i
}

/// A narrow store writes the last two bytes little-endian, and the signed reload extends bit 15.
#[test]
fn scalar_split_store_and_signed_load() {
    let mut i = image(0x55000000);
    i.words.push(0x4a000000);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![65534, 0xffff_8123];
    c.step().unwrap();
    assert_eq!(&c.memories[0][65534..], &[0x23, 0x81]);
    c.stack.push(65534);
    c.step().unwrap();
    assert_eq!(c.stack, vec![0xffffffffffff8123]);
}

/// Every inline atomic shape checks the resulting byte and prior value, with no result for stores.
#[test]
fn all_atomic_variants() {
    for operation in 0..9u32 {
        for shape in 0..7u32 {
            let i = image((0x80 + operation * 7 + shape) << 24);
            let mut c = Cpu::new(&i, "run", &[]).unwrap();
            c.memories[0][8] = 10;
            c.stack = match operation {
                0 => vec![8],
                8 => vec![8, 10, 3],
                _ => vec![8, 3],
            };
            c.step().unwrap();
            let expected = match operation {
                0 => 10,
                1 => 3,
                2 => 13,
                3 => 7,
                4 => 2,
                5 => 11,
                6 => 9,
                7 | 8 => 3,
                _ => unreachable!(),
            };
            assert_eq!(c.memories[0][8], expected, "op={operation} shape={shape}");
            assert_eq!(c.stack, if operation == 1 { vec![] } else { vec![10] });
        }
    }
}

/// A misaligned atomic address reports bounds if it also crosses the end of memory.
#[test]
fn atomic_bounds_before_alignment() {
    let i = image(0x86000000);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![65535];
    assert_eq!(c.step().unwrap_err().cause, 0x20);
    c.stack = vec![1];
    assert_eq!(c.step().unwrap_err().cause, 0x23);
}

/// A revoked second page leaves the first page's bytes and the store operands untouched.
#[test]
fn split_store_checks_every_page_before_writing() {
    let mut i = image(0x4e000000);
    i.memories[0].min = 2;
    let mut policy = c1_cpu::MemoryPolicy::default();
    policy.pages.insert(1, c1_cpu::PageState::Revoked);
    let config = c1_cpu::Config {
        memory_policy: vec![policy],
        ..Default::default()
    };
    let mut c = Cpu::with_config(&i, "run", &[], config).unwrap();
    c.stack = vec![65534, 0x12345678];
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0), (0x24, 65536));
    assert_eq!(&c.memories[0][65534..65538], &[0, 0, 0, 0]);
    assert_eq!(c.stack, vec![65534, 0x12345678]);
}

/// With no read rights, only an in-bounds and aligned atomic load reaches permission checking.
#[test]
fn bounds_alignment_permission_order() {
    let i = image(0x86000000);
    let config = c1_cpu::Config {
        memory_policy: vec![c1_cpu::MemoryPolicy {
            rights: 0,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut c = Cpu::with_config(&i, "run", &[], config).unwrap();
    for (address, cause) in [(65535, 0x20), (1, 0x23), (0, 0x21)] {
        c.stack = vec![address];
        assert_eq!(c.step().unwrap_err().cause, cause);
    }
}

/// A store extending beyond memory preserves the last valid byte, both operands, and the fault PC.
#[test]
fn denied_store_is_precise() {
    let i = image(0x51000000);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.stack = vec![65535, 0x1234];
    let e = c.step().unwrap_err();
    assert_eq!((e.pc, e.cause, e.info0), (0, 0x20, 65535));
    assert_eq!(c.stack, vec![65535, 0x1234]);
    assert_eq!(c.memories[0][65535], 0);
}
