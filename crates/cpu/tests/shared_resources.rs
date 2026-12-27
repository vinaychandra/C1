//! Shared global and table lifetimes on native instruction paths.
//!
//! An owner exports through [`SharedBindings`], and a CPU attaches the imported bindings
//! with [`Cpu::attach_shared_resources`]. Re-export, retirement, and growth tests check
//! what those aliases can see, including races where only one worker may publish.

use c1_cpu::{Cpu, SharedBindings};
use c1_isa::{Function, Image};

/// Builds the common entry frame without declaring globals or tables by default.
fn image(words: Vec<u32>) -> Image {
    let mut image = Image {
        words,
        ..Default::default()
    };
    image.functions.push(Function {
        peak: 16,
        ..Default::default()
    });
    image.exports.insert("run".into(), 0);
    image
}

/// Reuse publishes a fresh value without reviving old owner handles or redirecting a stale native load.
#[test]
fn stale_global_binding_never_falls_back_after_storage_reuse() {
    let mut source = image(vec![]);
    source.globals = vec![11];
    let importing = image(vec![0x26000000]);
    let owner = SharedBindings::from_image(&source).unwrap();
    let stale = owner.export_global(0, false).unwrap();
    let mut bindings = SharedBindings::from_image(&importing).unwrap();
    bindings.bind_global(0, stale.clone()).unwrap();
    let mut cpu = Cpu::new(&importing, "run", &[]).unwrap();
    cpu.attach_shared_resources(bindings).unwrap();
    owner.retire_globals().unwrap();
    source.globals[0] = 0;
    let replacement = owner.reuse_globals(&source).unwrap();
    assert!(replacement.clone().bind_global(0, stale).is_err());
    assert!(owner.read_global(0, true).is_err());
    assert!(owner.export_global(0, false).is_err());
    assert!(owner.retire_globals().is_err());
    assert!(owner.reuse_globals(&source).is_err());
    let mut stale_definer = Cpu::new(&source, "run", &[]).unwrap();
    assert!(stale_definer.attach_shared_resources(owner).is_err());
    let before = cpu.stack.clone();
    let pc = cpu.pc;
    assert_eq!(cpu.step().unwrap_err().cause, 0x60);
    assert_eq!(cpu.stack, before);
    assert_eq!(cpu.pc, pc);
    assert_eq!(replacement.read_global(0, true).unwrap(), 0);
}

/// A software table loop must never observe external aliases through shared bindings.
#[test]
fn private_table_images_reject_late_shared_bindings() {
    let mut i = table_image(vec![0x01000000]);
    i.requires_owned_table = true;
    let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
    let bindings = SharedBindings::from_image(&i).unwrap();
    assert!(cpu.attach_shared_resources(bindings).is_err());
}

/// Seeds a two-entry table with distinct values and a defining maximum of five entries.
fn table_image(words: Vec<u32>) -> Image {
    let mut i = image(words);
    i.tables.push(c1_isa::Table {
        min: 2,
        max: Some(5),
        elements: vec![(0, vec![11, 22])],
        ..Default::default()
    });
    i
}

/// A re-export reads the owner's write and size, then faults when that same descriptor is retired.
#[test]
fn native_table_aliases_use_one_descriptor_and_reject_stale_identity() {
    let i = table_image(vec![0x29000000, 0x28000000, 0x2a000000]);
    let owner = SharedBindings::from_image(&i).unwrap();
    let handle = owner.export_table(0).unwrap();
    let mut importer = SharedBindings::from_image(&i).unwrap();
    importer.bind_table(0, handle.clone()).unwrap();
    let mut last = SharedBindings::from_image(&i).unwrap();
    last.bind_table(0, importer.export_table(0).unwrap())
        .unwrap();
    let mut a = Cpu::new(&i, "run", &[]).unwrap();
    let mut b = Cpu::new(&i, "run", &[]).unwrap();
    a.attach_shared_resources(owner.clone()).unwrap();
    b.attach_shared_resources(last).unwrap();
    a.stack = vec![1, 0x1234_5678_aaaa_bbbb];
    a.step().unwrap();
    b.pc = 4;
    b.stack.push(1);
    b.step().unwrap();
    b.step().unwrap();
    assert_eq!(b.stack, [0x1234_5678_aaaa_bbbb, 2]);
    assert_eq!(owner.read_table(0, 1).unwrap(), 0x1234_5678_aaaa_bbbb);
    owner.retire_table(0).unwrap();
    assert!(importer.bind_table(0, handle).is_err());
    b.pc = 8;
    assert_eq!(b.step().unwrap_err().cause, 0x60);
}

