//! Ownership invariants across aliasing, wait ordering and backing retirement.

use super::*;

/// Growth updates every owner view without filling old holes or changing fixed windows.
#[test]
fn growth_publishes_only_a_zeroed_suffix_and_windows_have_fixed_size() {
    let mut s = Ownership::new(2);
    let owner = s.provision_domain().unwrap();
    let memory = s
        .create_memory(owner, AddressWidth::I32, 1, 3, true)
        .unwrap();
    let a = s.bind_memory(owner, memory, Rights::RW).unwrap();
    let b = s.bind_memory(owner, memory, Rights::READ).unwrap();
    let p = PAGE_BYTES as u64;
    s.store(owner, a, 0, 0, Width::B1, false, 13).unwrap();
    assert_eq!(s.grow(owner, a, 1), Ok(1));
    assert_eq!(s.size(owner, b), Ok(2));
    assert_eq!(s.load(owner, b, p, 0, Width::B1, false), Ok(0));
    assert_eq!(s.load(owner, b, 0, 0, Width::B1, false), Ok(13));
    assert_eq!(s.publish_growth(owner, memory, 1, 2), Err(Unavailable));
    assert_eq!(s.grow(owner, a, 1), Ok(u32::MAX.into()));
    assert_eq!(s.size(owner, a), Ok(2));
    s.surrender(owner, memory, 0).unwrap();
    assert_eq!(s.grow(owner, a, 1), Ok(2));
    assert_eq!(s.load(owner, b, 2 * p, 0, Width::B1, false), Ok(0));
    assert_eq!(
        s.load(owner, b, 0, 0, Width::B1, false).unwrap_err().cause,
        0x22
    );
    let window = s.create_window(owner, AddressWidth::I64, 1).unwrap();
    let w = s.bind_window(owner, window, Rights::RW).unwrap();
    assert_eq!(s.grow(owner, w, 0), Ok(1));
    assert_eq!(s.grow(owner, w, 1), Ok(u64::MAX));
    assert_eq!(s.size(owner, w), Ok(1));
}

/// Only the wait's holder can abandon it, after which notification and surrender see no reference.
#[test]
fn abandoning_a_wait_retires_its_reference_without_spending_a_wake() {
    let mut s = Ownership::new(1);
    let a = s.provision_domain().unwrap();
    let b = s.provision_domain().unwrap();
    let m = s.create_memory(a, AddressWidth::I32, 1, 1, true).unwrap();
    let binding = s.bind_memory(a, m, Rights::RW).unwrap();
    let WaitStart::Pending(id) = s.wait(a, binding, 0, WaitWidth::I32, 0, -1).unwrap() else {
        panic!()
    };
    assert_eq!(s.abandon_wait(b, id), Err(Unavailable));
    assert_eq!(s.abandon_wait(a, id), Ok(()));
    assert_eq!(s.notify(a, binding, 0, 1), Ok(0));
    assert_eq!(s.take_wait(a, id), Err(Unavailable));
    s.surrender(a, m, 0).unwrap();
}

