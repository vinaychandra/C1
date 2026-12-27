//! Public admission regressions for exact policy, immutable versions and reset revocation.
//!
//! These tests submit portable bytes through the real translator and observe native
//! execution, including pending returns and ownership-backed boot memory faults.
use c1_isa::{Signature, Ty};
use c1_platform::admission::*;

/// Encode readable Wasm fixtures without bypassing the admission translator.
fn bytes(source: &str) -> Vec<u8> {
    wat::parse_str(source).unwrap()
}
/// Approve exact fixture bytes and identities for a no-argument `run` returning i32.
fn requirement(a: &Admission, p: &Provider, wasm: &[u8]) -> Requirement {
    Requirement {
        package: wasm.to_vec(),
        producer: a.producer(),
        provider: p.clone(),
        export: "run".into(),
        signature: Signature {
            params: vec![],
            results: vec![Ty::I32],
        },
    }
}
/// Collect native results within a bounded step budget, failing if execution stalls.
fn finish(e: &mut Execution<'_>) -> Vec<u64> {
    for _ in 0..1000 {
        if let Some(result) = e.result() {
            return result.to_vec();
        }
        e.step().unwrap();
    }
    panic!("execution did not finish")
}
/// Identity and contract mismatches are refused before a trapping initializer can run.
#[test]
fn rejects_substitution_before_start_and_rejects_imports() {
    let a = Admission::new();
    let foreign = Admission::new();
    let p = a.provider();
    let other = a.provider();
    let wasm = bytes(
        "(module (func $start unreachable) (start $start) (func (export \"run\") (result i32) i32.const 42))",
    );
    let artifact = a.translate(&wasm, &p).unwrap();
    let mut policy = requirement(&a, &p, &wasm);
    policy.provider = other;
    assert!(a.authorize(&artifact, &policy, &[]).is_err());
    policy.provider = p.clone();
    policy.producer = foreign.producer();
    assert!(a.authorize(&artifact, &policy, &[]).is_err());
    policy.producer = a.producer();
    policy.package.push(0);
    assert!(a.authorize(&artifact, &policy, &[]).is_err());
    policy.package = wasm.clone();
    policy.signature.results = vec![Ty::I64];
    assert!(a.authorize(&artifact, &policy, &[]).is_err());
    policy.signature.results = vec![Ty::I32];
    assert!(a.authorize(&artifact, &policy, &[1]).is_err());
    assert!(foreign.authorize(&artifact, &policy, &[]).is_err());
    assert!(a.translate(&wasm, &foreign.provider()).is_err());
    let imported = bytes("(module (import \"x\" \"run\" (func)) (export \"run\" (func 0)))");
    assert!(a.translate(&imported, &p).is_err());
    // The otherwise authorized module really has a trapping start, proving
    // denial did not rely on omitting or running that start during admission.
    let launch = a.authorize(&artifact, &policy, &[]).unwrap();
    let mut execution = launch.start().unwrap();
    assert!(matches!(
        execution.step().unwrap(),
        c1_platform::machine::Step::Fault { .. }
    ));
}

/// Both reset labels revoke old capabilities while fresh provider lifetimes remain usable.
#[test]
fn reset_invalidates_old_execution_launch_provider_and_artifact() {
    for kind in [Reset::Cold, Reset::Warm] {
        let mut a = Admission::new();
        let p = a.provider();
        let wasm = bytes("(module (func (export \"run\") (result i32) i32.const 42))");
        let policy = requirement(&a, &p, &wasm);
        let artifact = a.translate(&wasm, &p).unwrap();
        let launch = a.authorize(&artifact, &policy, &[]).unwrap();
        let mut execution = launch.start().unwrap();
        execution.step().unwrap();
        a.reset(kind);
        assert!(execution.step().is_err());
        assert!(launch.start().is_err());
        assert!(a.translate(&wasm, &p).is_err());
        assert!(a.authorize(&artifact, &policy, &[]).is_err());
        let fresh = a.provider();
        let artifact = a.translate(&wasm, &fresh).unwrap();
        let launch = a
            .authorize(&artifact, &requirement(&a, &fresh, &wasm), &[])
            .unwrap();
        assert_eq!(finish(&mut launch.start().unwrap()), [42]);
    }
}

