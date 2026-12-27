//! Native execution over authoritative mapped memory. Tests compare CPU results
//! with backing bytes and fault diagnostics, including accesses that cross a page
//! boundary or use a mapping changed after admission.

use c1_cpu::Config;
use c1_isa::{Function, Image, Memory};
use c1_platform::{
    contexts::*,
    devices::Devices,
    machine::*,
    ownership::{AddressWidth, Rights, Width},
};

/// Builds a native entry with one declared memory page and no data initialization.
fn image(words: &[u32]) -> Image {
    let mut i = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 16,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i.memories.push(Memory {
        min: 1,
        ..Default::default()
    });
    i
}

/// Neither fetching nor supplying a load word can access memory on an external CPU without its port.
#[test]
fn external_cpu_requires_an_authoritative_port() {
    let mut code = image(&[0x40000000]);
    code.functions[0].sig.params = vec![c1_isa::Ty::I64];
    let mut cpu = c1_cpu::Cpu::with_external_memory(&code, "run", &[0], Config::default()).unwrap();
    assert!(cpu.memories.is_empty());
    for fetched in [false, true] {
        let fault = if fetched {
            cpu.step_word(0x40000000)
        } else {
            cpu.step()
        }
        .unwrap_err();
        assert_eq!((fault.cause, fault.pc), (0, 0));
        assert_eq!(cpu.stack, [0]);
    }
}

/// Admission checks binding count, domain, width, initialization policy and maximum extent.
#[test]
fn admission_rejects_foreign_width_count_initialization_and_future_extent() {
    let good = image(&[0x01000000]);
    let mut narrow = good.clone();
    narrow.memories[0].max = Some(1);
    let mut initialized = good.clone();
    initialized.memories[0].data.push((0, vec![1]));
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let foreign = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 4);
    let actor = m.memory_domain(d).unwrap();
    let other = m.memory_domain(foreign).unwrap();
    assert_ne!(actor, other);
    assert_eq!(m.memory_domain(d).unwrap(), actor);
    let mut bindings = vec![];
    for (a, width) in [
        (actor, AddressWidth::I32),
        (other, AddressWidth::I32),
        (actor, AddressWidth::I64),
    ] {
        let mem = m
            .ownership_mut()
            .create_memory(a, width, 1, 2, false)
            .unwrap();
        bindings.push(m.ownership_mut().bind_memory(a, mem, Rights::RW).unwrap());
    }
    for (code, bs, config) in [
        (&good, vec![], Config::default()),
        (&good, vec![bindings[1]], Config::default()),
        (&good, vec![bindings[2]], Config::default()),
        (&initialized, vec![bindings[0]], Config::default()),
        (
            &good,
            vec![bindings[0]],
            Config {
                memory_policy: vec![Default::default()],
                ..Default::default()
            },
        ),
        (&narrow, vec![bindings[0]], Config::default()),
    ] {
        assert!(
            m.provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                code,
                "run",
                &[],
                config,
                &bs
            )
            .is_err()
        );
    }
    assert!(
        m.provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &good,
            "run",
            &[],
            Config::default(),
            &[bindings[0]]
        )
        .is_ok()
    );
}