/// The first serialized event wins across aliases, even while a waiter is suspended.
#[test]
fn wait_grant_cutoff_and_notify_commit_in_either_order() {
    for revoke_first in [true, false] {
        let mut s = Ownership::new(1);
        let owner = s.provision_domain().unwrap();
        let a = s.provision_domain().unwrap();
        let b = s.provision_domain().unwrap();
        let m = s
            .create_memory(owner, AddressWidth::I32, 1, 1, true)
            .unwrap();
        let notify = s.bind_memory(owner, m, Rights::WRITE).unwrap();
        let g1 = s.issue(owner, m, 0, 1, a, Rights::READ).unwrap();
        let g2 = s.issue(owner, m, 0, 1, b, Rights::READ).unwrap();
        let wa = s.create_window(a, AddressWidth::I32, 2).unwrap();
        let wb = s.create_window(b, AddressWidth::I32, 1).unwrap();
        let ba = s.bind_window(a, wa, Rights::READ).unwrap();
        let bb = s.bind_window(b, wb, Rights::READ).unwrap();
        let p = PAGE_BYTES as u64;
        s.map_window(a, wa, 1, g1, 0, 1, Rights::READ).unwrap();
        s.map_window(b, wb, 0, g2, 0, 1, Rights::READ).unwrap();
        let WaitStart::Pending(first) = s.wait(a, ba, p + 8, WaitWidth::I64, 0, -1).unwrap() else {
            panic!()
        };
        let WaitStart::Pending(second) = s.wait(b, bb, 8, WaitWidth::I32, 0, 50).unwrap() else {
            panic!()
        };
        assert_eq!(s.release_slot(a, wa, 1, g1), Err(Unavailable));
        s.set_suspended(a, true).unwrap();
        if revoke_first {
            s.revoke(owner, g1).unwrap();
        }
        assert_eq!(s.notify(owner, notify, 8, 1), Ok(1));
        if !revoke_first {
            s.revoke(owner, g1).unwrap();
        }
        assert!(s.ready_waits().any(|id| id == first));
        assert_eq!(s.take_wait(b, first), Err(Unavailable));
        s.set_suspended(a, false).unwrap();
        let outcome = s.take_wait(a, first).unwrap().unwrap();
        if revoke_first {
            let WaitOutcome::GrantRevoked(f) = outcome else {
                panic!("{outcome:?}")
            };
            assert_eq!((f.cause, f.address, f.retryable), (0x24, p + 8, false));
            assert_eq!(s.take_wait(b, second), Ok(Some(WaitOutcome::Notified)));
        } else {
            assert_eq!(outcome, WaitOutcome::Notified);
            assert_eq!(s.take_wait(b, second), Ok(None));
            s.advance_time(50).unwrap();
            assert_eq!(s.notify(owner, notify, 8, 1), Ok(0));
            assert_eq!(s.take_wait(b, second), Ok(Some(WaitOutcome::TimedOut)));
        }
        assert_eq!(s.take_wait(a, first), Err(Unavailable));
        assert_eq!(
            s.load(a, ba, p + 8, 0, Width::B8, true).unwrap_err().cause,
            0x24
        );
    }
}

/// Mismatch beats zero timeout, and only unresolved owner waits block surrender.
#[test]
fn wait_compares_before_zero_timeout_and_owner_must_quiesce() {
    let mut s = Ownership::new(1);
    let a = s.provision_domain().unwrap();
    let m = s.create_memory(a, AddressWidth::I32, 1, 1, true).unwrap();
    let b = s.bind_memory(a, m, Rights::RW).unwrap();
    assert_eq!(
        s.wait(a, b, 0, WaitWidth::I32, 1, 0),
        Ok(WaitStart::Ready(WaitOutcome::Mismatch))
    );
    assert_eq!(
        s.wait(a, b, 0, WaitWidth::I32, 0, 0),
        Ok(WaitStart::Ready(WaitOutcome::TimedOut))
    );
    assert_eq!(s.notify(a, b, 0, 1), Ok(0));
    let WaitStart::Pending(id) = s.wait(a, b, 0, WaitWidth::I32, 0, 1).unwrap() else {
        panic!()
    };
    assert_eq!(s.surrender(a, m, 0), Err(Unavailable));
    s.advance_time(1).unwrap();
    assert_eq!(s.take_wait(a, id), Ok(Some(WaitOutcome::TimedOut)));
    s.surrender(a, m, 0).unwrap();
}

