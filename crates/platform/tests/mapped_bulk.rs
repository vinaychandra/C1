//! Progressive bulk instructions over authoritative memory and mapped windows.
//!
//! Compare published operand progress with backing bytes at each boundary.
//! Aliasing and revocation distinguish source staging from committed writes.

use c1_cpu::Config;
use c1_isa::{Function, Image, Memory, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*, ownership::*};

/// Supplies one bulk word, its three I64 operands, a record and passive data for init.
fn image(op: u32) -> Image {
    let mut i = Image {
        words: vec![op],
        ..Default::default()
    };
    let mut f = Function {
        peak: 16,
        ..Default::default()
    };
    f.sig.params = vec![Ty::I64; 3];
    i.functions.push(f);
    i.exports.insert("run".into(), 0);
    i.memories.push(Memory {
        min: 1,
        ..Default::default()
    });
    i.records.insert(8, 0);
    i.data_segments.push(vec![0x93; 600]);
    i
}

/// Crossing either operand's page boundary leaves a one-byte prefix and an unretired PC.
#[test]
fn native_bulk_stops_before_either_page_boundary() {
    for (op, args, remaining, stage_steps) in [
        (0xc1000000, [65535, 0x42, 3], [65536, 0x42, 2], 0),
        (0xc2000000, [65535, 0, 3], [65536, 1, 2], 2),
        (0xc2000000, [0, 65535, 3], [1, 65536, 2], 2),
    ] {
        let mut code = image(op);
        code.memories[0].min = 2;
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
        let a = m.memory_domain(d).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(a, AddressWidth::I32, 2, 2, false)
            .unwrap();
        let b = m.ownership_mut().bind_memory(a, mem, Rights::RW).unwrap();
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &args,
                Config::default(),
                &[b],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        for _ in 0..stage_steps {
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
            assert_eq!(m.cpu(w).unwrap().stack, args);
        }
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        assert_eq!(m.cpu(w).unwrap().stack, remaining);
        assert_eq!(m.cpu(w).unwrap().pc, 0);
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        assert_eq!(m.cpu(w).unwrap().pc, 4);
    }
}

/// The final I64 address passes extent validation and faults only because it is unmapped.
#[test]
fn full_width_window_checks_last_byte_without_extent_overflow() {
    let mut code = image(0xc1000000);
    code.memories[0].wide = true;
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 0);
    let a = m.memory_domain(d).unwrap();
    let win = m
        .ownership_mut()
        .create_window(a, AddressWidth::I64, 1 << 48)
        .unwrap();
    let b = m.ownership_mut().bind_window(a, win, Rights::RW).unwrap();
    let w = m
        .provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[u64::MAX, 1, 1],
            Config::default(),
            &[b],
        )
        .unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("unmapped page")
    };
    assert_eq!(
        (fault.cause, fault.info0, fault.info1),
        (0x22, u64::MAX, 2 << 32 | 7 << 41)
    );
}