/// Bounds, alignment and rights faults precede page faults; a split store never leaves a partial write.
#[test]
fn mapped_fault_priority_and_split_store_are_precise() {
    // bounds > alignment > binding rights > ascending page checks.
    for (address, opcode, binding_rights, lower, cause, at, reason) in [
        (131071, 0x4e010000, Rights::READ, 0, 0x20, 131071, 0),
        (65535, 0x89010000, Rights::READ, 0, 0x23, 65535, 0),
        (65534, 0x4e010000, Rights::READ, 0, 0x21, 65534, 0),
        (65534, 0x4e010000, Rights::RW, 0, 0x22, 65534, 0),
        (65534, 0x4e010000, Rights::RW, 1, 0x22, 65534, 1 << 34),
        (65534, 0x4e010000, Rights::RW, 2, 0x24, 65536, 0),
        (65532, 0x90010000, Rights::READ, 2, 0x21, 65532, 0),
        (65532, 0x90010000, Rights::WRITE, 2, 0x21, 65532, 0),
        (65532, 0x90010000, Rights::RW, 1, 0x22, 65532, 1 << 34),
    ] {
        let mut code = image(&[opcode]);
        code.memories.push(Memory {
            min: 2,
            ..Default::default()
        });
        code.functions[0].sig.params = vec![c1_isa::Ty::I64; 2];
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
        let actor = m.memory_domain(d).unwrap();
        let owner = m.ownership_mut().provision_domain().unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(owner, AddressWidth::I32, 2, 2, false)
            .unwrap();
        let own = m
            .ownership_mut()
            .bind_memory(owner, mem, Rights::RW)
            .unwrap();
        m.ownership_mut()
            .store(owner, own, 65534, 0, Width::B4, false, 0x12345678)
            .unwrap();
        let window = m
            .ownership_mut()
            .create_window(actor, AddressWidth::I32, 2)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_window(actor, window, binding_rights)
            .unwrap();
        let upper = m
            .ownership_mut()
            .issue(owner, mem, 1, 1, actor, Rights::RW)
            .unwrap();
        m.ownership_mut()
            .map_window(actor, window, 1, upper, 1, 1, Rights::RW)
            .unwrap();
        m.ownership_mut().revoke(owner, upper).unwrap();
        if lower != 0 {
            let rights = if lower == 1 { Rights::READ } else { Rights::RW };
            let grant = m
                .ownership_mut()
                .issue(owner, mem, 0, 1, actor, rights)
                .unwrap();
            m.ownership_mut()
                .map_window(actor, window, 0, grant, 0, 1, rights)
                .unwrap();
        }
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &[address, 99],
                Config::default(),
                &[binding, binding],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        let Step::Fault { fault, .. } = m.step().unwrap() else {
            panic!("expected precise fault")
        };
        let rights = if opcode == 0x90010000 { 3 } else { 2 };
        assert_eq!(
            (fault.pc, fault.cause, fault.info0, fault.info1),
            (0, cause, at, 1 | (rights << 32) | (2 << 41) | reason)
        );
        assert_eq!(m.cpu(w).unwrap().stack, [address, 99]);
        assert_eq!(m.cpu(w).unwrap().pc, 0);
        assert_eq!(
            m.ownership_mut()
                .load(owner, own, 65534, 0, Width::B4, false)
                .unwrap(),
            0x12345678
        );
    }
}

/// Surrender preserves logical size but leaves a hole; reacquisition returns zeros instead of the old bytes.
#[test]
fn surrendered_hole_is_not_revocation_and_reacquired_page_is_zero() {
    for reacquire in [false, true] {
        let code = image(&[0x04000000, 0x40000000]);
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c.provision_domain([]).unwrap();
        let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
        let actor = m.memory_domain(d).unwrap();
        let mem = m
            .ownership_mut()
            .create_memory(actor, AddressWidth::I32, 1, 1, true)
            .unwrap();
        let binding = m
            .ownership_mut()
            .bind_memory(actor, mem, Rights::RW)
            .unwrap();
        m.ownership_mut()
            .store(actor, binding, 0, 0, Width::B4, false, 42)
            .unwrap();
        let w = m
            .provision_mapped(
                d,
                ContextSpec::worker(1, 1, 1, 0),
                &code,
                "run",
                &[],
                Config::default(),
                &[binding],
            )
            .unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        m.step().unwrap();
        m.ownership_mut().surrender(actor, mem, 0).unwrap();
        assert_eq!(m.ownership_mut().size(actor, binding).unwrap(), 1);
        if reacquire {
            m.ownership_mut().reacquire(actor, mem, 0).unwrap();
        }
        let step = m.step().unwrap();
        if reacquire {
            assert!(matches!(step, Step::Instruction { .. }));
            assert_eq!(m.cpu(w).unwrap().stack, [0]);
        } else {
            let Step::Fault { fault, .. } = step else {
                panic!("hole")
            };
            assert_eq!((fault.cause, fault.info0), (0x22, 0));
            assert_eq!(m.cpu(w).unwrap().pc, 4);
        }
    }
}

