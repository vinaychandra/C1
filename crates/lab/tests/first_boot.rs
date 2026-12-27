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
