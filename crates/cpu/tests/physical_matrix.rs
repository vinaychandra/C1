//! Deterministic host-side backing failures on real Cpu instruction paths.
//!
//! Follow a failed transfer through [`Cpu::step`]: the fault reports the transfer class
//! without leaking its backing address. Retry controls distinguish unissued operations
//! from uncertain writes at simulator boundaries, not on a hardware bus or page walker.

use c1_cpu::{Cpu, PhysicalFailure, PhysicalSource};
use c1_isa::{Function, Image};

/// Exposes the supplied words as `run` with space to seed operand sentinels.
fn image(words: &[u32]) -> Image {
    Image {
        words: words.to_vec(),
        functions: vec![Function {
            peak: 16,
            ..Default::default()
        }],
        exports: [("run".into(), 0)].into(),
        ..Default::default()
    }
}

/// Retrying a redacted fetch fault executes the branch target, not the skipped instruction.
#[test]
fn fetch_failure_is_redacted_and_preserves_completed_branch() {
    let i = image(&[0x10000002, 0x04000063, 0x04000007]);
    let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
    cpu.step().unwrap();
    assert_eq!(cpu.pc, 8);
    cpu.inject_physical_failure(PhysicalFailure::before(PhysicalSource::Fetch, 3))
        .unwrap();
    let fault = cpu.step().unwrap_err();
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (8, 0x60, 0, 5 | 2 << 3 | 1 << 6 | 1 << 8 | 3 << 16)
    );
    assert_eq!(cpu.pc, 8);
    assert!(cpu.stack.is_empty());
    cpu.step().unwrap();
    assert_eq!(cpu.stack, [7]);
    assert_eq!(cpu.pc, 12);
}

/// Gives the supplied instructions one zeroed memory page for transfer probes.
fn memory_image(words: &[u32]) -> Image {
    let mut i = image(words);
    i.memories.push(c1_isa::Memory {
        min: 1,
        ..Default::default()
    });
    i
}

/// After an uncertain write, neither stepping path may overwrite a host edit by replaying the store.
#[test]
fn uncertain_ram_store_is_nonrestartable_and_cannot_be_replayed() {
    let i = memory_image(&[0x4e000000]); // i32.store
    let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
    cpu.stack = vec![24, 0x12345678];
    cpu.inject_physical_failure(PhysicalFailure::after_ram_write(4))
        .unwrap();
    let f = cpu.step().unwrap_err();
    assert_eq!(
        (f.pc, f.cause, f.info0, f.info1),
        (0, 0x60, 0, 2 | 2 << 3 | 15 << 8 | 4 << 16)
    );
    assert_eq!(cpu.stack, [24, 0x12345678]);
    assert_eq!(&cpu.memories[0][24..28], &0x12345678u32.to_le_bytes());
    // Host edits make a replay observable; no guest result/PC substitution.
    cpu.memories[0][24..28].fill(0xaa);
    assert_eq!(cpu.step().unwrap_err(), f);
    assert_eq!(cpu.step_word(0x4e000000).unwrap_err(), f);
    assert_eq!(&cpu.memories[0][24..28], &[0xaa; 4]);
    assert_eq!(cpu.pc, 0);
}

/// A retried stack read sees the completed move once; a replay would change the overlapping values.
#[test]
fn stack_read_failure_does_not_replay_a_completed_overlapping_move() {
    // MOVE d=3,s=4,n=3: [11,22,33,44] -> [11,11,22,33].
    let i = image(&[0x2d000000 | 3 << 14 | 4 << 5 | 2, 0x20000003]);
    let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
    cpu.stack = vec![11, 22, 33, 44];
    cpu.step().unwrap();
    assert_eq!(cpu.stack, [11, 11, 22, 33]);
    cpu.inject_physical_failure(PhysicalFailure::before(PhysicalSource::OperandStack, 8))
        .unwrap();
    let f = cpu.step().unwrap_err();
    assert_eq!(
        (f.pc, f.cause, f.info0, f.info1),
        (4, 0x60, 0, 1 | 3 << 3 | 1 << 6 | 2 << 8 | 8 << 16)
    );
    assert_eq!(cpu.stack, [11, 11, 22, 33]);
    cpu.step().unwrap();
    assert_eq!(cpu.stack, [11, 11, 22, 33, 33]);
}