/// Native size reads the owner's new page count and the empty window's capacity, not a private RAM length.
#[test]
fn mapped_size_tracks_owned_growth_and_empty_window_capacity() {
    let mut code = image(&[0x2b000000, 0x2b000000, 0x3b000001]);
    code.memories.push(Memory {
        wide: true,
        min: 1,
        ..Default::default()
    });
    code.records.insert(16, 1);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
    let actor = m.memory_domain(d).unwrap();
    let o = m.ownership_mut();
    let mem = o
        .create_memory(actor, AddressWidth::I32, 1, 2, false)
        .unwrap();
    let win = o.create_window(actor, AddressWidth::I64, 12).unwrap();
    let owned = o.bind_memory(actor, mem, Rights::RW).unwrap();
    let borrowed = o.bind_window(actor, win, Rights::READ).unwrap();
    let w = m
        .provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[],
            Config::default(),
            &[owned, borrowed],
        )
        .unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    assert_eq!(m.step().unwrap(), Step::Instruction { context: w, pc: 0 });
    assert_eq!(m.ownership_mut().grow(actor, owned, 1), Ok(1));
    for pc in [4, 8] {
        assert_eq!(m.step().unwrap(), Step::Instruction { context: w, pc });
    }
    assert_eq!(m.cpu(w).unwrap().stack, [1, 2, 12]);
    assert!(m.cpu(w).unwrap().memories.is_empty());
}

/// An unsupported request reports the illegal word without changing operands or authoritative backing.
#[test]
fn unsupported_mapped_paths_do_not_fall_back_to_local_ram() {
    let opcode = 0xe0300045;
    let code = image(&[opcode]);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
    let actor = m.memory_domain(d).unwrap();
    let mem = m
        .ownership_mut()
        .create_memory(actor, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(actor, mem, Rights::RW)
        .unwrap();
    let w = m
        .provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &code,
            "run",
            &[],
            Config::default(),
            &[binding],
        )
        .unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("unsupported must fail")
    };
    assert_eq!((fault.pc, fault.cause, fault.info0), (0, 0, opcode.into()));
    assert!(m.cpu(w).unwrap().stack.is_empty());
    assert_eq!(
        m.ownership_mut()
            .load(actor, binding, 0, 0, Width::B4, false)
            .unwrap(),
        0
    );
}

/// Boots a single-word context and binds each local memory index to one observable backing page.
fn one_word<'a>(
    code: &'a Image,
    args: &[u64],
) -> (
    Machine<'a>,
    ContextId,
    u64,
    c1_platform::ownership::BindingId,
) {
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
    let actor = m.memory_domain(d).unwrap();
    let width = if code.memories[0].wide {
        AddressWidth::I64
    } else {
        AddressWidth::I32
    };
    let mem = m
        .ownership_mut()
        .create_memory(actor, width, 1, 1, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(actor, mem, Rights::RW)
        .unwrap();
    let bindings = vec![binding; code.memories.len()];
    let w = m
        .provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            code,
            "run",
            args,
            Config::default(),
            &bindings,
        )
        .unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    (m, w, actor, binding)
}

