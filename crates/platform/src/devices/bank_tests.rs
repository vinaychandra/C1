//! Bank-access precedence, timer delivery and reset-scope regressions.

use super::*;

/// Give one owner read/write access to a complete built-in bank, including reserved holes.
fn bank(d: &mut Devices, kind: Bank, owner: u64) -> u64 {
    d.assign_bank(kind, owner, 0..d.bank_extent(kind), BankRights::READ_WRITE)
        .unwrap()
}

/// Unauthorized requests cannot expose physical diagnostics or bypass exclusive ownership.
#[test]
fn checked_access_prioritizes_authority_then_width_alignment_offset_direction() {
    use AccessError::{Denied, Physical};
    use PhysicalReason::*;
    let mut d = Devices::new(2, 1).unwrap();
    let a = bank(&mut d, Bank::Controller, 1);
    assert!(
        d.assign_bank(Bank::Controller, 2, 0..4, BankRights::READ)
            .is_none()
    );
    assert_eq!(d.write(2, a, 1, 2, 9), Err(Denied));
    assert_eq!(d.write(1, a, 1, 2, 9), Err(Physical(UnsupportedWidth)));
    assert_eq!(d.write(1, a, 1, 4, 9), Err(Physical(UnsupportedAlignment)));
    assert_eq!(d.write(1, a, 0x10024, 4, 9), Err(Physical(Unmapped)));
    assert_eq!(
        d.write(1, a, 0x10004, 4, 9),
        Err(Physical(UnsupportedOperation))
    );
    assert_eq!(d.read(1, a, 8, 4), Err(Physical(UnsupportedOperation)));
    assert_eq!(d.read(1, a, 12, 4), Ok(0));
    let subset = d
        .assign_bank(Bank::Controller, 1, 0..4, BankRights::READ)
        .unwrap();
    assert_eq!(d.read(1, subset, 0, 4), Ok(1));
    assert_eq!(d.read(1, subset, 2, 4), Err(Denied));
    assert_eq!(d.write(1, subset, 0, 4, 2), Err(Denied));
    assert!(d.revoke_assignment(a));
    assert_eq!(d.read(1, a, 0, 4), Err(Denied));
    assert!(
        d.assign_bank(Bank::Controller, 2, 0..4, BankRights::READ)
            .is_none()
    );
}

/// An expired level retriggers until disarmed, and virtual time wraps without a false deadline.
#[test]
fn timer_compare_is_ordered_before_completion_and_ticks_wrap() {
    let mut d = Devices::new(2, 0).unwrap();
    let t = bank(&mut d, Bank::Timer, 1);
    assert_eq!(d.read(1, t, 16, 8), Ok(10_000_000));
    assert_eq!(d.read(1, t, 8, 8), Ok(u64::MAX));
    d.controller.write(0x10008, 1).unwrap();
    d.write(1, t, 8, 8, 8).unwrap();
    d.advance_ticks(7);
    assert!(!d.wait_ready());
    d.advance_ticks(1);
    assert!(d.wait_ready());
    d.commit_ordinary_dispatch();
    assert_eq!(d.claim(true).unwrap().source(), 0);
    assert!(d.complete(0));
    d.commit_ordinary_dispatch();
    assert_eq!(d.claim(true).unwrap().source(), 0);
    d.write(1, t, 8, 8, u64::MAX).unwrap();
    assert!(d.complete(0));
    d.commit_ordinary_dispatch();
    assert_eq!(d.claim(true), None);
    d.advance_ticks(u64::MAX - 8);
    assert_eq!(d.read(1, t, 0, 8), Ok(u64::MAX));
    assert!(!d.wait_ready());
    d.advance_ticks(1);
    assert_eq!(d.read(1, t, 0, 8), Ok(0));
}

/// Warm reset preserves time; confirmed system reset stops issue and records the full reason.
#[test]
fn control_stops_issue_and_core_and_system_reset_differ() {
    let mut d = Devices::new(2, 0).unwrap();
    let p = bank(&mut d, Bank::Control, 1);
    let t = bank(&mut d, Bank::Timer, 1);
    assert_eq!(d.read(1, p, 16, 8), Ok(1));
    d.write(1, t, 8, 8, 1).unwrap();
    d.advance_ticks(2);
    d.controller.write(0x10008, 1).unwrap();
    d.commit_ordinary_dispatch();
    assert!(d.claim(true).is_some());
    d.reset_core();
    assert!(!d.ie() && !d.ia());
    assert_eq!(d.controller.read(0x10004), Ok(2));
    assert_eq!(d.read(1, t, 0, 8), Err(AccessError::Denied));
    let t2 = bank(&mut d, Bank::Timer, 1);
    let p2 = bank(&mut d, Bank::Control, 1);
    assert_eq!(d.read(1, p2, 16, 8), Ok(1));
    assert_eq!(d.read(1, t2, 0, 8), Ok(2));
    let reason = 0xfedc_ba98_7654_3210;
    assert_eq!(
        d.write(1, p2, 8, 8, reason),
        Ok(WriteOutcome::Stop(Stop::SystemReset(reason)))
    );
    assert_eq!(d.write(1, p2, 0, 8, 10), Err(AccessError::Stopped));
    assert_eq!(d.claim(true), None);
    assert!(!d.complete(9));
    assert_eq!(d.controller.read(12), Ok(0)); // no completion issue after the confirmed stop
    assert!(d.apply_requested_reset());
    assert_eq!(d.stop(), None);
    let p3 = bank(&mut d, Bank::Control, 2);
    let t3 = bank(&mut d, Bank::Timer, 2);
    assert_eq!(d.read(2, p3, 16, 8), Ok(2));
    assert_eq!(d.read(2, p3, 24, 8), Ok(reason));
    assert_eq!(d.read(2, t3, 0, 8), Ok(0));
    assert_eq!(d.read(2, t3, 8, 8), Ok(u64::MAX));
    assert_eq!(d.controller.read(0x10004), Ok(0));
    assert_eq!(
        d.write(2, p3, 0, 8, reason),
        Ok(WriteOutcome::Stop(Stop::Shutdown(reason)))
    );
    assert!(!d.apply_requested_reset());
}
