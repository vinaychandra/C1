//! Exercise the shipped First Boot command, including real sandboxed Rust compilation.
#![cfg(target_os = "macos")]

use std::process::Command;

/// Check that both workers are interrupted before the first one finishes.
#[test]
fn first_boot_preempts_both_workers_and_reaches_idle() {
    let out = Command::new(env!("CARGO_BIN_EXE_c1-lab"))
        .arg("first-boot")
        .output()
        .unwrap();
    let trace = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{trace}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut rest = trace.as_str();
    for event in [
        "scheduler -> A",
        "timer interrupted A",
        "IRQ -> scheduler",
        "scheduler -> B",
        "timer interrupted B",
        "IRQ -> scheduler",
        "scheduler -> A (resume)",
    ] {
        rest = rest
            .split_once(event)
            .unwrap_or_else(|| panic!("missing {event}: {trace}"))
            .1;
    }
    for event in [
        "A finished: 528",
        "B finished: 300",
        "released A",
        "released B",
        "idle: WAIT",
    ] {
        assert_eq!(trace.matches(event).count(), 1, "{event}: {trace}");
    }
}
/// Check the guest path before provisioning: no host callback can substitute for these words.
#[test]
fn lifecycle_guests_are_real_base_c1_images() {
    let source = |file: &str| {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../os/first-boot")
                .join(file),
        )
        .expect("missing First Boot guest")
    };
    let build = |file: &str, imports: &[&str]| {
        let wasm = c1_frontend::compile(&source(file), true).unwrap();
        c1_translate::translate_with_system_imports(&wasm, 0, imports).unwrap()
    };
    let os = build(
        "lifecycle.rs",
        &[
            "domain_create",
            "domain_retire",
            "context_switch",
            "context_release",
            "device_write32",
            "device_write64",
        ],
    );
    for word in [
        0xe0300001, 0xe0300004, 0xe0030000, 0xe0300021, 0xe0330006, 0xe0330007,
    ] {
        assert!(os.words.contains(&word), "missing {word:x}");
    }
    for file in ["faulting.rs", "replacement.rs"] {
        let image = build(file, &[]);
        let mut cpu = c1_cpu::Cpu::new(&image, "run", &[]).unwrap();
        assert_eq!(cpu.memories.len(), 1);
        assert_eq!(cpu.memories[0].len(), 65536);
        let mut trap = None;
        for _ in 0..5000 {
            if let Err(fault) = cpu.step() {
                trap = Some(fault);
                break;
            }
            if cpu.result.is_some() {
                break;
            }
        }
        if file == "faulting.rs" {
            assert!(trap.is_some());
            assert!(cpu.memories[0].windows(4).any(|w| w == [0xa5; 4]));
        } else {
            assert_eq!(cpu.result, Some(vec![820]));
        }
    }
}
/// Exercise the entire lifecycle through guest-issued switches and management operations.
#[test]
fn phase_one_replaces_a_failed_worker_without_losing_its_peer() {
    let out = Command::new(env!("CARGO_BIN_EXE_c1-lab"))
        .args(["first-boot", "--lifecycle"])
        .output()
        .unwrap();
    let trace = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{trace} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut rest = trace.as_str();
    for event in [
        "timer interrupted A",
        "scheduler -> B",
        "B fault",
        "scheduler -> A (resume)",
        "retired B",
        "released B",
        "admitted C",
        "created C",
        "stale B",
        "scheduler -> C (start)",
        "timer interrupted C",
        "scheduler -> C (resume)",
    ] {
        rest = rest
            .split_once(event)
            .unwrap_or_else(|| panic!("missing {event}: {trace}"))
            .1;
    }
    for event in [
        "A finished: 528",
        "C finished: 820",
        "retired A",
        "released A",
        "retired C",
        "released C",
        "idle: WAIT",
    ] {
        assert_eq!(trace.matches(event).count(), 1, "{event}: {trace}");
    }
    assert!(!trace.contains("B finished"));
}
