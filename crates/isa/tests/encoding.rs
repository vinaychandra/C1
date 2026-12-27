//! Encoding boundary tests that separate byte transport, word validity and record inspection.

use c1_isa::{
    DEFAULT_FEATURES, decode_hex_word, decode_words_le, disassemble, encode_hex_word,
    encode_words_le, validate_word,
};
use std::collections::BTreeMap;

/// Relative addresses reject wraparound and include the final byte of multi-cell records.
#[test]
fn record_addresses_use_the_aligned_pc_and_check_the_full_span() {
    use c1_isa::{branch_target, record_address};
    assert_eq!(record_address(0x61000003, 0x1004), Some(0x1018));
    assert_eq!(record_address(0x5bfffffe, 0x1004), Some(0xff0));
    assert_eq!(record_address(0x067fffff, 4), Some(0x3fffff8));
    assert_eq!(record_address(0x06800000, 0x4000004), Some(0));
    assert_eq!(record_address(0x06ffffff, 4), None);
    assert_eq!(record_address(0x06000000, 2), None);
    assert_eq!(record_address(0x01000000, 0), None);
    assert_eq!(record_address(0x06000001, u64::MAX - 3), None);
    assert_eq!(record_address(0x06000000, u64::MAX - 3), Some(u64::MAX - 7));
    assert_eq!(record_address(0x2e000000, u64::MAX - 3), None);
    assert_eq!(
        record_address(0x2effffff, u64::MAX - 3),
        Some(u64::MAX - 15)
    );
    assert_eq!(branch_target(4, -1), Some(0));
    assert_eq!(branch_target(0, -1), None);
    assert_eq!(branch_target(0, i64::MAX), None);
    assert_eq!(
        branch_target(0x8000_0000_0000_0000, -0x2000_0000_0000_0000),
        Some(0)
    );
    assert_eq!(branch_target(u64::MAX - 3, 1), None);
    assert_eq!(branch_target(1, 0), None);
}

/// Reference extended forms decode record cells with the correct operand units and widths.
#[test]
fn section_2_5_extended_examples_resolve_at_the_reference_pc() {
    for (word, address, first, second, name) in [
        (
            0x61000003,
            0x1018,
            0x1_0000_0000,
            Some(300),
            "i64.load.x mem=300, offset=4294967296",
        ),
        (0x13000003, 0x1018, 0x00bf_fbff, None, "jmp.x 0x3000000"),
        (
            0x2e000003,
            0x1018,
            0x7c_0000_0400,
            Some(512),
            "stack.move.x 1024, 512, 32",
        ),
        (
            0x58000003,
            0x1018,
            0x0100_0000,
            None,
            "tail_check local.x 16777216",
        ),
        (
            0x5bfffffe,
            0xff0,
            0x0100_0000,
            None,
            "tail_call.placed local.x 16777216",
        ),
        (
            0x2f000003,
            0x1018,
            0x0100_0000,
            None,
            "return.placed.x 16777216",
        ),
        (
            0x06000003,
            0x1018,
            u64::MAX,
            None,
            "const.x 0xffffffffffffffff",
        ),
        (0x07000003, 0x1018, 10, None, "drop.x 10"),
        (0x1c000003, 0x1018, 10, None, "call local.x 10"),
        (0x30000003, 0x1018, 10, None, "local.get.x 10"),
        (
            0x36000003,
            0x1018,
            8,
            None,
            "global.get.indirect.x width=4, offset=8",
        ),
        (
            0x34000003,
            0x1018,
            (1 << 63) | 16,
            None,
            "global.get.direct.x width=8, offset=16",
        ),
        (
            0x3b000003,
            0x1018,
            u32::MAX.into(),
            None,
            "memory.size.x 4294967295",
        ),
        (0x5d000003, 0x1018, 10, None, "table.store.cap.x 10"),
        (0x5e000003, 0x1018, 10, None, "table.set.size.x 10"),
        (0xc4000003, 0x1018, 10, None, "memory.fill.x 10"),
        (
            0xc5000003,
            0x1018,
            0xffff_ffff_0000_012c,
            None,
            "memory.copy.x dst_mem=4294967295, src_mem=300",
        ),
        (
            0xc6000003,
            0x1018,
            0x0000_012c_ffff_ffff,
            None,
            "memory.init.x mem=300, data=4294967295",
        ),
    ] {
        let mut records = BTreeMap::from([(address, first)]);
        if let Some(second) = second {
            records.insert(address + 8, second);
        }
        assert!(validate_word(word, DEFAULT_FEATURES));
        assert_eq!(disassemble(word, 0x1004, &records), name, "{word:#010x}");
    }
}

