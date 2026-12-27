use c1_lab::{Debugger, Mode, Program};

fn program(wat: &str) -> Program {
    Program::load("wat", wat, false, "run", &[]).unwrap()
}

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

#[test]
fn loops_are_resumable_and_bad_inputs_are_not_executed() {
    let p = program(r#"(module (func (export "run") (loop br 0)))"#);
    let mut d = Debugger::new(&p).unwrap();
    assert_eq!(d.advance(Mode::Run, &[]).unwrap()["stop"], "budget");
    assert_eq!(d.advance(Mode::Reset, &[]).unwrap()["steps"], 0);
    assert!(Program::load("wat", "(module)", false, "run", &[]).is_err());
    assert!(Program::load("wasm", "aa00f", false, "run", &[]).is_err());
}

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