/// Publishing a new launch leaves an in-flight native return and old resolutions intact.
#[test]
fn replacement_keeps_old_native_call_and_return_live() {
    let a = Admission::new();
    let p = a.provider();
    let make = |value| {
        let wasm = bytes(&format!(
            "(module (func $callee (result i32) i32.const {value}) (func (export \"run\") (result i32) call $callee i32.const 1 i32.add))"
        ));
        let artifact = a.translate(&wasm, &p).unwrap();
        a.authorize(&artifact, &requirement(&a, &p, &wasm), &[])
            .unwrap()
    };
    let mut binding = a.bind(make(41)).unwrap();
    let old = binding.resolve().unwrap();
    let mut pending = old.start().unwrap();
    for _ in 0..20 {
        if pending.depth() > 0 {
            break;
        }
        pending.step().unwrap();
    }
    assert!(
        pending.depth() > 0,
        "real native CALL has a private return frame"
    );
    assert_eq!(binding.version(), 1);
    a.replace(&mut binding, make(99)).unwrap();
    assert_eq!(binding.version(), 2);
    let new = binding.resolve().unwrap();
    assert_eq!(finish(&mut new.start().unwrap()), [100]);
    assert_eq!(finish(&mut pending), [42]);
    assert_eq!(finish(&mut old.start().unwrap()), [42]);
    let foreign = Admission::new();
    assert!(foreign.replace(&mut binding, make(5)).is_err());
    assert_eq!(binding.version(), 2);
    let wrong = a.provider();
    let wasm = bytes("(module (func (export \"run\") (result i32) i32.const 10))");
    let artifact = a.translate(&wasm, &wrong).unwrap();
    let substitute = a
        .authorize(&artifact, &requirement(&a, &wrong, &wasm), &[])
        .unwrap();
    assert!(
        a.replace(&mut binding, substitute).is_err(),
        "an isolated launch approval must not widen this binding's provider contract"
    );
    assert_eq!(binding.version(), 2);
}

/// Replacing the linked provider preserves the old callee's return into the unchanged caller.
#[test]
fn linked_provider_replacement_preserves_outstanding_native_return() {
    let a = Admission::new();
    let caller_owner = a.provider();
    let provider_owner = a.provider();
    let caller_bytes = bytes(
        "(module (func (result i32) unreachable) (func (export \"run\") (result i32) call 0 i32.const 1 i32.add))",
    );
    let caller = a.translate(&caller_bytes, &caller_owner).unwrap();
    let caller_policy = requirement(&a, &caller_owner, &caller_bytes);
    let old_bytes = bytes("(module (func (export \"run\") (result i32) i32.const 41))");
    let old = a.translate(&old_bytes, &provider_owner).unwrap();
    let mut binding = a
        .bind_linked(
            &caller,
            &caller_policy,
            &old,
            &requirement(&a, &provider_owner, &old_bytes),
        )
        .unwrap();
    let resolved = binding.resolve().unwrap();
    let mut pending = resolved.start().unwrap();
    for _ in 0..20 {
        if pending.depth() == 1 {
            break;
        }
        pending.step().unwrap();
    }
    assert_eq!(pending.depth(), 1, "provider entered by real native CALL");
    assert!(pending.result().is_none());
    let new_bytes = bytes("(module (func (export \"run\") (result i32) i32.const 99))");
    let new = a.translate(&new_bytes, &provider_owner).unwrap();
    a.replace_linked(
        &mut binding,
        &new,
        &requirement(&a, &provider_owner, &new_bytes),
    )
    .unwrap();
    assert_eq!(binding.version(), 2);
    assert_eq!(pending.depth(), 1);
    assert_eq!(
        finish(&mut binding.resolve().unwrap().start().unwrap()),
        [100]
    );
    // The +1 is in the unchanged caller, after the old callee's pending return.
    assert_eq!(finish(&mut pending), [42]);
    assert_eq!(pending.depth(), 0);
    assert_eq!(finish(&mut resolved.start().unwrap()), [42]);
}

/// Build the exact anonymous caller template with its replaceable slot and add-one wrapper.
fn linked_caller() -> Vec<u8> {
    bytes(
        "(module (func (result i32) unreachable) (func (export \"run\") (result i32) call 0 i32.const 1 i32.add))",
    )
}