/// Moving atomic operands into a record must not change the operation or width mnemonic.
#[test]
fn inline_and_extended_atomics_share_the_same_variant_names() {
    for variant in 0..63 {
        let inline = disassemble((0x80 + variant) << 24 | 0xff_ffff, 0, &BTreeMap::new());
        let records = BTreeMap::from([(8, 65535), (16, u64::from(variant) << 32 | 255)]);
        let extended = disassemble(0xbf000001, 0, &records);
        let (name, operands) = inline.split_once(' ').unwrap();
        assert_eq!(extended, format!("{name}.x {operands}"));
    }
}

/// Missing record cells remain diagnosable separately from present but malformed operands.
#[test]
fn disassembly_distinguishes_absent_records_from_illegal_contents() {
    assert_eq!(
        disassemble(0x61000003, 0x1004, &BTreeMap::new()),
        "i64.load.x @0x1018 ; missing record"
    );
    assert_eq!(
        disassemble(0x61000003, 0x1004, &BTreeMap::from([(0x1018, 0)])),
        "i64.load.x @0x1020 ; missing record"
    );
    for (word, first, second) in [
        (0x07000001, 0, 0),
        (0x2f000001, 1 << 32, 0),
        (0x2e000001, 1 << 39, 0),
        (0x2e000001, 0, 1 << 34),
        (0x3b000001, 1 << 32, 0),
        (0xc4000001, 1 << 32, 0),
        (0x34000001, (1 << 63) | 4, 0),
        (0x36000001, 4, 0),
        (0x61000001, 0, 1 << 32),
        (0xbf000001, 0, 63 << 32),
        (0xbf000001, 0, 1 << 40),
        (0x13000001, i64::MAX as u64, 0),
    ] {
        assert!(
            validate_word(word, DEFAULT_FEATURES),
            "word alone: {word:#010x}"
        );
        let records = BTreeMap::from([(8, first), (16, second)]);
        assert_eq!(
            disassemble(word, 0, &records),
            format!(".word {word:#010x} ; illegal")
        );
    }
    for (word, pc) in [(0x06ffffff, 0), (0x2e000000, u64::MAX - 3), (0x10ffffff, 0)] {
        assert!(validate_word(word, DEFAULT_FEATURES));
        assert_eq!(
            disassemble(word, pc, &BTreeMap::new()),
            format!(".word {word:#010x} ; illegal")
        );
    }
}

/// Primary-byte coverage keeps reserved holes closed without gating base memory operations.
#[test]
fn every_primary_has_the_expected_candidate_assignment() {
    for op in 0..=255 {
        let admitted = matches!(op, 0x01..=0x0a | 0x10..=0x13 | 0x16..=0x18 | 0x1a | 0x1c | 0x1e..=0x5e | 0x60..=0x76 | 0x80..=0xc6 | 0xe0);
        let payload = match op {
            2 | 0x3d => 1,
            8 => 0x450000,
            9 => 0x5b0000,
            _ => 0,
        };
        let word = op << 24 | payload;
        assert_eq!(
            validate_word(word, DEFAULT_FEATURES),
            admitted,
            "{word:#010x}"
        );
    }
    for primary in 0xc1..=0xc6 {
        assert!(!validate_word(primary << 24, 7));
        assert!(validate_word(primary << 24 | 0xff_ffff, 8));
    }
    for word in [
        0x42000000, 0x53000000, 0x62000000, 0x73000000, 0x80ffffff, 0xbeffffff, 0xbf000000,
        0xc0000000,
    ] {
        assert!(validate_word(word, 0), "{word:#010x}");
    }
}

