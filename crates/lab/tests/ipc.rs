//! Verify the shipped Rust IPC programs, not an emulation of their protocol.
#![cfg(target_os = "macos")]

/// Each endpoint has one private page and three dedicated, page-aligned IPC slots.
#[test]
fn guest_layout_and_authority_are_explicit() {
    for (file, imports) in [
        (
            "client.rs",
            ["context_yield", "grant_issue_handle", "grant_revoke"],
        ),
        (
            "service.rs",
            ["context_yield", "window_map", "window_release"],
        ),
    ] {
        let source = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../os/ipc")
                .join(file),
        )
        .expect("missing IPC guest");
        let bytes = c1_frontend::compile(&source, true).unwrap();
        assert!(c1_translate::translate_with_features(&bytes, 0).is_err());
        let image = c1_translate::translate_with_system_imports(&bytes, 0, &imports).unwrap();
        assert_eq!(image.memories.len(), 1);
        assert_eq!(image.memories[0].min, 4, "{file}");
        assert!(image.memories[0].data.is_empty());
        assert!(image.words.contains(&0xe0310000));
        let mut cpu = c1_cpu::Cpu::new(&image, "layout", &[]).unwrap();
        for _ in 0..100 {
            if cpu.result.is_some() {
                break;
            }
            cpu.step().unwrap();
        }
        assert_eq!(cpu.result, Some(vec![65536]), "{file}");
    }
}
/// Both loans must be gone before reuse, and A's result must come from B's tagged store.
#[test]
fn client_accepts_two_answers_around_a_real_timer_interrupt() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_c1-lab"))
        .args(["first-boot", "--ipc", "normal", "6", "7"])
        .output()
        .unwrap();
    let trace = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{trace} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut rest = trace.as_str();
    for event in [
        "A published request 1",
        "B mapped request",
        "B mapped reply",
        "A woke early",
        "timer interrupted B",
        "B posted reply 1: 42",
        "A revoked reply",
        "A revoked request",
        "A accepted reply 1: 42",
        "A published request 2",
        "B posted reply 2: 49",
        "A accepted reply 2: 49",
        "A finished: 49",
        "idle: WAIT",
    ] {
        rest = rest
            .split_once(event)
            .unwrap_or_else(|| panic!("missing {event}: {trace}"))
            .1;
    }
    assert!(trace.contains("B finished: 2 "));
}