/// Compatible signatures cannot bypass identity policy or alter a binding after refusal.
#[test]
fn linked_approval_rejects_compatible_substitution_transactionally() {
    let a = Admission::new();
    let foreign = Admission::new();
    let c = a.provider();
    let p = a.provider();
    let caller_bytes = linked_caller();
    let caller = a.translate(&caller_bytes, &c).unwrap();
    let mut cp = requirement(&a, &c, &caller_bytes);
    let old_bytes = bytes("(module (func (export \"run\") (result i32) i32.const 41))");
    let old = a.translate(&old_bytes, &p).unwrap();
    let old_policy = requirement(&a, &p, &old_bytes);
    cp.provider = p.clone();
    assert!(a.bind_linked(&caller, &cp, &old, &old_policy).is_err());
    cp.provider = c.clone();
    cp.producer = foreign.producer();
    assert!(a.bind_linked(&caller, &cp, &old, &old_policy).is_err());
    cp.producer = a.producer();
    cp.package.push(0);
    assert!(a.bind_linked(&caller, &cp, &old, &old_policy).is_err());
    cp.package = caller_bytes;
    let new_bytes = bytes("(module (func (export \"run\") (result i32) i32.const 99))");
    let new = a.translate(&new_bytes, &p).unwrap();
    assert!(a.bind_linked(&caller, &cp, &new, &old_policy).is_err());
    let mut binding = a.bind_linked(&caller, &cp, &old, &old_policy).unwrap();
    assert!(a.replace_linked(&mut binding, &new, &old_policy).is_err());
    let wrong = a.provider();
    let substitute = a.translate(&new_bytes, &wrong).unwrap();
    assert!(
        a.replace_linked(
            &mut binding,
            &substitute,
            &requirement(&a, &wrong, &new_bytes)
        )
        .is_err()
    );
    let mut np = requirement(&a, &p, &new_bytes);
    np.producer = foreign.producer();
    assert!(a.replace_linked(&mut binding, &new, &np).is_err());
    np.producer = a.producer();
    np.signature.results = vec![Ty::I64];
    assert!(a.replace_linked(&mut binding, &new, &np).is_err());
    assert!(
        foreign
            .replace_linked(&mut binding, &new, &requirement(&a, &p, &new_bytes))
            .is_err()
    );
    assert_eq!(binding.version(), 1);
    assert_eq!(
        finish(&mut binding.resolve().unwrap().start().unwrap()),
        [42]
    );
}

/// Authorized but unsupported package shapes leave the old linked image executable.
#[test]
fn linked_profile_rejects_starts_resources_and_non_template_callers() {
    let a = Admission::new();
    let c = a.provider();
    let p = a.provider();
    let cb = linked_caller();
    let caller = a.translate(&cb, &c).unwrap();
    let cp = requirement(&a, &c, &cb);
    let good = bytes("(module (func (export \"run\") (result i32) i32.const 41))");
    let artifact = a.translate(&good, &p).unwrap();
    let pp = requirement(&a, &p, &good);
    let mut binding = a.bind_linked(&caller, &cp, &artifact, &pp).unwrap();
    for source in [
        "(module (func unreachable) (start 0) (func (export \"run\") (result i32) i32.const 9))",
        "(module (memory 1) (func (export \"run\") (result i32) i32.const 9))",
        "(module (global i32 (i32.const 9)) (func (export \"run\") (result i32) global.get 0))",
        "(module (func (result i32) i32.const 9) (func (export \"run\") (result i32) call 0))",
    ] {
        let wasm = bytes(source);
        let artifact = a.translate(&wasm, &p).unwrap();
        let policy = requirement(&a, &p, &wasm);
        assert!(a.bind_linked(&caller, &cp, &artifact, &policy).is_err());
        assert!(a.replace_linked(&mut binding, &artifact, &policy).is_err());
    }
    // A compatible authorized caller is still not the immutable caller template.
    let other = a.translate(&good, &c).unwrap();
    assert!(
        a.bind_linked(&other, &requirement(&a, &c, &good), &artifact, &pp)
            .is_err()
    );
    assert_eq!(binding.version(), 1);
    assert_eq!(
        finish(&mut binding.resolve().unwrap().start().unwrap()),
        [42]
    );
}