/// Compact and extended forms truncate the i32 address, then apply the offset and exact scalar width.
#[test]
fn scalar_shapes_use_native_decode_and_extension_on_mapped_bytes() {
    let widths = [
        4, 8, 4, 8, 1, 1, 2, 2, 1, 1, 2, 2, 4, 4, 4, 8, 4, 8, 1, 2, 1, 2, 4,
    ];
    for (variant, width) in widths.into_iter().enumerate() {
        for extended in [false, true] {
            let op = if extended { 0x60 } else { 0x40 } + variant as u32;
            let mut code = image(&[(op << 24) | if extended { 8 } else { 0x10008 }]);
            code.memories.push(code.memories[0].clone());
            code.records.insert(64, 8);
            code.records.insert(72, 1);
            let store = variant >= 14;
            let mut args = vec![(1 << 32) | 8]; // declared i32 truncation, plus static offset 8
            if store {
                args.push(u64::MAX);
            }
            code.functions[0].sig.params = vec![c1_isa::Ty::I64; args.len()];
            let (mut m, w, actor, binding) = one_word(&code, &args);
            if !store {
                m.ownership_mut()
                    .store(actor, binding, 16, 0, Width::B8, false, u64::MAX)
                    .unwrap();
            }
            assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
            let mask = u64::MAX >> (64 - width * 8);
            if store {
                assert!(m.cpu(w).unwrap().stack.is_empty());
                assert_eq!(
                    m.ownership_mut()
                        .load(actor, binding, 16, 0, Width::B8, false)
                        .unwrap(),
                    mask
                );
            } else {
                let expected = match variant {
                    0 | 2 | 4 | 6 => u32::MAX as u64,
                    8 | 10 | 12 => u64::MAX,
                    _ => mask,
                };
                assert_eq!(m.cpu(w).unwrap().stack, [expected]);
            }
            assert_eq!(m.cpu(w).unwrap().pc, 4);
        }
    }
}

/// Each extended atomic touches only its encoded byte width and returns the original value when required.
#[test]
fn extended_atomics_preserve_old_values_and_narrow_writes() {
    for variant in 0..63u64 {
        let operation = variant / 7;
        let bytes = [1, 2, 4, 1, 2, 4, 8][(variant % 7) as usize];
        let mut code = image(&[0xbf000008]);
        code.records.insert(64, 8);
        code.records.insert(72, variant << 32);
        let mut args = vec![8];
        if operation != 0 {
            args.push(3);
        }
        if operation == 8 {
            args.push(9);
        }
        code.functions[0].sig.params = vec![c1_isa::Ty::I64; args.len()];
        let (mut m, w, actor, binding) = one_word(&code, &args);
        let mask = u64::MAX >> (64 - bytes * 8);
        m.ownership_mut()
            .store(actor, binding, 16, 0, Width::B8, false, !mask | 3)
            .unwrap();
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
        let new = match operation {
            0 | 1 | 4 | 5 | 7 => 3,
            2 => 6,
            3 | 6 => 0,
            8 => 9,
            _ => unreachable!(),
        };
        assert_eq!(
            m.ownership_mut()
                .load(actor, binding, 16, 0, Width::B8, false)
                .unwrap(),
            !mask | new,
            "variant {variant}, width {bytes}"
        );
        assert_eq!(
            m.cpu(w).unwrap().stack,
            if operation == 1 { vec![] } else { vec![3] }
        );
    }
}

/// Address addition and end overflow report distinct diagnostics, and a missing record faults before stack access.
#[test]
fn wide_overflow_and_record_failures_preserve_preinstruction_state() {
    for (address, offset, cause, info0, info1) in [
        (u64::MAX, 1, 0x20, 0, (1 << 32) | (1 << 39) | (2 << 41)),
        (
            u64::MAX,
            0,
            0x20,
            u64::MAX,
            (1 << 32) | (2 << 39) | (2 << 41),
        ),
        (65536, 0, 0x20, 65536, (1 << 32) | (2 << 41)),
    ] {
        let mut code = image(&[0x60000008]);
        code.memories[0].wide = true;
        code.functions[0].sig.params = vec![c1_isa::Ty::I64];
        code.records.insert(64, offset);
        code.records.insert(72, 0);
        let (mut m, w, _, _) = one_word(&code, &[address]);
        let Step::Fault { fault, .. } = m.step().unwrap() else {
            panic!("overflow")
        };
        assert_eq!(
            (fault.cause, fault.info0, fault.info1),
            (cause, info0, info1)
        );
        assert_eq!(m.cpu(w).unwrap().stack, [address]);
        assert_eq!(m.cpu(w).unwrap().pc, 0);
    }
    let code = image(&[0x60000008]);
    let (mut m, w, _, _) = one_word(&code, &[]);
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("record fault before stack")
    };
    assert_eq!(fault.cause, 0x60);
    assert_eq!(fault.info0, 0);
    assert_eq!(m.cpu(w).unwrap().pc, 0);
}