/// Missing binding or value backing reports a redacted fault at its own width, unlike a provisioned control.
#[test]
fn missing_global_binding_and_value_are_redacted_native_backing_faults() {
    // Malformed host provisioning, not guest-authored physical diagnostics.
    // Binding reads are 8 bytes even when the selected value is narrow.
    for (word, flags, width) in [
        (0x26000000, 1, 3),
        (0x24000008, 1, 2),
        (0x24800008, 1, 3),
        (0x25000008, 2, 2),
        (0x25800008, 2, 3),
    ] {
        let mut i = image(&[word]);
        i.globals = vec![0xfeed_beef];
        let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
        cpu.stack.push(99);
        let f = cpu.step().unwrap_err();
        assert_eq!(
            (f.pc, f.cause, f.info0, f.info1),
            (0, 0x60, 0, flags | width << 3 | 1 << 6 | 6 << 8 | 1 << 16)
        );
        assert_eq!(cpu.pc, 0);
        assert_eq!(cpu.stack, [99]);
        assert_eq!(cpu.globals, [0xfeed_beef]);
        // The same instruction succeeds with valid trusted backing.
        let config = c1_cpu::Config {
            global_bindings: [(0, 0)].into(),
            ..Default::default()
        };
        i.globals.push(42);
        let mut control = Cpu::with_config(&i, "run", &[], config).unwrap();
        control.stack.push(99);
        control.step().unwrap();
        assert_eq!(control.pc, 4);
    }
}

/// Atomic faults retain access flags; a pre-issue retry completes, but an uncertain add never runs twice.
#[test]
fn atomic_ram_failure_flags_and_post_issue_non_replay() {
    for (word, rights) in [(0x82000000, 1), (0x89000000, 2), (0x90000000, 3)] {
        let i = memory_image(&[word]);
        let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
        cpu.stack = if rights == 1 { vec![24] } else { vec![24, 7] };
        let before = cpu.stack.clone();
        cpu.inject_physical_failure(PhysicalFailure::before(PhysicalSource::Ram, 2))
            .unwrap();
        let f = cpu.step().unwrap_err();
        assert_eq!(
            (f.cause, f.info0, f.info1),
            (
                0x60,
                0,
                rights | 2 << 3 | 1 << 6 | 1 << 7 | 15 << 8 | 2 << 16
            )
        );
        assert_eq!(cpu.stack, before);
        assert_eq!(&cpu.memories[0][24..28], &[0; 4]);
        cpu.step().unwrap();
        assert_eq!(cpu.pc, 4);
    }
    let i = memory_image(&[0x90000000]); // atomic i32.add
    let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
    cpu.stack = vec![24, 7];
    cpu.inject_physical_failure(PhysicalFailure::after_ram_write(3))
        .unwrap();
    let f = cpu.step().unwrap_err();
    assert_eq!(f.info1, 3 | 2 << 3 | 1 << 7 | 15 << 8 | 3 << 16);
    assert_eq!(&cpu.memories[0][24..28], &7u32.to_le_bytes());
    assert_eq!(cpu.stack, [24, 7]);
    assert_eq!(cpu.step().unwrap_err(), f);
    assert_eq!(&cpu.memories[0][24..28], &7u32.to_le_bytes());
}

/// A pre-issue store fault reports its transfer width and leaves all bytes untouched until retry.
#[test]
fn preissue_stores_report_original_width_and_never_commit_denied_bytes() {
    for (word, width, log_width) in [
        (0x52000000, 1, 0),
        (0x53000000, 2, 1),
        (0x4e000000, 4, 2),
        (0x4f000000, 8, 3),
    ] {
        let i = memory_image(&[word]);
        let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
        cpu.stack = vec![24, u64::MAX];
        cpu.inject_physical_failure(PhysicalFailure::before(PhysicalSource::Ram, 5))
            .unwrap();
        let f = cpu.step().unwrap_err();
        assert_eq!(
            (f.cause, f.info0, f.info1),
            (0x60, 0, 2 | log_width << 3 | 1 << 6 | 15 << 8 | 5 << 16)
        );
        assert_eq!(&cpu.memories[0][24..32], &[0; 8]);
        assert_eq!(cpu.stack, [24, u64::MAX]);
        cpu.step().unwrap();
        assert!(cpu.stack.is_empty());
        assert!(cpu.memories[0][24..24 + width].iter().all(|b| *b == 255));
        assert!(cpu.memories[0][24 + width..32].iter().all(|b| *b == 0));
    }
}

