//! Boot-format rejection ordering and reset-time provisioning regressions.

use super::boot::*;
use super::{Devices, Stop};
use std::{cell::Cell, ops::Range};

/// Fixture controller base, immediately after the fixed control bank.
const CONTROLLER: u64 = 0x8000_0000_0001_0000;
/// Fixture timer base, beyond the controller's discovery and source pages.
const TIMER: u64 = 0x8000_0000_0003_0000;
/// Trusted two-source placement used to check the fixture's advertised banks.
const PLACEMENT: BootPlacement = BootPlacement {
    controller_base: CONTROLLER,
    timer_base: TIMER,
    timer_source: 0,
    max_source_id: 1,
};
/// Aligned fixture descriptor address, disjoint from code, module and stacks.
const DESCRIPTOR_ADDRESS: u64 = 0x8000;

/// Write a little-endian fixture word at a byte offset.
fn store(buf: &mut [u8], offset: usize, value: u64) {
    buf[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// Build binding-0 bytes with a version-2 header, extended map strides and opaque payload.
fn fixture() -> Vec<u8> {
    let mut info = vec![0; 4096];
    info[64..72].copy_from_slice(b"WASMBOOT");
    for (field, value) in [
        (8, (2 << 32) + 1),
        (16, 256),
        (64, CONTROLLER),
        (72, TIMER),
        (80, 0),
        (128, 320),
        (136, 3),
        (144, 64),
        (192, 701),
        (200, 4),
    ] {
        store(&mut info, 64 + field, value);
    }
    for (i, (base, len, attrs)) in [
        (0, 0x10000, 2),
        (0x10000, 0x4000, 0x201),
        (1 << 63, 0x40000, 3),
    ]
    .into_iter()
    .enumerate()
    {
        for (j, value) in [base, len, attrs].into_iter().enumerate() {
            store(&mut info, 320 + i * 64 + j * 8, value);
        }
    }
    info[701..705].copy_from_slice(b"cold");
    info
}

/// Supply trusted disjoint stack extents and a header offset in the first operand slot.
fn provision() -> BootProvision {
    BootProvision {
        descriptor_address: DESCRIPTOR_ADDRESS,
        pc: 0x1000,
        mcp: 0x2000,
        operand: 0x10000..0x10100,
        call: 0x11000..0x11100,
        context: 5,
        header_offset: 64,
    }
}

/// Encode the exact provisioned entry with one operand word and an empty call stack.
fn descriptor(p: &BootProvision) -> [u8; 128] {
    let mut bytes = [0; 128];
    for (i, value) in [
        p.pc,
        p.mcp,
        p.operand.start + 8,
        p.operand.start,
        p.operand.start,
        p.operand.end,
        p.call.start,
        p.call.start,
        p.call.end,
        p.context,
    ]
    .into_iter()
    .enumerate()
    {
        store(&mut bytes, 8 * i, value);
    }
    bytes
}

/// Translate fixture binding offsets into contiguous low-RAM backing.
fn phys(r: Range<u64>) -> Option<u64> {
    Some(0x4000 + r.start)
}

/// Header validation respects full strides and rejects malformed or aliased backing extents.
#[test]
fn header_uses_binding_offsets_validates_full_strides_and_rejects_bad_extents() {
    let mut info = fixture();
    let header = validate_header(&info, 64, PLACEMENT, phys).unwrap();
    assert_eq!(header.data(), b"cold");
    assert_eq!(header.regions().count(), 3);
    info[701..705].copy_from_slice(b"warm");
    assert_eq!(
        validate_header(&info, 64, PLACEMENT, phys).unwrap().data(),
        b"warm"
    );
    for (offset, bad) in [
        (72, 1 << 32),
        (80, 128),
        (128, TIMER),
        (144, 2),
        (192, 321),
        (200, u64::MAX),
        (208, 31),
        (256, 511),
        (264, u64::MAX),
        (328, 0),
        (384, 0x8000),
        (456, 0x30000),
    ] {
        let mut bad_info = info.clone();
        store(&mut bad_info, offset, bad);
        assert!(
            validate_header(&bad_info, 64, PLACEMENT, phys).is_err(),
            "field at {offset:#x}"
        );
    }
    assert!(
        validate_header(&info, 64, PLACEMENT, |r| if r.start == 701 {
            Some(CONTROLLER)
        } else {
            phys(r)
        })
        .is_err()
    );
    assert!(
        validate_header(&info, 64, PLACEMENT, |r| if r.start == 701 {
            Some(0x4040)
        } else {
            phys(r)
        })
        .is_err()
    );
    assert!(
        validate_header(&info, 64, PLACEMENT, |r| if r.start == 701 {
            Some(0x10000)
        } else {
            phys(r)
        })
        .is_ok()
    );
}

/// Bad addresses cause no read, and later failures distinguish snapshot access from state.
#[test]
fn reset_descriptor_checks_address_reads_then_structure_in_order() {
    let p = provision();
    let good = descriptor(&p);
    let reads = Cell::new(0);
    assert_eq!(
        validate_descriptor(DESCRIPTOR_ADDRESS + 1, &p, |_, _| {
            reads.set(1);
            true
        }),
        Err(BootError::DescriptorAddress)
    );
    assert_eq!(reads.get(), 0);
    assert_eq!(
        validate_descriptor(DESCRIPTOR_ADDRESS, &p, |_, _| false),
        Err(BootError::DescriptorRead)
    );
    let check = |desc: &[u8; 128], slot: u64, p: &BootProvision| {
        validate_descriptor(DESCRIPTOR_ADDRESS, p, |address, buf| {
            if address == DESCRIPTOR_ADDRESS {
                buf.copy_from_slice(desc);
            } else {
                assert_eq!(address, p.operand.start);
                buf.copy_from_slice(&slot.to_le_bytes());
            }
            true
        })
    };
    assert_eq!(check(&good, 64, &p).unwrap().context, 5);
    assert_eq!(check(&good, 128, &p), Err(BootError::State));
    for at in [0, 8, 16, 24, 32, 40, 48, 56, 64, 72, 80, 120] {
        let mut wrong = good;
        store(&mut wrong, at, u64::MAX);
        assert_eq!(check(&wrong, 64, &p), Err(BootError::State));
    }
    let mut overlap = provision();
    overlap.call = 0x10008..0x10100;
    assert_eq!(
        check(&descriptor(&overlap), 64, &overlap),
        Err(BootError::State)
    );
}

/// Stale reset state contains the core; a fresh descriptor uses current provisioning and data.
#[test]
fn boot_failure_contains_core_before_issue_and_warm_boot_uses_current_provision() {
    let mut d = Devices::new(2, 0).unwrap();
    let old = provision();
    let old_desc = descriptor(&old);
    let info = fixture();
    let mut new = provision();
    new.context += 1;
    new.pc += 4;
    let new_desc = descriptor(&new);
    let read = |desc: [u8; 128]| {
        move |address: u64, buf: &mut [u8]| {
            if address == DESCRIPTOR_ADDRESS {
                buf.copy_from_slice(&desc);
            } else {
                buf.copy_from_slice(&64_u64.to_le_bytes());
            }
            true
        }
    };
    let placement = (CONTROLLER, TIMER);
    assert_eq!(
        d.check_boot(
            DESCRIPTOR_ADDRESS,
            &old,
            read(old_desc),
            &info,
            placement,
            phys
        )
        .unwrap()
        .0
        .pc,
        old.pc
    );
    d.reset_core();
    assert!(
        d.check_boot(
            DESCRIPTOR_ADDRESS,
            &new,
            read(old_desc),
            &info,
            placement,
            phys
        )
        .is_err()
    );
    assert_eq!(d.stop(), Some(Stop::Fatal(0x0a)));
    assert_eq!(d.exchange_ie(true, 1), None);
    assert_eq!(d.claim(true), None);
    d.reset_core();
    let mut warm = info;
    warm[701..705].copy_from_slice(b"warm");
    let (entry, header) = d
        .check_boot(
            DESCRIPTOR_ADDRESS,
            &new,
            read(new_desc),
            &warm,
            placement,
            phys,
        )
        .unwrap();
    assert_eq!(entry.pc, new.pc);
    assert_eq!(header.data(), b"warm");
}