/// Empty ranges at the endpoint need no write access; invalid sources win simultaneous failures.
#[test]
fn native_bulk_empty_ranges_and_source_first_failures() {
    for (op, args, rights, expected) in [
        (0xc1000000, [65536, 0, 0], Rights::READ, None),
        (
            0xc1000000,
            [65537, 0, 0],
            Rights::READ,
            Some((0x20, 65537, 2u64 << 32 | 7 << 41)),
        ),
        (
            0xc2000000,
            [0, 0, 1],
            Rights::READ,
            Some((0x21, 0, 2 << 32 | 7 << 41)),
        ),
        (
            0xc2000000,
            [u64::MAX, u64::MAX, 2],
            Rights::RW,
            Some((0x20, u64::MAX, 1 << 32 | 2 << 39 | 7 << 41)),
        ),
        (
            0xc2000000,
            [u64::MAX, 65536, 1],
            Rights::RW,
            Some((0x20, 65536, 1 << 32 | 7 << 41)),
        ),
        (0xc3000000, [65536, 600, 0], Rights::READ, None),
        (
            0xc3000000,
            [65537, 601, 0],
            Rights::READ,
            Some((0x20, 601, 1 << 32 | 7 << 41)),
        ),
    ] {
        let mut code = image(op);
        code.memories[0].wide = true;
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let a = m.memory_domain(d).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(a, AddressWidth::I64, 1, 1, false)
            .unwrap();
        let b = m.ownership_mut().bind_memory(a, mem, rights).unwrap();
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &args,
                Config::default(),
                &[b],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        let step = m.step().unwrap();
        if let Some(expected) = expected {
            let Step::Fault { fault, .. } = step else {
                panic!("expected fault")
            };
            assert_eq!((fault.cause, fault.info0, fault.info1), expected);
            assert_eq!(m.cpu(w).unwrap().stack, args);
        } else {
            assert!(matches!(step, Step::Instruction { .. }));
            assert_eq!(m.cpu(w).unwrap().pc, 4);
            assert!(m.cpu(w).unwrap().stack.is_empty());
        }
    }
}

/// With source `[P,Q]` and destination `[Q,P]` or `[P,P]`, every write uses pre-copy bytes.
#[test]
fn native_copy_permuted_and_duplicate_destinations_use_original_sources() {
    for duplicate in [false, true] {
        let mut code = image(0xc2001000);
        code.memories[0].min = 2;
        code.memories.push(code.memories[0].clone());
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
        let actor = m.memory_domain(d).unwrap();
        let o = m.ownership_mut();
        let mem = o
            .create_memory(actor, AddressWidth::I32, 2, 2, false)
            .unwrap();
        let own = o.bind_memory(actor, mem, Rights::RW).unwrap();
        for page in 0..2 {
            for at in 0..65536 {
                o.store(
                    actor,
                    own,
                    page * 65536 + at,
                    0,
                    Width::B1,
                    false,
                    page + 11,
                )
                .unwrap();
            }
        }
        let win = o.create_window(actor, AddressWidth::I32, 2).unwrap();
        let dest = o.bind_window(actor, win, Rights::RW).unwrap();
        let g = o.issue(actor, mem, 0, 2, actor, Rights::RW).unwrap();
        o.map_window(
            actor,
            win,
            0,
            g,
            if duplicate { 0 } else { 1 },
            1,
            Rights::RW,
        )
        .unwrap();
        o.map_window(actor, win, 1, g, 0, 1, Rights::RW).unwrap();
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &[0, 0, 131072],
                Config::default(),
                &[own, dest],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        for _ in 0..1024 {
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        }
        assert_eq!(m.cpu(w).unwrap().pc, 4);
        for at in 0..65536 {
            assert_eq!(
                m.ownership_mut()
                    .load(actor, own, at, 0, Width::B1, false)
                    .unwrap(),
                12
            );
            assert_eq!(
                m.ownership_mut()
                    .load(actor, own, 65536 + at, 0, Width::B1, false)
                    .unwrap(),
                if duplicate { 12 } else { 11 }
            );
        }
    }
}