/// Composition preserves real local arithmetic and revokes every linked execution on reset.
#[test]
fn linked_nonconstant_provider_and_reset_freshness() {
    for kind in [Reset::Cold, Reset::Warm] {
        let mut a = Admission::new();
        let c = a.provider();
        let p = a.provider();
        let cb = linked_caller();
        let caller = a.translate(&cb, &c).unwrap();
        // Multi-byte code/body lengths, initialized local and real arithmetic.
        let wasm = bytes(&format!(
            "(module (func (export \"run\") (result i32) (local i32) {} i32.const 7 local.set 0 local.get 0 i32.const 6 i32.mul))",
            "nop ".repeat(140)
        ));
        let provider = a.translate(&wasm, &p).unwrap();
        let mut binding = a
            .bind_linked(
                &caller,
                &requirement(&a, &c, &cb),
                &provider,
                &requirement(&a, &p, &wasm),
            )
            .unwrap();
        let resolved = binding.resolve().unwrap();
        assert_eq!(finish(&mut resolved.start().unwrap()), [43]);
        let mut pending = resolved.start().unwrap();
        pending.step().unwrap();
        a.reset(kind);
        assert!(pending.step().is_err());
        assert!(resolved.start().is_err());
        assert!(binding.resolve().is_err());
        assert!(
            a.replace_linked(&mut binding, &provider, &requirement(&a, &p, &wasm))
                .is_err()
        );
    }
}

