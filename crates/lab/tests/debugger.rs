//! Step boundaries across native words, Wasm operations and Rust source lines.
//! The fixtures drive [`c1_lab::Debugger::advance`] from a call or branch to its next stop,
//! separating mapping changes from call depth, tail replacement and breakpoints.

use c1_lab::{Debugger, Mode, Program};

/// Loads a parameterless WAT fixture through the same `run` export used by the debugger.
fn program(wat: &str) -> Program {
    Program::load("wat", wat, false, "run", &[]).unwrap()
}

/// Matches step-over with step-into followed by step-out at the caller PC and checks the returned operand.
#[test]
fn nested_call_steps_use_native_stack_depth() {
    let p = program(
        r#"(module
        (func $two (result i32) i32.const 2)
        (func (export "run") (result i32) call $two i32.const 3 i32.add))"#,
    );
    let mut d = Debugger::new(&p).unwrap();
    assert_eq!(d.advance(Mode::Isa, &[]).unwrap()["depth"], 1);
    let out = d.advance(Mode::Out, &[]).unwrap();
    assert_eq!(out["depth"], 0);
    assert_eq!(out["stack"][0], "0x0000000000000002");
    d.advance(Mode::Reset, &[]).unwrap();
    assert_eq!(d.advance(Mode::Over, &[]).unwrap()["pc"], out["pc"]);
    let end = d.advance(Mode::Run, &[]).unwrap();
    assert_eq!(end["results"][0], "5");
    assert_eq!(end, d.advance(Mode::Isa, &[]).unwrap());
}

/// Breaks before a divide by zero, then resumes through the same breakpoint to fault with both operands intact.
#[test]
fn breakpoints_stop_before_target_and_allow_continuation() {
    let p =
        program(r#"(module (func (export "run") (result i32) i32.const 7 i32.const 0 i32.div_s))"#);
    let mut d = Debugger::new(&p).unwrap();
    let s = d.advance(Mode::Run, &[8]).unwrap();
    assert_eq!(s["pc"], 8);
    assert_eq!(s["stop"], "breakpoint");
    let trap = d.advance(Mode::Run, &[8]).unwrap();
    assert_eq!(trap["stop"], "fault");
    assert_eq!(trap["pc"], 8);
    assert_eq!(trap["stack"].as_array().unwrap().len(), 2);
    assert_eq!(d.advance(Mode::Reset, &[]).unwrap()["steps"], 0);
}

/// Uses branch stack cleanup to distinguish a Wasm step from a single native instruction.
#[test]
fn one_wasm_step_can_cross_multiple_c1_words() {
    let p = program(
        r#"(module (func (export "run") (result i32)
        block (result i32) i32.const 5 i32.const 7 br 0 end))"#,
    );
    let mut d = Debugger::new(&p).unwrap();
    let mut crossed = false;
    let mut previous = 0;
    for _ in 0..10 {
        let s = d.advance(Mode::Wasm, &[]).unwrap();
        let count = s["steps"].as_u64().unwrap();
        crossed |= count > previous + 1;
        previous = count;
        if s["stop"] == "done" {
            assert_eq!(s["results"][0], "7");
            break;
        }
    }
    assert!(crossed);
}