/// Revocation faults at the next destination byte without rolling back the first 256 bytes.
#[test]
fn revoked_destination_preserves_confirmed_copy_prefix() {
    let code = image(0xc2000000);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c
        .provision_domain([Permission {
            power: Power::Schedule,
            scope: Scope::AllDomains,
        }])
        .unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
    let actor = m.memory_domain(d).unwrap();
    let o = m.ownership_mut();
    let mem = o
        .create_memory(actor, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let own = o.bind_memory(actor, mem, Rights::RW).unwrap();
    for at in 0..600 {
        o.store(actor, own, at, 0, Width::B1, false, at % 251)
            .unwrap();
    }
    let win = o.create_window(actor, AddressWidth::I32, 1).unwrap();
    let b = o.bind_window(actor, win, Rights::RW).unwrap();
    let g = o.issue(actor, mem, 0, 1, actor, Rights::RW).unwrap();
    o.map_window(actor, win, 0, g, 0, 1, Rights::RW).unwrap();
    let w = m
        .provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[1024, 0, 600],
            Config::default(),
            &[b],
        )
        .unwrap();
    let scheduler = m
        .provision_mapped(
            d,
            ContextSpec::worker(2, 2, 2, 0),
            &code,
            "run",
            &[0, 0, 0],
            Config::default(),
            &[b],
        )
        .unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    for _ in 0..4 {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    assert_eq!(m.cpu(w).unwrap().stack, [1280, 256, 344]);
    assert!(matches!(
        m.contexts.switch(0, scheduler),
        Transition::Transferred { .. }
    ));
    m.ownership_mut().revoke(actor, g).unwrap();
    assert!(matches!(
        m.contexts.switch(0, w),
        Transition::Transferred { .. }
    ));
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("revoked destination")
    };
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (0, 0x24, 1280, 2 << 32 | 7 << 41)
    );
    assert_eq!(m.cpu(w).unwrap().stack, [1280, 256, 344]);
    for at in 0..600 {
        assert_eq!(
            m.ownership_mut()
                .load(actor, own, 1024 + at, 0, Width::B1, false)
                .unwrap(),
            if at < 256 { at % 251 } else { 0 }
        );
    }
}

/// A one-byte forward overlap exposes corruption if either encoding copies before staging.
#[test]
fn native_copy_stages_before_overlapping_writes() {
    for op in [0xc2000000, 0xc5000001] {
        let code = image(op);
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let actor = m.memory_domain(d).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(actor, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let b = m
            .ownership_mut()
            .bind_memory(actor, mem, Rights::RW)
            .unwrap();
        for at in 0..600 {
            m.ownership_mut()
                .store(actor, b, at, 0, Width::B1, false, at % 251)
                .unwrap();
        }
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &[1, 0, 600],
                Config::default(),
                &[b],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        for _ in 0..3 {
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
            assert_eq!(m.cpu(w).unwrap().stack, [1, 0, 600]);
        }
        for _ in 0..3 {
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        }
        assert_eq!(m.cpu(w).unwrap().pc, 4);
        for at in 0..600 {
            assert_eq!(
                m.ownership_mut()
                    .load(actor, b, at + 1, 0, Width::B1, false)
                    .unwrap(),
                at % 251
            );
        }
    }
}

/// At the first 256-byte boundary, backing bytes confirm progress while the opcode stays live.
#[test]
fn native_fill_and_init_commit_one_quantum_to_authoritative_bytes() {
    for op in [0xc1000000, 0xc3000000, 0xc4000001, 0xc6000001] {
        let code = image(op);
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let actor = m.memory_domain(d).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(actor, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let b = m
            .ownership_mut()
            .bind_memory(actor, mem, Rights::RW)
            .unwrap();
        let init = matches!(op >> 24, 0xc3 | 0xc6);
        let source = if init { 0 } else { 0x193 };
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &[0, source, 600],
                Config::default(),
                &[b],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        assert_eq!(m.cpu(w).unwrap().pc, 0);
        assert_eq!(
            m.cpu(w).unwrap().stack,
            [256, if init { 256 } else { source }, 344]
        );
        assert_eq!(
            m.ownership_mut()
                .load(actor, b, 255, 0, Width::B1, false)
                .unwrap(),
            0x93
        );
        assert_eq!(
            m.ownership_mut()
                .load(actor, b, 256, 0, Width::B1, false)
                .unwrap(),
            0
        );
        for _ in 0..2 {
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        }
        assert_eq!(m.cpu(w).unwrap().pc, 4);
        assert!(m.cpu(w).unwrap().stack.is_empty());
        assert!(m.cpu(w).unwrap().memories.is_empty());
        assert_eq!(
            m.ownership_mut()
                .load(actor, b, 599, 0, Width::B1, false)
                .unwrap(),
            0x93
        );
    }
}