/// Inline validation rejects bad counts, alignment and padding before any operand access.
#[test]
fn inline_operands_enforce_reserved_bits_counts_alignment_and_trap_codes() {
    for op in [1, 3, 0x1a, 0x1e, 0x59, 0x5c, 0xc0] {
        for bit in 0..24 {
            assert!(!validate_word(op << 24 | 1 << bit, DEFAULT_FEATURES));
        }
    }
    for invalid in [
        0x02000000, 0x3d000000, 0x16000002, 0x16ffffff, 0x3c000020, 0x24800004, 0x25000002,
        0x26000004, 0x27800004, 0x1f010010,
    ] {
        assert!(!validate_word(invalid, DEFAULT_FEATURES), "{invalid:#010x}");
    }
    for valid in [
        0x02ffffff, 0x3dffffff, 0x16000001, 0x17ffffff, 0x247ffffc, 0x24800008, 0x26000008,
        0x2dffffff,
    ] {
        assert!(validate_word(valid, DEFAULT_FEATURES), "{valid:#010x}");
    }
    for cause in 0..=0xffff {
        let approved =
            matches!(cause, 0 | 2..=3 | 0x10..=0x12 | 0x20..=0x24 | 0x30..=0x31 | 0x40..=0x42);
        assert_eq!(
            validate_word(0x1f000000 | cause, 0),
            approved,
            "TRAP {cause:#06x}"
        );
    }
}

/// Inline examples expose signed immediates, biased counts and packed memory indices.
#[test]
fn section_2_5_inline_examples_render_operands() {
    for (word, name) in [
        (0x04fffff9, "i32.const -7"),
        (0x41010130, "i64.load mem=1, offset=304"),
        (0x11000002, "jz 0x1008"),
        (0x3c000000, "locals.zero 1"),
        (0x3c000005, "locals.zero 6"),
        (0x3c00001f, "locals.zero 32"),
        (0x2d1408df, "stack.move 80, 70, 32"),
        (0x57000007, "tail_check local 7"),
        (0x59000000, "tail_check stack"),
        (0x5a000007, "tail_call.placed local 7"),
        (0x5c000000, "tail_call.placed stack"),
        (0x17000046, "return.placed 70"),
        (0x04800000, "i32.const -8388608"),
        (0x057fffff, "i64.const 8388607"),
        (0x24fffff8, "global.get.direct width=8, offset=8388600"),
        (0x8001ffff, "i32.atomic.load8_u mem=1, offset=65535"),
        (0x90ffffff, "i32.atomic.rmw.add mem=255, offset=65535"),
        (0xbe000000, "i64.atomic.rmw.cmpxchg mem=0, offset=0"),
        (0xc2fff123, "memory.copy dst_mem=4095, src_mem=291"),
        (0xc3001fff, "memory.init mem=1, data=4095"),
    ] {
        assert!(validate_word(word, DEFAULT_FEATURES), "{word:#010x}");
        assert_eq!(
            disassemble(word, 0x1000, &BTreeMap::new()),
            name,
            "{word:#010x}"
        );
    }
}