/// Decodes a step-mode name using the JSON API's deserialization rules.
fn mode(name: &str) -> Mode {
    serde_json::from_value(serde_json::json!(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Sets three distinct stopping PCs to catch a mode that uses the wrong granularity for step-over.
#[test]
fn over_groups_a_word_a_lowering_or_a_line() {
    let mut p = program(
        r#"(module (func (export "run") (result i32)
            block (result i32) i32.const 5 i32.const 7 br 0 end
            call $two i32.add i32.const 3 i32.add)
            (func $two (result i32) i32.const 2))"#,
    );
    // Supply a deterministic executable line spanning multiple Wasm ops.
    p.lines.fill(10);
    let find = |text: &str| {
        p.image
            .wasm
            .iter()
            .position(|op| op.text == text)
            .unwrap_or_else(|| panic!("missing {text}"))
    };
    let (branch, call, next_line) = (find("br 0"), find("call 1"), find("i32.const 3"));
    p.lines[next_line] = 11;
    let pc_of = |op| p.image.origins.iter().position(|o| *o == Some(op)).unwrap() as u64 * 4;
    let branch_pc = pc_of(branch);
    let call_pc = pc_of(call);

    for (name, expected_pc) in [
        ("isa_over", branch_pc + 4),
        ("wasm_over", call_pc),
        ("source_over", pc_of(next_line)),
    ] {
        let mut d = Debugger::new(&p).unwrap();
        assert_eq!(d.advance(Mode::Run, &[branch_pc]).unwrap()["pc"], branch_pc);
        let s = d.advance(mode(name), &[]).unwrap();
        assert_eq!(s["stop"], "step", "{name}: {s}");
        assert_eq!(s["pc"], expected_pc, "{name}: {s}");
        assert_eq!(s["depth"], 0, "{name}: {s}");
    }

    let mut d = Debugger::new(&p).unwrap();
    d.advance(Mode::Run, &[call_pc]).unwrap();
    let s = d.advance(mode("isa_over"), &[]).unwrap();
    assert_eq!(s["pc"], call_pc + 4);
    assert_eq!(s["depth"], 0);
    assert_eq!(s["stack"][1], "0x0000000000000002");
}

/// Removes the first return origin to separate native, Wasm and source stops, then lets a breakpoint override mapping.
#[test]
fn out_stops_at_the_first_caller_word_op_or_line() {
    let mut p = program(
        r#"(module (func $callee (result i32) i32.const 2)
            (func (export "run") (result i32) call $callee i32.const 3 drop i32.const 5 i32.add))"#,
    );
    let mut d = Debugger::new(&p).unwrap();
    d.advance(Mode::Isa, &[]).unwrap();
    let return_pc = d.advance(Mode::Out, &[]).unwrap()["pc"].as_u64().unwrap();
    let i = (return_pc / 4) as usize;
    p.image.origins[i] = None;
    p.lines[p.image.origins[i + 2].unwrap()] = 11;

    for (name, pc, breakpoint) in [
        ("isa_out", return_pc, None),
        ("wasm_out", return_pc + 4, None),
        ("source_out", return_pc + 8, None),
        ("source_out", return_pc, Some(return_pc)),
    ] {
        let mut d = Debugger::new(&p).unwrap();
        assert_eq!(d.advance(Mode::Isa, &[]).unwrap()["depth"], 1);
        let s = d.advance(mode(name), breakpoint.as_slice()).unwrap();
        assert_eq!(
            s["stop"],
            if breakpoint.is_some() {
                "breakpoint"
            } else {
                "step"
            }
        );
        assert_eq!(s["depth"], 0, "{name}: {s}");
        assert_eq!(s["pc"], pc, "{name}: {s}");
        assert_eq!(d.advance(Mode::Run, &[]).unwrap()["results"][0], "7");
    }
}

/// Runs through a tail-call replacement without mistaking its unchanged depth for a return.
#[test]
fn over_skips_a_tail_replacement_at_the_same_depth() {
    let mut p = program(
        r#"(module (func $leaf (result i32) i32.const 2)
            (func $middle (result i32) return_call $leaf)
            (func (export "run") (result i32) call $middle i32.const 3 i32.add))"#,
    );
    // Make both the tail target and caller visible at source level.
    p.lines.fill(1);
    let tail_pc = p.image.words.iter().position(|w| w >> 24 == 0x5a).unwrap() as u64 * 4;
    for (name, at_transfer) in [
        ("isa_over", true),
        ("wasm_over", false),
        ("source_over", false),
        ("isa_out", false),
        ("wasm_out", false),
        ("source_out", false),
    ] {
        let mut d = Debugger::new(&p).unwrap();
        let entry = d.advance(Mode::Isa, &[]).unwrap();
        assert_eq!(entry["depth"], 1);
        if at_transfer {
            assert_eq!(d.advance(Mode::Isa, &[]).unwrap()["pc"], tail_pc);
        }
        let s = d.advance(mode(name), &[]).unwrap();
        assert_eq!(s["stop"], "step", "{name}: {s}");
        assert_eq!(s["depth"], 0, "{name}: {s}");
        assert_eq!(s["stack"][0], "0x0000000000000002");
    }
}

/// Places an unmapped second call at the return PC and checks mapped stepping stops after it, not inside it.
#[test]
fn mapped_steps_do_not_enter_another_call_at_an_unmapped_return_address() {
    let mut p = program(
        r#"(module (func $first) (func $second)
            (func (export "run") (result i32) call $first call $second i32.const 7))"#,
    );
    let entry = p.image.functions[2].entry;
    p.image.origins[(entry / 4 + 1) as usize] = None;
    p.lines.fill(1);

    for name in ["wasm_over", "source_over", "wasm_out", "source_out"] {
        let mut d = Debugger::new(&p).unwrap();
        assert_eq!(d.advance(Mode::Isa, &[]).unwrap()["depth"], 1);
        let s = d.advance(mode(name), &[]).unwrap();
        assert_eq!(s["stop"], "step", "{name}: {s}");
        assert_eq!(s["depth"], 0, "{name}: {s}");
        assert_eq!(s["pc"], entry + 8);
    }
}

