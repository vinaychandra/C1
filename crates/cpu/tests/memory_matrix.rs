//! Checks the results of each scalar opcode shape and each record-backed atomic variant.
//! Wide-memory cases distinguish effective-address overflow from transfer-end overflow.

use c1_cpu::Cpu;
use c1_isa::{Function, Image, Memory};

/// Gives an isolated memory instruction one page with a selectable address width.
fn image(word: u32, wide: bool) -> Image {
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
        wide,
        ..Default::default()
    });
    i
}

/// Both encodings apply the byte offset and produce the same extension or exact-width write.
#[test]
fn every_scalar_shape_inline_and_extended() {
    let shapes = [
        (4, false, 32),
        (8, false, 64),
        (4, false, 32),
        (8, false, 64),
        (1, true, 32),
        (1, false, 32),
        (2, true, 32),
        (2, false, 32),
        (1, true, 64),
        (1, false, 64),
        (2, true, 64),
        (2, false, 64),
        (4, true, 64),
        (4, false, 64),
        (4, false, 32),
        (8, false, 64),
        (4, false, 32),
        (8, false, 64),
        (1, false, 32),
        (2, false, 32),
        (1, false, 64),
        (2, false, 64),
        (4, false, 64),
    ];
    for (v, (width, signed, bits)) in shapes.into_iter().enumerate() {
        for ext in [false, true] {
            let mut i = image(
                ((if ext { 0x60 } else { 0x40 }) + v as u32) << 24 | if ext { 8 } else { 3 },
                false,
            );
            if ext {
                i.records.extend([(64, 3), (72, 0)]);
            }
            let mut c = Cpu::new(&i, "run", &[]).unwrap();
            c.memories[0][8..16].fill(0x81);
            c.stack = if v >= 14 {
                vec![5, 0x8877665544332211]
            } else {
                vec![5]
            };
            c.step().unwrap();
            if v >= 14 {
                assert!(c.stack.is_empty());
                assert_eq!(
                    &c.memories[0][8..8 + width],
                    &0x8877665544332211u64.to_le_bytes()[..width]
                );
                assert_eq!(c.memories[0][8 + width], if width < 8 { 0x81 } else { 0 });
            } else {
                let mask = if width == 8 {
                    u64::MAX
                } else {
                    (1u64 << (width * 8)) - 1
                };
                let raw = 0x8181818181818181 & mask;
                let mut expected = if signed {
                    ((raw << (64 - width * 8)) as i64 >> (64 - width * 8)) as u64
                } else {
                    raw
                };
                if bits == 32 {
                    expected = expected as u32 as u64;
                }
                assert_eq!(c.stack, vec![expected], "variant {v}, extended {ext}");
            }
        }
    }
}

/// The record selects all 63 operation/shape combinations; check the old value and resulting byte.
#[test]
fn every_extended_atomic_variant() {
    for v in 0..63u64 {
        let mut i = image(0xbf000008, false);
        i.records.extend([(64, 8), (72, v << 32)]);
        let mut c = Cpu::new(&i, "run", &[]).unwrap();
        c.memories[0][8] = 10;
        let operation = v / 7;
        c.stack = match operation {
            0 => vec![0],
            8 => vec![0, 10, 3],
            _ => vec![0, 3],
        };
        c.step().unwrap();
        assert_eq!(c.stack, if operation == 1 { vec![] } else { vec![10] });
        assert_eq!(
            c.memories[0][8],
            match operation {
                0 => 10,
                1 | 7 | 8 => 3,
                2 => 13,
                3 => 7,
                4 => 2,
                5 => 11,
                6 => 9,
                _ => unreachable!(),
            }
        );
    }
}

/// Offset overflow reports no effective address; end-of-transfer overflow retains the computed start.
#[test]
fn wide_address_and_last_byte_overflow_diagnostics() {
    for (offset, width_opcode, address, reason, start) in [
        (1, 0x60, u64::MAX, 1, 0),
        (0, 0x61, u64::MAX - 3, 2, u64::MAX - 3),
    ] {
        let mut i = image((width_opcode << 24) | 8, true);
        i.records.extend([(64, offset), (72, 0)]);
        let mut c = Cpu::new(&i, "run", &[]).unwrap();
        c.stack = vec![address];
        let e = c.step().unwrap_err();
        assert_eq!(
            (e.cause, e.info0, (e.info1 >> 39) & 3),
            (0x20, start, reason)
        );
        assert_eq!(c.stack, vec![address]);
    }
}