/// Failed metadata backing redacts the address, while an unmapped page reports the guest address before RAM access.
#[test]
fn failed_page_metadata_read_is_physical_but_invalid_entry_is_logical() {
    let i = memory_image(&[0x40000000]);
    for (source, cause, info0, info1) in [
        (
            PhysicalSource::PageWalk,
            0x60,
            0,
            1 | 3 << 3 | 1 << 6 | 14 << 8 | 4 << 16,
        ),
        (PhysicalSource::Ram, 0x22, 24, 1 << 32 | 2 << 41),
    ] {
        let mut config = paged_config();
        config.memory_policy[0]
            .pages
            .insert(0, c1_cpu::PageState::Unmapped);
        let mut cpu = Cpu::with_config(&i, "run", &[], config).unwrap();
        cpu.stack.push(24);
        cpu.inject_physical_failure(PhysicalFailure::before(source, 4))
            .unwrap();
        let f = cpu.step().unwrap_err();
        assert_eq!((f.cause, f.info0, f.info1), (cause, info0, info1));
        assert_eq!(cpu.stack, [24]);
        assert_eq!(cpu.pc, 0);
    }
}

/// An illegal opcode and a missing instruction record both leave the armed module-header fault pending.
#[test]
fn invalid_word_and_failed_record_read_precede_resource_access() {
    for (word, cause, info0, info1) in [
        (0xffffffff, 0, 0xffffffff, 0),
        (0x60000001, 0x60, 0, 1 | 3 << 3 | 1 << 6 | 18 << 8 | 1 << 16),
    ] {
        let i = memory_image(&[word]);
        let mut cpu = Cpu::new(&i, "run", &[]).unwrap();
        cpu.stack.push(24);
        cpu.inject_physical_failure(PhysicalFailure::before(PhysicalSource::ModuleHeader, 4))
            .unwrap();
        let f = cpu.step().unwrap_err();
        assert_eq!((f.cause, f.info0, f.info1), (cause, info0, info1));
        assert_eq!(cpu.stack, [24]);
        // Failure is still armed: no speculative metadata read took place.
        assert!(
            cpu.inject_physical_failure(PhysicalFailure::before(PhysicalSource::Ram, 4))
                .is_err()
        );
    }
}

/// Installs a memory policy so loads pass through the simulated page-walk boundary.
fn paged_config() -> c1_cpu::Config {
    c1_cpu::Config {
        memory_policy: vec![c1_cpu::MemoryPolicy::default()],
        ..Default::default()
    }
}

/// Header, page-walk, and RAM failures report their own widths; each retry loads the same seeded word.
#[test]
fn load_backing_failure_matrix_preserves_operands_and_diagnostics() {
    let i = memory_image(&[0x40000000]);
    for (source, source_code, width) in [
        (PhysicalSource::ModuleHeader, 4, 3),
        (PhysicalSource::PageWalk, 14, 3),
        (PhysicalSource::Ram, 15, 2),
    ] {
        let mut cpu = Cpu::with_config(&i, "run", &[], paged_config()).unwrap();
        cpu.stack.push(24);
        cpu.memories[0][24..28].copy_from_slice(&123u32.to_le_bytes());
        cpu.inject_physical_failure(PhysicalFailure::before(source, 8))
            .unwrap();
        let f = cpu.step().unwrap_err();
        assert_eq!(
            (f.pc, f.cause, f.info0, f.info1),
            (
                0,
                0x60,
                0,
                1 | width << 3 | 1 << 6 | source_code << 8 | 8 << 16
            )
        );
        assert_eq!(cpu.stack, [24]);
        assert_eq!(cpu.pc, 0);
        cpu.step().unwrap();
        assert_eq!(cpu.stack, [123]);
    }
}

/// Invalid guest accesses keep their logical fault even when the page walk or RAM would fail physically.
#[test]
fn logical_bounds_alignment_and_binding_denial_precede_page_walk_and_ram() {
    for source in [PhysicalSource::PageWalk, PhysicalSource::Ram] {
        for (word, address, rights, cause) in [
            (0x40000000, 65535, 0, 0x20),
            (0x82000000, 3, 0, 0x23),
            (0x40000000, 24, 0, 0x21),
        ] {
            let i = memory_image(&[word]);
            let mut config = paged_config();
            config.memory_policy[0].rights = rights;
            let mut cpu = Cpu::with_config(&i, "run", &[], config).unwrap();
            cpu.stack.push(address);
            cpu.inject_physical_failure(PhysicalFailure::before(source, 4))
                .unwrap();
            let f = cpu.step().unwrap_err();
            assert_eq!((f.cause, f.info0), (cause, address));
            assert_eq!(cpu.stack, [address]);
            assert_eq!(cpu.pc, 0);
        }
    }
}