/// Hits the same call PC at a deeper recursion level and checks that step-out and uninterrupted step-over rejoin.
#[test]
fn recursive_over_and_out_use_depth_not_function_identity() {
    let mut p = Program::load(
        "wat",
        r#"(module (func $recur (export "run") (param i32) (result i32)
            local.get 0 if (result i32)
                local.get 0 i32.const 1 i32.sub call $recur i32.const 1 i32.add
            else i32.const 0 end))"#,
        false,
        "run",
        &["2".into()],
    )
    .unwrap();
    p.lines.fill(1);
    let find_pc = |opcode| {
        p.image
            .words
            .iter()
            .position(|w| w >> 24 == opcode)
            .unwrap() as u64
            * 4
    };
    let call_pc = find_pc(0x18);
    p.lines[p.image.origins[(call_pc / 4 + 1) as usize].unwrap()] = 2;
    for (over, out) in [
        ("isa_over", "isa_out"),
        ("wasm_over", "wasm_out"),
        ("source_over", "source_out"),
    ] {
        let mut d = Debugger::new(&p).unwrap();
        d.advance(Mode::Run, &[call_pc]).unwrap();
        let s = d.advance(mode(over), &[call_pc]).unwrap();
        assert_eq!(s["stop"], "breakpoint", "{over}: {s}");
        assert_eq!(s["depth"], 1);
        let s = d.advance(mode(out), &[]).unwrap();
        assert_eq!(s["depth"], 0, "{out}: {s}");
        assert_eq!(s["pc"], call_pc + 4);
        assert_eq!(
            s["stack"].as_array().unwrap().last().unwrap(),
            "0x0000000000000001"
        );

        d.advance(Mode::Reset, &[]).unwrap();
        d.advance(Mode::Run, &[call_pc]).unwrap();
        assert_eq!(d.advance(mode(over), &[]).unwrap(), s);
    }
}

/// Distinguishes step-over stopping on a back edge from step-out exhausting its budget when no frame returns.
#[test]
fn over_breaks_on_a_back_edge_and_out_keeps_its_budget() {
    let mut p = program(r#"(module (func (export "run") (loop br 0)))"#);
    p.lines.fill(1);
    for name in ["isa_over", "wasm_over", "source_over"] {
        let mut d = Debugger::new(&p).unwrap();
        let pc = d.cpu.pc;
        assert_eq!(d.advance(mode(name), &[pc]).unwrap()["stop"], "breakpoint");
        let s = d.advance(mode(name), &[]).unwrap();
        assert_eq!(s["stop"], "step", "{name}: {s}");
        assert_eq!(s["steps"], 2);
    }
    for name in ["isa_out", "wasm_out", "source_out"] {
        let mut d = Debugger::new(&p).unwrap();
        d.execute(mode(name), &[], 3);
        assert_eq!(d.state()["stop"], "budget");
        assert_eq!(d.state()["steps"], 3);
    }
}

/// Checks reset after a run hits its budget and rejects a missing export and malformed Wasm hex at load time.
#[test]
fn loops_are_resumable_and_bad_inputs_are_not_executed() {
    let p = program(r#"(module (func (export "run") (loop br 0)))"#);
    let mut d = Debugger::new(&p).unwrap();
    assert_eq!(d.advance(Mode::Run, &[]).unwrap()["stop"], "budget");
    assert_eq!(d.advance(Mode::Reset, &[]).unwrap()["steps"], 0);
    assert!(Program::load("wat", "(module)", false, "run", &[]).is_err());
    assert!(Program::load("wasm", "aa00f", false, "run", &[]).is_err());
}

/// Compiles a Rust snippet and checks that source stepping reaches both executable lines before returning 42.
#[test]
fn source_stepping_visits_real_rust_lines() {
    let rust =
        "pub fn run(n: i32) -> i32 {\n    let x = n.wrapping_add(1);\n    x.wrapping_mul(n)\n}";
    let p = Program::load("rust", rust, false, "run", &["6".into()]).unwrap();
    let mut d = Debugger::new(&p).unwrap();
    // The first executable source line can already be selected on entry.
    let mut lines = std::collections::BTreeSet::from([d.state()["line"].as_u64().unwrap()]);
    for _ in 0..30 {
        let s = d.advance(Mode::Source, &[]).unwrap();
        if s["stop"] == "done" {
            assert_eq!(s["results"][0], "42");
            break;
        }
        lines.insert(s["line"].as_u64().unwrap());
    }
    assert!(d.finished());
    assert!(
        lines.contains(&2) && lines.contains(&3),
        "visited {lines:?}"
    );
}