/// Boot snapshots enforce native read-only faults, writable RAM and reset freshness.
#[test]
fn bootstrap_uses_checked_owned_read_only_bindings_and_reset_freshness() {
    use c1_platform::devices::boot::BootProvision;
    let mut a = Admission::new();
    let p = a.provider();
    let wasm = bytes(
        "(module (memory 1 1) (memory 1 1) (memory 1 1) (func (export \"run\") (param i64) (result i32) local.get 0 i32.wrap_i64 i32.load8_u))",
    );
    let artifact = a.translate(&wasm, &p).unwrap();
    let mut policy = requirement(&a, &p, &wasm);
    policy.signature.params = vec![Ty::I64];
    let launch = a.authorize(&artifact, &policy, &[64]).unwrap();
    let provision = BootProvision {
        descriptor_address: 0x8000,
        pc: 0,
        mcp: 0x2000,
        operand: 0x10000..0x10100,
        call: 0x11000..0x11100,
        context: 2,
        header_offset: 64,
    };
    let mut descriptor = [0u8; 128];
    for (n, v) in [
        0, 0x2000, 0x10008, 0x10000, 0x10000, 0x10100, 0x11000, 0x11000, 0x11100, 2,
    ]
    .iter()
    .enumerate()
    {
        put(&mut descriptor, n * 8, *v);
    }
    let mut info = vec![0; 4096];
    info[64..72].copy_from_slice(b"WASMBOOT");
    let controller = 0x8000_0000_0001_0000;
    let timer = 0x8000_0000_0003_0000;
    for (field, value) in [
        (8, 2 << 32),
        (16, 256),
        (64, controller),
        (72, timer),
        (128, 320),
        (136, 3),
        (144, 32),
    ] {
        put(&mut info, 64 + field, value);
    }
    for (n, row) in [
        [0, 0x10000, 2],
        [0x10000, 0x4000, 0x201],
        [1 << 63, 0x40000, 3],
    ]
    .iter()
    .enumerate()
    {
        for (j, v) in row.iter().enumerate() {
            put(&mut info, 320 + n * 32 + j * 8, *v);
        }
    }
    let input = BootInputs {
        provision,
        descriptor,
        info,
        firmware: vec![7; 16],
        info_physical: 0x4000,
        controller_base: controller,
        timer_base: timer,
    };
    let mut bad = input.clone();
    bad.info[64] = 0;
    assert!(a.approve_boot(&launch, bad).is_err());
    let mut bad = input.clone();
    bad.descriptor[0x48] ^= 1;
    assert!(a.approve_boot(&launch, bad).is_err());
    let mut bad = input.clone();
    bad.provision.pc = 4;
    assert!(a.approve_boot(&launch, bad).is_err());
    let boot = a.approve_boot(&launch, input.clone()).unwrap();
    let mut execution = boot.start().unwrap();
    assert_eq!(finish(&mut execution), [b'W' as u64]);
    for (body, expected) in [
        ("i32.const 0 i32.load8_u 1", Some(7)),
        ("i32.const 0 i32.load8_u 2", Some(0)),
        (
            "i32.const 0 i32.const 9 i32.store8 2 i32.const 0 i32.load8_u 2",
            Some(9),
        ),
        ("i32.const 64 i32.const 0 i32.store8 0 i32.const 1", None),
        ("i32.const 0 i32.const 0 i32.store8 1 i32.const 1", None),
    ] {
        let wasm = bytes(&format!(
            "(module (memory 1 1) (memory 1 1) (memory 1 1) (func (export \"run\") (param i64) (result i32) {body}))"
        ));
        let artifact = a.translate(&wasm, &p).unwrap();
        let mut policy = requirement(&a, &p, &wasm);
        policy.signature.params = vec![Ty::I64];
        let launch = a.authorize(&artifact, &policy, &[64]).unwrap();
        let boot = a.approve_boot(&launch, input.clone()).unwrap();
        let mut e = boot.start().unwrap();
        if let Some(value) = expected {
            assert_eq!(finish(&mut e), [value]);
        } else {
            let mut faulted = false;
            for _ in 0..20 {
                if matches!(e.step().unwrap(), c1_platform::machine::Step::Fault { .. }) {
                    faulted = true;
                    break;
                }
            }
            assert!(faulted, "boot read-only binding allowed a store");
        }
    }
    a.reset(Reset::Warm);
    assert!(boot.start().is_err());
    assert!(execution.step().is_err());
    let fresh = a.provider();
    let wasm = bytes(
        "(module (memory 1 1) (memory 1 1) (memory 1 1) (func (export \"run\") (param i64) (result i32) i32.const 0 i32.load8_u 1))",
    );
    let artifact = a.translate(&wasm, &fresh).unwrap();
    let mut policy = requirement(&a, &fresh, &wasm);
    policy.signature.params = vec![Ty::I64];
    let launch = a.authorize(&artifact, &policy, &[64]).unwrap();
    let mut warm_inputs = input;
    warm_inputs.firmware[0] = 8;
    let warm = a.approve_boot(&launch, warm_inputs.clone()).unwrap();
    warm_inputs.firmware[0] = 99; // cannot substitute the approved snapshot
    assert_eq!(finish(&mut warm.start().unwrap()), [8]);
}
/// Populate one little-endian 64-bit boot-format field at a byte offset.
fn put(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// Invalid stack/local use and native words fail admission; valid locals begin zeroed.
#[test]
fn unproved_stack_reads_are_rejected_before_publication_and_locals_are_zeroed() {
    let a = Admission::new();
    let p = a.provider();
    for source in [
        "(module (func (export \"run\") (result i32) local.get 0))",
        "(module (func (export \"run\") (result i32) i32.add))",
        "(module (func (export \"run\") (result i32) i64.const 1))",
    ] {
        assert!(a.translate(&bytes(source), &p).is_err());
    }
    // There is deliberately no native-word admission API, including a way to
    // submit reserve-only advances followed by an unproved stack read.
    assert!(a.translate(&[1, 0, 0, 0x3d], &p).is_err());
    let wasm = bytes("(module (func (export \"run\") (result i32) (local i32) local.get 0))");
    let artifact = a.translate(&wasm, &p).unwrap();
    let launch = a
        .authorize(&artifact, &requirement(&a, &p, &wasm), &[])
        .unwrap();
    assert_eq!(finish(&mut launch.start().unwrap()), [0]);
}

/// Reusing unsigned source staging cannot change a retained approved image or its result.
#[test]
fn offline_unsigned_bytes_are_owned_and_execute_standard_translation() {
    let a = Admission::new();
    let p = a.provider();
    let mut wasm = bytes("(module (func (export \"run\") (result i32) i32.const 42))");
    let policy = requirement(&a, &p, &wasm);
    let artifact = a.translate(&wasm, &p).unwrap();
    wasm.fill(0); // source staging can be reused; not the published image
    let launch = a.authorize(&artifact, &policy, &[]).unwrap();
    let mut execution = launch.start().unwrap();
    assert_eq!(finish(&mut execution), [42]);
    assert!(a.translate(&wasm, &p).is_err());
}