/// Every numeric selector is checked against every low feature mask, including reserved padding.
#[test]
fn numeric_selector_spaces_are_exact_and_feature_gated() {
    for selector in 0..=255 {
        let int = matches!(selector, 0x45..=0x5a | 0x67..=0x8a | 0xa7 | 0xac..=0xad | 0xc0..=0xc4);
        let div = matches!(selector, 0x6d..=0x70 | 0x7f..=0x82);
        let fp = matches!(selector, 0x5b..=0x66 | 0x8b..=0xa6 | 0xa8..=0xab | 0xae..=0xbb);
        for (op, admitted, required) in [
            (8, int, if div { 2 } else { 0 }),
            (9, fp, 4),
            (10, selector < 8, 4),
        ] {
            let word = op << 24 | selector << 16;
            for bits in 0..16 {
                assert_eq!(
                    validate_word(word, bits),
                    admitted && bits & required == required,
                    "{word:#010x}, features {bits:#x}"
                );
            }
            assert!(!validate_word(word | 1, DEFAULT_FEATURES));
            assert!(!validate_word(word | 0x8000, DEFAULT_FEATURES));
        }
    }
    for (word, name) in [
        (0x086a0000, "i32.add"),
        (0x09a00000, "f64.add"),
        (0x08820000, "i64.rem_u"),
        (0x09bb0000, "f64.promote_f32"),
        (0x0a070000, "i64.trunc_sat_f64_u"),
    ] {
        assert_eq!(disassemble(word, 0, &BTreeMap::new()), name);
    }
}

/// Exhaustive system selector/form pairs prevent reserved encodings from acquiring meanings.
#[test]
fn system_forms_use_only_assigned_selectors_and_field_values() {
    for selector in 0..=255 {
        for low in 0..=0xffff {
            let expected = match selector {
                0 | 1 | 3 | 0x14 => low == 0,
                0x30 => {
                    matches!(low, 1..=4 | 0x10..=0x13 | 0x20..=0x23 | 0x30..=0x34 | 0x40..=0x44 | 0x50..=0x51 | 0x60..=0x61)
                }
                0x31 => low <= 4,
                0x32 => low <= 5,
                0x33 => low <= 7,
                _ => false,
            };
            let word = 0xe0000000 | selector << 16 | low;
            assert_eq!(validate_word(word, 0), expected, "{word:#010x}");
        }
    }
    for (word, name) in [
        (0xe0000000, "wait"),
        (0xe0140000, "cpu.info"),
        (0xe0300061, "device.withdraw"),
        (0xe0310004, "irq.retry"),
        (0xe0320005, "event.read instance"),
        (0xe0330007, "device.write64"),
    ] {
        assert_eq!(disassemble(word, 0, &BTreeMap::new()), name);
    }
}

/// A local access retains its word bits through hex and little-endian byte transport.
#[test]
fn local_get_example_round_trips() {
    let word = decode_hex_word("0x20000007").unwrap();
    assert_eq!(encode_hex_word(word), "0x20000007");
    assert_eq!(decode_hex_word("20000007"), Some(word));
    assert_eq!(
        encode_words_le(&[word, 0x04ff_fff9]),
        [7, 0, 0, 0x20, 0xf9, 0xff, 0xff, 4]
    );
    assert_eq!(
        decode_words_le(&[7, 0, 0, 0x20, 0xf9, 0xff, 0xff, 4]),
        Some(vec![word, 0x04ff_fff9])
    );
    assert!(validate_word(word, DEFAULT_FEATURES));
    assert_eq!(disassemble(word, 0, &BTreeMap::new()), "local.get 7");
}

/// Transport accepts structurally complete raw words even when instruction validation rejects them.
#[test]
fn transport_rejects_malformed_words_without_validating_opcodes() {
    for invalid in [
        "",
        "0x",
        "0x1",
        "012345678",
        " 20000007",
        "+2000000",
        "2000000g",
        "２００００００７",
    ] {
        assert_eq!(decode_hex_word(invalid), None, "{invalid}");
    }
    assert_eq!(decode_hex_word("0XFFFFFFFF"), Some(u32::MAX));
    assert_eq!(decode_words_le(&[0xff; 4]), Some(vec![u32::MAX]));
    assert_eq!(decode_words_le(&[0; 5]), None);
    assert_eq!(decode_words_le(&[]), Some(vec![]));
    assert!(!validate_word(u32::MAX, DEFAULT_FEATURES));
    assert_eq!(
        disassemble(u32::MAX, 0, &BTreeMap::new()),
        ".word 0xffffffff ; illegal"
    );
}