/// The reader and trusted backing inspection see the same native write, with no private RAM in either CPU.
#[test]
fn native_store_and_load_use_one_authoritative_backing() {
    let writer = image(&[0x04000000, 0x0400002a, 0x4e000000, 0xe0310000]);
    let reader = image(&[0x04000000, 0x40000000]);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let d = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
    let actor = m.memory_domain(d).unwrap();
    let mem = m
        .ownership_mut()
        .create_memory(actor, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(actor, mem, Rights::RW)
        .unwrap();
    let a = m
        .provision_mapped(
            d,
            ContextSpec::worker(1, 1, 1, 0),
            &writer,
            "run",
            &[],
            Config::default(),
            &[binding],
        )
        .unwrap();
    let b = m
        .provision_mapped(
            d,
            ContextSpec::worker(2, 2, 2, 0),
            &reader,
            "run",
            &[],
            Config::default(),
            &[binding],
        )
        .unwrap();
    m.contexts.provision_route(Route::Scheduler(a), b).unwrap();
    m.contexts.bootstrap(0, a).unwrap();
    for _ in 0..6 {
        assert!(!matches!(m.step().unwrap(), Step::Fault { .. }));
    }
    assert_eq!(m.cpu(b).unwrap().stack, [42]);
    assert_eq!(
        m.ownership_mut()
            .load(actor, binding, 0, 0, Width::B4, false)
            .unwrap(),
        42
    );
    assert!(m.cpu(a).unwrap().memories.is_empty());
    assert!(m.cpu(b).unwrap().memories.is_empty());
}

/// The borrower sees the atomic update through a late-published alias, then faults on the next load after revocation.
#[test]
fn native_atomic_alias_then_revocation_on_next_load() {
    let writer = image(&[0x04000000, 0x04000007, 0x90000000, 0xe0310000]);
    let reader = image(&[0x04000000, 0x82000000, 0x04000000, 0x40000000]);
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = c.provision_domain([]).unwrap();
    let borrower = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 2);
    let o = m.memory_domain(owner).unwrap();
    let b = m.memory_domain(borrower).unwrap();
    let mem = m
        .ownership_mut()
        .create_memory(o, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let own = m.ownership_mut().bind_memory(o, mem, Rights::RW).unwrap();
    let window = m
        .ownership_mut()
        .create_window(b, AddressWidth::I32, 1)
        .unwrap();
    let borrowed = m
        .ownership_mut()
        .bind_window(b, window, Rights::RW)
        .unwrap();
    let grant = m
        .ownership_mut()
        .issue(o, mem, 0, 1, b, Rights::READ)
        .unwrap();
    let a = m
        .provision_mapped(
            owner,
            ContextSpec::worker(1, 1, 1, 0),
            &writer,
            "run",
            &[],
            Config::default(),
            &[own],
        )
        .unwrap();
    let r = m
        .provision_mapped(
            borrower,
            ContextSpec::worker(2, 2, 2, 0),
            &reader,
            "run",
            &[],
            Config::default(),
            &[borrowed],
        )
        .unwrap();
    m.contexts.provision_route(Route::Scheduler(a), r).unwrap();
    m.contexts.bootstrap(0, a).unwrap();
    for step in 0..7 {
        if step == 5 {
            // Publish after admission and after the borrower's address push.
            m.ownership_mut()
                .map_window(b, window, 0, grant, 0, 1, Rights::READ)
                .unwrap();
        }
        assert!(!matches!(m.step().unwrap(), Step::Fault { .. }));
    }
    assert_eq!(m.cpu(a).unwrap().stack, [0, 0]);
    assert_eq!(m.cpu(r).unwrap().stack, [7, 0]);
    m.ownership_mut().revoke(o, grant).unwrap();
    let Step::Fault { fault, .. } = m.step().unwrap() else {
        panic!("revoked load must fault")
    };
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (12, 0x24, 0, (1 << 32) | (2 << 41))
    );
    assert_eq!(m.cpu(r).unwrap().stack, [7, 0]);
    assert_eq!(m.cpu(r).unwrap().pc, 12);
}
