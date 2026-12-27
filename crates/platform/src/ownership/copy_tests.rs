//! Copy regressions for hidden aliases, revocation and recycled backing.

use super::*;

/// A suspended borrower's staged copy cannot write into RAM reassigned after owner death.
#[test]
fn terminated_owner_reclaim_cannot_retarget_an_outstanding_copy() {
    let mut s = Ownership::new(2);
    let old = s.provision_domain().unwrap();
    let borrower = s.provision_domain().unwrap();
    let manager = s.provision_domain().unwrap();
    s.provision_retirement_scope(manager, old).unwrap();
    let src = s
        .create_memory(borrower, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let sb = s.bind_memory(borrower, src, Rights::RW).unwrap();
    s.store(borrower, sb, 0, 0, Width::B1, false, 44).unwrap();
    let dst = s
        .create_memory(old, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let w = s.create_window(borrower, AddressWidth::I32, 1).unwrap();
    let db = s.bind_window(borrower, w, Rights::WRITE).unwrap();
    let g = s.issue(old, dst, 0, 1, borrower, Rights::WRITE).unwrap();
    s.map_window(borrower, w, 0, g, 0, 1, Rights::WRITE)
        .unwrap();
    let CopyStart::Pending(copy) = s.begin_copy(borrower, db, 0, sb, 0, 1).unwrap() else {
        panic!()
    };
    assert_eq!(s.step_copy(borrower, copy), Ok(CopyStep::Staging));
    s.set_suspended(borrower, true).unwrap();
    s.terminate(manager, old).unwrap();
    s.reclaim(manager, old).unwrap();
    let new = s
        .create_memory(manager, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let fresh = s.bind_memory(manager, new, Rights::READ).unwrap();
    s.set_suspended(borrower, false).unwrap();
    let Err(CopyError::Access {
        side: CopySide::Destination,
        fault,
        committed: 0,
    }) = s.step_copy(borrower, copy)
    else {
        panic!()
    };
    assert_eq!(fault.cause, 0x24);
    assert_eq!(s.load(manager, fresh, 0, 0, Width::B1, false), Ok(0));
}

/// Drive a successful copy through all staging and writing quanta for alias tests.
fn finish(s: &mut Ownership, actor: DomainId, copy: CopyStart) {
    let CopyStart::Pending(copy) = copy else {
        return;
    };
    while s.step_copy(actor, copy).unwrap() != CopyStep::Complete {}
}

/// Full source staging preserves a page swap even when window mappings hide overlap.
#[test]
fn hidden_alias_copy_swaps_pages_and_handles_duplicate_destinations() {
    let mut s = Ownership::new(2);
    let a = s.provision_domain().unwrap();
    let b = s.provision_domain().unwrap();
    let p = PAGE_BYTES as u64;
    let m = s.create_memory(a, AddressWidth::I32, 2, 2, false).unwrap();
    let own = s.bind_memory(a, m, Rights::RW).unwrap();
    let g = s.issue(a, m, 0, 2, b, Rights::RW).unwrap();
    let src = s.create_window(b, AddressWidth::I32, 2).unwrap();
    let dst = s.create_window(b, AddressWidth::I32, 2).unwrap();
    let sb = s.bind_window(b, src, Rights::READ).unwrap();
    let db = s.bind_window(b, dst, Rights::WRITE).unwrap();
    s.map_window(b, src, 0, g, 0, 2, Rights::READ).unwrap();
    s.map_window(b, dst, 0, g, 1, 1, Rights::WRITE).unwrap();
    s.map_window(b, dst, 1, g, 0, 1, Rights::WRITE).unwrap();
    for off in [0, 256, p - 1] {
        s.store(a, own, off, 0, Width::B1, false, 12).unwrap();
        s.store(a, own, p + off, 0, Width::B1, false, 31).unwrap();
    }
    let copy = s.begin_copy(b, db, 0, sb, 0, 2 * p).unwrap();
    finish(&mut s, b, copy);
    for off in [0, 256, p - 1] {
        assert_eq!(s.load(a, own, off, 0, Width::B1, false), Ok(31));
        assert_eq!(s.load(a, own, p + off, 0, Width::B1, false), Ok(12));
    }
    s.release_slot(b, dst, 0, g).unwrap();
    s.map_window(b, dst, 0, g, 0, 1, Rights::WRITE).unwrap();
    let copy = s.begin_copy(b, db, 0, sb, 0, 2 * p).unwrap();
    finish(&mut s, b, copy);
    for off in [0, 256, p - 1] {
        assert!([12, 31].contains(&s.load(a, own, off, 0, Width::B1, false).unwrap()));
    }
}

/// A destination fault consumes the ticket and preserves later edits to its written prefix.
#[test]
fn progressive_copy_does_not_replay_committed_chunk_after_revocation() {
    let mut s = Ownership::new(2);
    let owner = s.provision_domain().unwrap();
    let borrower = s.provision_domain().unwrap();
    let src = s
        .create_memory(borrower, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let sb = s.bind_memory(borrower, src, Rights::RW).unwrap();
    let dst = s
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let owner_dst = s.bind_memory(owner, dst, Rights::RW).unwrap();
    let w = s.create_window(borrower, AddressWidth::I32, 1).unwrap();
    let db = s.bind_window(borrower, w, Rights::WRITE).unwrap();
    let g = s.issue(owner, dst, 0, 1, borrower, Rights::WRITE).unwrap();
    s.map_window(borrower, w, 0, g, 0, 1, Rights::WRITE)
        .unwrap();
    s.store(borrower, sb, 0, 0, Width::B1, false, 5).unwrap();
    s.store(borrower, sb, 256, 0, Width::B1, false, 6).unwrap();
    let CopyStart::Pending(copy) = s.begin_copy(borrower, db, 0, sb, 0, 512).unwrap() else {
        panic!()
    };
    assert_eq!(s.release_slot(borrower, w, 0, g), Err(Unavailable));
    assert_eq!(s.step_copy(owner, copy), Err(CopyError::Unavailable));
    assert_eq!(s.step_copy(borrower, copy), Ok(CopyStep::Staging));
    assert_eq!(s.step_copy(borrower, copy), Ok(CopyStep::Staging));
    assert_eq!(
        s.step_copy(borrower, copy),
        Ok(CopyStep::Writing { committed: 256 })
    );
    assert_eq!(s.load(owner, owner_dst, 0, 0, Width::B1, false), Ok(5));
    s.store(owner, owner_dst, 0, 0, Width::B1, false, 90)
        .unwrap();
    s.revoke(owner, g).unwrap();
    let Err(CopyError::Access {
        side: CopySide::Destination,
        fault,
        committed: 256,
    }) = s.step_copy(borrower, copy)
    else {
        panic!()
    };
    assert_eq!(
        (fault.cause, fault.address, fault.retryable),
        (0x24, 256, false)
    );
    assert_eq!(s.step_copy(borrower, copy), Err(CopyError::Unavailable));
    assert_eq!(s.load(owner, owner_dst, 0, 0, Width::B1, false), Ok(90));
    assert_eq!(s.load(owner, owner_dst, 256, 0, Width::B1, false), Ok(0));
    s.release_slot(borrower, w, 0, g).unwrap();
}

/// Range faults precede permission faults, while valid empty copies access no data.
#[test]
fn copy_preflights_both_ranges_and_empty_copy_needs_no_permissions() {
    let mut s = Ownership::new(1);
    let a = s.provision_domain().unwrap();
    let p = PAGE_BYTES as u64;
    let m = s.create_memory(a, AddressWidth::I32, 1, 1, false).unwrap();
    let ro = s.bind_memory(a, m, Rights::READ).unwrap();
    let wo = s.bind_memory(a, m, Rights::WRITE).unwrap();
    assert_eq!(s.begin_copy(a, ro, p, wo, p, 0), Ok(CopyStart::Complete));
    let Err(CopyError::Access {
        side: CopySide::Source,
        fault,
        committed: 0,
    }) = s.begin_copy(a, ro, p + 1, wo, p + 2, 0)
    else {
        panic!()
    };
    assert_eq!((fault.cause, fault.address), (0x20, p + 2));
    let Err(CopyError::Access {
        side: CopySide::Destination,
        fault,
        committed: 0,
    }) = s.begin_copy(a, wo, p - 1, wo, 0, 2)
    else {
        panic!()
    };
    assert_eq!(fault.cause, 0x20); // destination bounds before source permissions
    let Err(CopyError::Access {
        side: CopySide::Destination,
        fault,
        committed: 0,
    }) = s.begin_copy(a, ro, 0, ro, 0, 1)
    else {
        panic!()
    };
    assert_eq!(fault.cause, 0x21); // an identical nonempty range is not a no-op
}