/// Narrow updates truncate comparisons and preserve adjacent bytes without pooling alias rights.
#[test]
fn narrow_rmw_is_serialized_across_aliases_without_combining_rights() {
    let mut s = Ownership::new(1);
    let a = s.provision_domain().unwrap();
    let m = s.create_memory(a, AddressWidth::I32, 1, 1, true).unwrap();
    let rw = s.bind_memory(a, m, Rights::RW).unwrap();
    let ro = s.bind_memory(a, m, Rights::READ).unwrap();
    let wo = s.bind_memory(a, m, Rights::WRITE).unwrap();
    s.store(a, wo, 4, 0, Width::B2, true, 0x77ff).unwrap();
    for b in [ro, wo] {
        assert_eq!(
            s.atomic_rmw(a, b, 4, 0, Width::B1, Rmw::Add(1))
                .unwrap_err()
                .cause,
            0x21
        );
    }
    assert_eq!(s.atomic_rmw(a, rw, 4, 0, Width::B1, Rmw::Add(2)), Ok(255));
    assert_eq!(
        s.atomic_rmw(
            a,
            rw,
            4,
            0,
            Width::B1,
            Rmw::CompareExchange {
                expected: 255,
                replacement: 7
            }
        ),
        Ok(1)
    );
    assert_eq!(
        s.atomic_rmw(
            a,
            rw,
            4,
            0,
            Width::B1,
            Rmw::CompareExchange {
                expected: 257,
                replacement: 9
            }
        ),
        Ok(1)
    );
    s.atomic_fence(a).unwrap();
    assert_eq!(s.load(a, ro, 4, 0, Width::B2, true), Ok(0x7709));
}

/// Intermediary death preserves descendants, but root withdrawal closes only its grant family.
#[test]
fn grant_lifetime_is_original_not_intermediary_or_slot() {
    let mut s = Ownership::new(2);
    let owner = s.provision_domain().unwrap();
    let mid = s.provision_domain().unwrap();
    let recv = s.provision_domain().unwrap();
    let manager = s.provision_domain().unwrap();
    s.provision_retirement_scope(manager, mid).unwrap();
    s.provision_retirement_scope(manager, owner).unwrap();
    let m = s
        .create_memory(owner, AddressWidth::I32, 2, 2, true)
        .unwrap();
    let own = s.bind_memory(owner, m, Rights::RW).unwrap();
    let w = s.create_window(recv, AddressWidth::I32, 3).unwrap();
    let b = s.bind_window(recv, w, Rights::RW).unwrap();
    let g = s.issue(owner, m, 0, 2, mid, Rights::READ).unwrap();
    assert_eq!(
        s.delegate(mid, g, 1, 2, recv, Rights::READ),
        Err(Unavailable)
    );
    assert_eq!(s.delegate(mid, g, 1, 1, recv, Rights::RW), Err(Unavailable));
    let d = s.delegate(mid, g, 1, 1, recv, Rights::READ).unwrap();
    let independent = s.issue(owner, m, 1, 1, recv, Rights::WRITE).unwrap();
    s.map_window(recv, w, 0, d, 1, 1, Rights::READ).unwrap();
    s.map_window(recv, w, 1, independent, 1, 1, Rights::WRITE)
        .unwrap();
    s.map_window(recv, w, 2, independent, 1, 1, Rights::WRITE)
        .unwrap();
    s.terminate(manager, mid).unwrap();
    let p = PAGE_BYTES as u64;
    s.store(recv, b, p, 0, Width::B1, false, 71).unwrap();
    assert_eq!(s.load(recv, b, 0, 0, Width::B1, false), Ok(71));
    assert_eq!(
        s.load(recv, b, p, 0, Width::B1, false).unwrap_err().cause,
        0x22
    );
    assert_eq!(
        s.store(recv, b, 0, 0, Width::B1, false, 0)
            .unwrap_err()
            .cause,
        0x22
    );
    assert_eq!(s.revoke(owner, d), Err(Unavailable));
    s.revoke(owner, g).unwrap();
    assert_eq!(
        s.load(recv, b, 0, 0, Width::B1, false).unwrap_err().cause,
        0x24
    );
    assert_eq!(
        s.map_window(recv, w, 0, independent, 1, 1, Rights::WRITE),
        Err(Unavailable)
    );
    assert_eq!(s.release_slot(recv, w, 0, independent), Err(Unavailable));
    s.release_slot(recv, w, 0, d).unwrap();
    s.store(recv, b, 2 * p, 0, Width::B1, false, 23).unwrap();
    assert_eq!(s.load(owner, own, p, 0, Width::B1, false), Ok(23));
    s.terminate(manager, owner).unwrap();
    assert_eq!(
        s.store(recv, b, p, 0, Width::B1, false, 0)
            .unwrap_err()
            .cause,
        0x24
    );
    assert_eq!(s.size(recv, b), Ok(3));
}