/// Installing backing is not enough: the owner still sees size two until both suffix entries are initialized and published.
#[test]
fn native_growth_requires_backing_and_complete_initialization_before_publish() {
    let i = table_image(vec![0x3e000000, 0x3f000000, 0x2a000000, 0x28000000]);
    let owner = SharedBindings::from_image(&i).unwrap();
    let mut cpu = Cpu::with_config(
        &i,
        "run",
        &[],
        c1_cpu::Config {
            trusted_table_growth: true,
            ..Default::default()
        },
    )
    .unwrap();
    cpu.attach_shared_resources(owner.clone()).unwrap();
    let ticket = cpu.begin_table_growth(0, 2).unwrap();
    assert_eq!(ticket.old_size(), 2);
    cpu.stack = vec![2, 99];
    assert!(cpu.step().is_err()); // no usable backing yet
    assert_eq!(cpu.stack, [2, 99]);
    assert!(cpu.install_table_backing(0, 6).is_err()); // defining max
    cpu.install_table_backing(0, 4).unwrap();
    cpu.step().unwrap();
    cpu.stack = vec![4];
    assert!(cpu.step().is_err()); // one uninitialized suffix entry
    assert_eq!(owner.table_size(0).unwrap(), 2);
    assert!(owner.read_table(0, 2).is_err());
    cpu.pc = 0;
    cpu.stack = vec![3, 101];
    cpu.step().unwrap();
    cpu.stack = vec![4];
    cpu.step().unwrap();
    cpu.finish_table_growth(0).unwrap();
    cpu.step().unwrap();
    cpu.stack.push(3);
    cpu.step().unwrap();
    assert_eq!(cpu.stack, [4, 101]);
    assert_eq!(owner.read_table(0, 0).unwrap(), 11);
    assert_eq!(owner.read_table(0, 2).unwrap(), 99);
    assert_eq!(owner.table_size(0).unwrap(), 4);
}

/// Confirming termination frees the lease, but only a published suffix survives for the next grower.
#[test]
fn grower_loss_before_and_after_publish_preserves_only_visible_prefix() {
    for published in [false, true] {
        let i = table_image(vec![0x3e000000, 0x3f000000]);
        let shared = SharedBindings::from_image(&i).unwrap();
        let config = c1_cpu::Config {
            trusted_table_growth: true,
            ..Default::default()
        };
        let mut a = Cpu::with_config(&i, "run", &[], config.clone()).unwrap();
        let mut b = Cpu::with_config(&i, "run", &[], config).unwrap();
        a.attach_shared_resources(shared.clone()).unwrap();
        b.attach_shared_resources(shared.clone()).unwrap();
        let lost = a.begin_table_growth(0, 1).unwrap();
        a.install_table_backing(0, 3).unwrap();
        a.stack = vec![2, 77];
        a.step().unwrap();
        // A resumable worker owns exclusion even while not scheduled.
        assert!(b.begin_table_growth(0, 1).is_err());
        if published {
            a.stack = vec![3];
            a.step().unwrap();
        }
        assert!(b.begin_table_growth(0, 1).is_err());
        lost.confirm_terminated().unwrap();
        let expected = if published { 3 } else { 2 };
        assert_eq!(shared.table_size(0).unwrap(), expected);
        if published {
            assert_eq!(shared.read_table(0, 2).unwrap(), 77);
        } else {
            assert!(shared.read_table(0, 2).is_err());
        }
        let next = b.begin_table_growth(0, 1).unwrap();
        assert_eq!(next.old_size(), expected);
        assert!(lost.confirm_terminated().is_err()); // cannot release new owner
        a.pc = 0;
        a.stack = vec![expected, 999];
        assert!(a.step().is_err()); // old worker can never resume its growth lease
        b.install_table_backing(0, expected as usize + 1).unwrap();
        b.stack = vec![expected, 88];
        b.step().unwrap();
        b.stack = vec![expected + 1];
        b.step().unwrap();
        b.finish_table_growth(0).unwrap();
        assert_eq!(shared.read_table(0, expected as usize).unwrap(), 88);
        assert_eq!(shared.read_table(0, 0).unwrap(), 11);
    }
}

