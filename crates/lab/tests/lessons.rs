//! Run the checked-in beginner lessons on the CPU through the portable Lab API.

use c1_lab::{Debugger, Mode, Program};

/// Load the same source a learner opens, using default (portable) translation.
fn load(path: &str, language: &str, args: &[&str]) -> Program {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(path);
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let args: Vec<_> = args.iter().map(|arg| (*arg).into()).collect();
    Program::load(language, &source, false, "run", &args).unwrap()
}

/// Check that the CPU finishes with one result.
fn assert_result(path: &str, language: &str, args: &[&str], expected: u64) {
    let program = load(path, language, args);
    let mut debugger = Debugger::new(&program).unwrap();
    let state = debugger.advance(Mode::Run, &[]).unwrap();
    assert_eq!(state["stop"], "done", "{state}");
    assert_eq!(debugger.cpu.result.as_deref(), Some(&[expected][..]));
}

/// Every count contributes to the total, including when the middle count changes.
#[test]
fn birdsong_adds_three_counts() {
    assert_result("birdsong.wat", "wat", &["2", "7", "4"], 13);
    assert_result("birdsong.wat", "wat", &["2", "0", "4"], 6);
}

/// Descend through six additions without ever growing the return stack.
#[test]
fn tail_sum_reuses_the_call_frame() {
    let program = load("tail-sum.wat", "wat", &["6"]);
    let mut debugger = Debugger::new(&program).unwrap();
    for _ in 0..256 {
        let state = debugger.advance(Mode::Isa, &[]).unwrap();
        assert_eq!(debugger.cpu.depth, 0, "{state}");
        if state["stop"] == "done" {
            assert_eq!(debugger.cpu.result.as_deref(), Some(&[21][..]));
            return;
        }
        assert_eq!(state["stop"], "step", "{state}");
    }
    panic!("tail sum did not finish within 256 machine steps");
}

/// The last copied byte keeps its original value despite the right-shift overlap.
#[test]
fn overlap_preserves_the_source_bytes() {
    assert_result("overlap.wat", "wat", &[], 4);
}

/// Check the default rotation and a high bit that wraps back into the low bit.
#[cfg(target_os = "macos")]
#[test]
fn rotate_moves_bits_around_the_word() {
    assert_result("rotate.rs", "rust", &["5", "3"], 40);
    assert_result("rotate.rs", "rust", &["-2147483648", "1"], 1);
}