/// Suspension cannot authorize reclaim; terminated backing is cleared before a fresh owner sees it.
#[test]
fn termination_and_clear_precede_reassignment() {
    let mut s = Ownership::new(1);
    let owner = s.provision_domain().unwrap();
    let mgr = s.provision_domain().unwrap();
    let m = s
        .create_memory(owner, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let b = s.bind_memory(owner, m, Rights::RW).unwrap();
    s.store(owner, b, 0, 0, Width::B1, false, 99).unwrap();
    assert_eq!(s.terminate(mgr, owner), Err(Unavailable));
    s.provision_retirement_scope(mgr, owner).unwrap();
    let version = s.mapping_version(owner, m).unwrap();
    assert_eq!(s.publish_remap(mgr, m, version, 0), Err(Unavailable));
    s.set_suspended(owner, true).unwrap();
    assert_eq!(s.reclaim(mgr, owner), Err(Unavailable));
    assert_eq!(
        s.create_memory(mgr, AddressWidth::I32, 1, 1, false),
        Err(Unavailable)
    );
    s.terminate(mgr, owner).unwrap();
    assert_eq!(s.set_suspended(owner, false), Err(Unavailable));
    // Termination has closed access; reclamation is a separate checked step.
    assert_eq!(
        s.create_memory(mgr, AddressWidth::I32, 1, 1, false),
        Err(Unavailable)
    );
    s.reclaim(mgr, owner).unwrap();
    let replacement = s
        .create_memory(mgr, AddressWidth::I32, 1, 1, false)
        .unwrap();
    assert_ne!(replacement, m);
    assert_eq!(s.bind_memory(mgr, m, Rights::READ), Err(Unavailable));
    let b2 = s.bind_memory(mgr, replacement, Rights::READ).unwrap();
    assert_eq!(s.load(mgr, b2, 0, 0, Width::B1, false), Ok(0));
}

/// Root grant coverage pins pages, and exhausted reacquisition leaves other pages unchanged.
#[test]
fn surrender_conflicts_with_original_run_and_failed_reacquire_is_local() {
    let mut s = Ownership::new(2);
    let owner = s.provision_domain().unwrap();
    let peer = s.provision_domain().unwrap();
    let m = s
        .create_memory(owner, AddressWidth::I32, 2, 2, true)
        .unwrap();
    let b = s.bind_memory(owner, m, Rights::RW).unwrap();
    let g = s.issue(owner, m, 0, 2, peer, Rights::RW).unwrap();
    let w = s.create_window(peer, AddressWidth::I32, 2).unwrap();
    s.map_window(peer, w, 0, g, 0, 2, Rights::RW).unwrap();
    assert_eq!(s.surrender(owner, m, 0), Err(Unavailable));
    s.revoke(owner, g).unwrap();
    s.surrender(owner, m, 0).unwrap();
    assert_eq!(s.issue(owner, m, 0, 2, peer, Rights::RW), Err(Unavailable));
    s.surrender(owner, m, 1).unwrap();
    s.reacquire(owner, m, 0).unwrap();
    s.create_memory(peer, AddressWidth::I32, 1, 1, false)
        .unwrap();
    assert_eq!(s.reacquire(owner, m, 1), Err(Unavailable));
    assert_eq!(s.size(owner, b), Ok(2));
    assert_eq!(s.load(owner, b, 0, 0, Width::B1, false), Ok(0));
    assert_eq!(
        s.load(owner, b, PAGE_BYTES as u64, 0, Width::B1, false)
            .unwrap_err()
            .cause,
        0x22
    );
}

/// Physical relocation preserves borrowed bytes while invalidating the old optimistic guard.
#[test]
fn published_remap_preserves_original_aliases_and_version() {
    let mut s = Ownership::new(2);
    let owner = s.provision_domain().unwrap();
    let peer = s.provision_domain().unwrap();
    let m = s
        .create_memory(owner, AddressWidth::I32, 1, 1, true)
        .unwrap();
    let b = s.bind_memory(owner, m, Rights::RW).unwrap();
    s.store(owner, b, 15, 0, Width::B1, false, 87).unwrap();
    let g = s.issue(owner, m, 0, 1, peer, Rights::RW).unwrap();
    let w = s.create_window(peer, AddressWidth::I32, 1).unwrap();
    s.map_window(peer, w, 0, g, 0, 1, Rights::RW).unwrap();
    let alias = s.bind_window(peer, w, Rights::READ).unwrap();
    let old = s.mapping_version(owner, m).unwrap();
    let current = s.publish_remap(owner, m, old, 0).unwrap();
    assert_ne!(old, current);
    assert_eq!(s.publish_remap(owner, m, old, 0), Err(Unavailable));
    assert_eq!(s.load(peer, alias, 15, 0, Width::B1, false), Ok(87));
}

/// Split-store faults leave the lower page untouched, with alignment checked before backing.
#[test]
fn split_store_preflights_both_pages_in_address_order() {
    let mut s = Ownership::new(2);
    let owner = s.provision_domain().unwrap();
    let mem = s
        .create_memory(owner, AddressWidth::I32, 2, 2, true)
        .unwrap();
    let b = s.bind_memory(owner, mem, Rights::RW).unwrap();
    s.store(owner, b, 0xfffc, 0, Width::B4, false, 0x1234)
        .unwrap();
    s.surrender(owner, mem, 1).unwrap();
    let e = s
        .store(owner, b, 0xfffc, 0, Width::B8, false, 0)
        .unwrap_err();
    assert_eq!((e.cause, e.address), (0x22, 0x10000));
    assert_eq!(
        s.load(owner, b, 0xfffc, 0, Width::B4, false).unwrap(),
        0x1234
    );
    s.surrender(owner, mem, 0).unwrap();
    let e = s
        .store(owner, b, 0xfffc, 0, Width::B8, false, 0)
        .unwrap_err();
    assert_eq!((e.cause, e.address), (0x22, 0xfffc));
    let e = s
        .store(owner, b, 0xfffc, 0, Width::B8, true, 0)
        .unwrap_err();
    assert_eq!((e.cause, e.address), (0x23, 0xfffc));
}

/// Repairing a hole neither changes the captured fault's retryability nor restores old bytes.
#[test]
fn hole_fault_stays_nonretryable_after_zeroed_reacquisition() {
    let mut s = Ownership::new(1);
    let owner = s.provision_domain().unwrap();
    let m = s
        .create_memory(owner, AddressWidth::I32, 1, 1, true)
        .unwrap();
    let a = s.bind_memory(owner, m, Rights::RW).unwrap();
    let b = s.bind_memory(owner, m, Rights::READ).unwrap();
    s.store(owner, a, 7, 0, Width::B1, false, 205).unwrap();
    s.surrender(owner, m, 0).unwrap();
    let fault = s.load(owner, b, 7, 0, Width::B1, false).unwrap_err();
    s.reacquire(owner, m, 0).unwrap();
    assert!(!fault.retryable);
    assert_eq!(s.load(owner, b, 7, 0, Width::B1, false).unwrap(), 0);
    assert_eq!(s.size(owner, a), Ok(1));
}