/// Owner and alias attempt growth before either releases its lease; just one may add the visible entry.
#[test]
fn concurrent_growers_across_flattened_bindings_have_exactly_one_winner() {
    use std::sync::{Arc, Barrier};
    let i = table_image(vec![0x3e000000, 0x3f000000]);
    let owner = SharedBindings::from_image(&i).unwrap();
    let mut alias = SharedBindings::from_image(&i).unwrap();
    alias.bind_table(0, owner.export_table(0).unwrap()).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let outcomes = std::thread::scope(|scope| {
        let workers: Vec<_> = [owner.clone(), alias]
            .into_iter()
            .map(|bindings| {
                let barrier = barrier.clone();
                let i = &i;
                scope.spawn(move || {
                    let mut cpu = Cpu::with_config(
                        i,
                        "run",
                        &[],
                        c1_cpu::Config {
                            trusted_table_growth: true,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                    cpu.attach_shared_resources(bindings).unwrap();
                    barrier.wait();
                    let lease = cpu.begin_table_growth(0, 1);
                    barrier.wait(); // winner must retain exclusion until both attempts complete
                    if lease.is_ok() {
                        cpu.install_table_backing(0, 3).unwrap();
                        cpu.stack = vec![2, 987];
                        cpu.step().unwrap();
                        cpu.stack = vec![3];
                        cpu.step().unwrap();
                        cpu.finish_table_growth(0).unwrap();
                    }
                    lease.is_ok()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(outcomes.iter().filter(|&&won| won).count(), 1);
    assert_eq!(owner.table_size(0).unwrap(), 3);
    assert_eq!(owner.read_table(0, 2).unwrap(), 987);
}

/// Trusted mode alone cannot write a prefix cell, and a lease still rejects invalid size or premature finish.
#[test]
fn trusted_growth_cannot_rewrite_prefix_or_publish_without_lease() {
    let i = table_image(vec![0x3e000000, 0x3f000000]);
    let shared = SharedBindings::from_image(&i).unwrap();
    let mut cpu = Cpu::with_config(
        &i,
        "run",
        &[],
        c1_cpu::Config {
            trusted_table_growth: true,
            ..Default::default()
        },
    )
    .unwrap();
    cpu.attach_shared_resources(shared.clone()).unwrap();
    cpu.stack = vec![0, 99];
    assert!(cpu.step().is_err());
    let ticket = cpu.begin_table_growth(0, 1).unwrap();
    cpu.install_table_backing(0, 3).unwrap();
    assert!(cpu.step().is_err());
    assert_eq!(shared.read_table(0, 0).unwrap(), 11);
    assert!(cpu.finish_table_growth(0).is_err());
    assert!(cpu.install_table_backing(0, 2).is_err());
    cpu.pc = 4;
    for invalid in [1, 2, 4, u32::MAX as u64] {
        cpu.stack = vec![invalid];
        assert!(cpu.step().is_err());
        assert_eq!(cpu.stack, [invalid]);
        assert_eq!(shared.table_size(0).unwrap(), 2);
    }
    ticket.confirm_terminated().unwrap();
}

/// An alias outlives its definer, but dropping a grower does not unlock the table without a termination receipt.
#[test]
fn dropped_definer_keeps_bindings_alive_and_dropped_grower_keeps_exclusion() {
    let i = table_image(vec![0x3e000000, 0x3f000000, 0x28000000]);
    let mut alias = SharedBindings::from_image(&i).unwrap();
    {
        let defining = SharedBindings::from_image(&i).unwrap();
        alias
            .bind_table(0, defining.export_table(0).unwrap())
            .unwrap();
    }
    assert_eq!(alias.read_table(0, 0).unwrap(), 11);
    let config = c1_cpu::Config {
        trusted_table_growth: true,
        ..Default::default()
    };
    let mut a = Cpu::with_config(&i, "run", &[], config.clone()).unwrap();
    a.attach_shared_resources(alias.clone()).unwrap();
    let receipt = a.begin_table_growth(0, 1).unwrap();
    drop(a);
    let mut b = Cpu::with_config(&i, "run", &[], config).unwrap();
    b.attach_shared_resources(alias).unwrap();
    assert!(b.begin_table_growth(0, 1).is_err());
    receipt.confirm_terminated().unwrap();
    assert_eq!(b.begin_table_growth(0, 0).unwrap().old_size(), 2);
    b.pc = 4;
    b.stack = vec![2];
    b.step().unwrap();
    b.finish_table_growth(0).unwrap();
}

/// A high index bit is truncated only for narrow tables; attaching the opposite width is rejected.
#[test]
fn shared_table_index_width_and_layout_checks_are_authoritative() {
    for wide in [false, true] {
        let mut i = table_image(vec![0x28000000]);
        i.tables[0].wide = wide;
        let shared = SharedBindings::from_image(&i).unwrap();
        let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
        cpu.attach_shared_resources(shared.clone()).unwrap();
        cpu.stack = vec![1u64 << 32];
        if wide {
            let fault = cpu.step().unwrap_err();
            assert_eq!((fault.cause, fault.info0), (0x40, 1u64 << 32));
            assert_eq!(cpu.stack, [1u64 << 32]);
        } else {
            cpu.step().unwrap();
            assert_eq!(cpu.stack, [11]);
        }
        let mut wrong = i.clone();
        wrong.tables[0].wide = !wide;
        let mut bad = Cpu::new(&wrong, "run", &[]).unwrap();
        assert!(bad.attach_shared_resources(shared).is_err());
    }
}

/// Only the current retired owner can reuse the backing, and a different layout leaves it retired.
#[test]
fn global_reuse_requires_retirement_and_matching_layout() {
    let mut defining = image(vec![0x24800000]);
    defining.globals = vec![123];
    let owner = SharedBindings::from_image(&defining).unwrap();
    assert!(owner.reuse_globals(&defining).is_err());
    assert_eq!(owner.read_global(0, true).unwrap(), 123);
    owner.retire_globals().unwrap();
    let mut wrong = defining.clone();
    wrong.globals.push(456);
    assert!(owner.reuse_globals(&wrong).is_err());
    assert!(owner.read_global(0, true).is_err());
    let next = owner.reuse_globals(&defining).unwrap();
    next.retire_globals().unwrap();
    assert!(owner.reuse_globals(&defining).is_err());
    let last = next.reuse_globals(&defining).unwrap();
    assert!(next.retire_globals().is_err());
    assert_eq!(last.read_global(0, true).unwrap(), 123);
}

/// Racing clones of a retired owner yield one readable replacement, while the old owner stays retired.
#[test]
fn concurrent_global_reuse_publishes_exactly_one_fresh_lifetime() {
    use std::sync::{Arc, Barrier};
    let mut defining = image(vec![]);
    defining.globals = vec![42];
    let owner = SharedBindings::from_image(&defining).unwrap();
    owner.retire_globals().unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..2)
            .map(|_| {
                let owner = owner.clone();
                let barrier = barrier.clone();
                let defining = &defining;
                scope.spawn(move || {
                    barrier.wait();
                    owner.reuse_globals(defining)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let winner = results.into_iter().find_map(Result::ok).unwrap();
    assert_eq!(winner.read_global(0, true).unwrap(), 42);
    assert!(owner.retire_globals().is_err());
}

/// A fresh re-export updates the adjacent upper cell, while stale direct and indirect stores fault before writing.
#[test]
fn native_reexport_after_reuse_preserves_adjacency_and_faults_stale_store() {
    let mut defining = image(vec![0x25000000, 0x24800000]);
    defining.globals = vec![u64::MAX];
    let importing = image(vec![0x27000000, 0x26000000]);
    let retired = SharedBindings::from_image(&defining).unwrap();
    let mut old_import = SharedBindings::from_image(&importing).unwrap();
    old_import
        .bind_global(0, retired.export_global(4, false).unwrap())
        .unwrap();
    let mut stale = Cpu::new(&importing, "run", &[]).unwrap();
    stale.attach_shared_resources(old_import.clone()).unwrap();
    let mut stale_direct = Cpu::new(&defining, "run", &[]).unwrap();
    stale_direct
        .attach_shared_resources(retired.clone())
        .unwrap();
    retired.retire_globals().unwrap();
    let mut fresh_image = defining.clone();
    fresh_image.globals[0] = 0;
    let owner = retired.reuse_globals(&fresh_image).unwrap();
    assert!(old_import.export_global(0, true).is_err());
    let mut middle = SharedBindings::from_image(&importing).unwrap();
    middle
        .bind_global(0, owner.export_global(4, false).unwrap())
        .unwrap();
    let mut last = SharedBindings::from_image(&importing).unwrap();
    last.bind_global(0, middle.export_global(0, true).unwrap())
        .unwrap();
    let mut a = Cpu::new(&defining, "run", &[]).unwrap();
    a.attach_shared_resources(owner.clone()).unwrap();
    let mut b = Cpu::new(&importing, "run", &[]).unwrap();
    b.attach_shared_resources(last).unwrap();
    a.stack.push(0x8765_4321);
    a.step().unwrap();
    b.stack.push(0xcccc_dddd);
    b.step().unwrap();
    b.step().unwrap();
    a.step().unwrap();
    assert_eq!(b.stack, [0xcccc_dddd]);
    assert_eq!(a.stack, [0xcccc_dddd_8765_4321]);
    for cpu in [&mut stale, &mut stale_direct] {
        cpu.stack.push(999);
        let before = cpu.stack.clone();
        let pc = cpu.pc;
        assert_eq!(cpu.step().unwrap_err().cause, 0x60);
        assert_eq!(cpu.stack, before);
        assert_eq!(cpu.pc, pc);
    }
    assert_eq!(owner.read_global(0, true).unwrap(), 0xcccc_dddd_8765_4321);
}

/// Direct and re-exported stores update separate halves of one shared value despite a poisoned local copy.
#[test]
fn native_reexport_updates_authoritative_adjacent_cells() {
    let mut defining = image(vec![0x25000000, 0x24800000]);
    defining.globals = vec![0xaaaa_bbbb_1234_5678];
    let importing = image(vec![0x27000000, 0x26000000]);
    let owner = SharedBindings::from_image(&defining).unwrap();
    let mut middle = SharedBindings::from_image(&importing).unwrap();
    middle
        .bind_global(0, owner.export_global(4, false).unwrap())
        .unwrap();
    let mut last = SharedBindings::from_image(&importing).unwrap();
    last.bind_global(0, middle.export_global(0, true).unwrap())
        .unwrap();
    let mut a = Cpu::new(&defining, "run", &[]).unwrap();
    a.attach_shared_resources(owner.clone()).unwrap();
    let mut b = Cpu::new(&importing, "run", &[]).unwrap();
    b.attach_shared_resources(last).unwrap();
    // Poison the old inspection vector: neither native access may use it.
    a.globals[0] = 0;
    a.stack.push(0xdead_beef_8765_4321);
    a.step().unwrap();
    b.stack.push(0x1234_5678_cccc_dddd);
    b.step().unwrap();
    b.step().unwrap();
    a.step().unwrap();
    assert_eq!(b.stack, [0xcccc_dddd]);
    assert_eq!(a.stack, [0xcccc_dddd_8765_4321]);
    assert_eq!(owner.read_global(0, true).unwrap(), 0xcccc_dddd_8765_4321);
}
