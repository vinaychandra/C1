//! Debugger data editing and inspection without advancing the CPU.
//! The cases distinguish live slots and bytes from state previews and the original program image.

use c1_lab::{Debugger, Mode, Program};

/// Rejects malformed and out-of-range writes without mutation, then checks that reset restores the original data.
#[test]
fn edits_touch_only_existing_data_and_reset_rebuilds_the_cpu() {
    let program = Program::load(
        "wat",
        r#"(module (memory 1) (memory 1) (data (memory 1) (i32.const 400) "\12")
            (global (mut i64) (i64.const 7))
            (func (export "run") (param i64) (result i64) local.get 0))"#,
        false,
        "run",
        &["2".into()],
    )
    .unwrap();
    let mut d = Debugger::new(&program).unwrap();
    let before = d.state();
    for value in [
        "",
        " 1",
        "1 ",
        "1.0",
        "1e2",
        "0x",
        "0x+1",
        "0x10000000000000000",
        "-9223372036854775809",
        "18446744073709551616",
        &"0".repeat(1024),
    ] {
        assert!(d.edit("stack", 0, 0, value).is_err(), "{value:?}");
    }
    for value in [
        "",
        "  ",
        "F",
        "A B",
        "0xAA",
        "FF G0",
        "é",
        &"00".repeat(257),
        &format!("AA{}BB", " ".repeat(1024)),
    ] {
        assert!(d.edit("memory", 1, 400, value).is_err(), "{value:?}");
    }
    assert!(d.edit("memory", 1, usize::MAX, "0000").is_err());
    assert!(d.edit("memory", 1, 65535, "0000").is_err());
    assert!(d.edit("memory", 2, 0, "01").is_err());
    assert!(d.edit("global", 1, 0, "1").is_err());
    assert!(d.edit("stack", 0, 1, "1").is_err());
    assert_eq!(d.state(), before);
    assert_eq!(d.cpu.memories[1][400], 0x12);
    assert!(d.inspect("memory", 1, 65537).is_err());
    assert!(d.inspect("memory", 1, 65536).unwrap().is_empty());

    d.edit("stack", 0, 0, "-9223372036854775808").unwrap();
    assert_eq!(d.cpu.stack, [1 << 63]);
    d.edit("global", 0, 0, "18446744073709551615").unwrap();
    assert_eq!(d.cpu.globals, [u64::MAX]);
    d.edit("memory", 1, 400, &"aB".repeat(256)).unwrap();
    assert_eq!(d.cpu.memories[0][400], 0);
    assert_eq!(d.inspect("memory", 1, 400).unwrap(), ["AB"; 256]);
    assert_eq!(d.cpu.memories[1][656], 0);
    assert_eq!(d.state()["memorySizes"], before["memorySizes"]);
    assert_eq!(d.cpu.stack.len(), 1);
    assert_eq!(program.image.globals, [7]);
    assert_eq!(program.image.memories[1].data[0].1, [0x12]);
    assert!(d.edited());
    assert_eq!(d.advance(Mode::Reset, &[]).unwrap(), before);
    assert_eq!(d.cpu.memories[1][400], 0x12);
    assert!(!d.edited());
}

/// Keeps an operand inspectable after a trap without allowing it to be overwritten.
#[test]
fn faulted_cpu_is_read_only() {
    let p = Program::load(
        "wat",
        r#"(module (func (export "run") (param i32) unreachable))"#,
        false,
        "run",
        &["3".into()],
    )
    .unwrap();
    let mut d = Debugger::new(&p).unwrap();
    assert_eq!(d.advance(Mode::Run, &[]).unwrap()["stop"], "fault");
    assert!(d.edit("stack", 0, 0, "4").is_err());
    assert_eq!(d.inspect("stack", 0, 0).unwrap(), ["0x0000000000000003"]);
}

/// Finds slots outside the 256-slot previews by their absolute indices.
#[test]
fn slot_pages_are_absolute_and_not_limited_to_the_state_previews() {
    let globals = "(global (mut i64) (i64.const 7))".repeat(300);
    let pushes = "i64.const 5 ".repeat(300);
    let drops = "drop ".repeat(300);
    let source = format!("(module {globals} (func (export \"run\") {pushes} {drops}))");
    let p = Program::load("wat", &source, false, "run", &[]).unwrap();
    let mut d = Debugger::new(&p).unwrap();
    d.execute(Mode::Run, &[], 300);
    assert_eq!(d.state()["stackBase"], 44);
    assert_eq!(d.state()["globalCount"], 300);
    d.edit("stack", 0, 0, "0xA").unwrap();
    d.edit("global", 299, 0, "0xB").unwrap();
    let stack = d.inspect("stack", 0, 0).unwrap();
    assert_eq!(stack.len(), 256);
    assert_eq!(stack[0], "0x000000000000000A");
    assert_eq!(d.inspect("global", 299, 0).unwrap(), ["0x000000000000000B"]);
    assert_eq!(d.state()["stack"][0], "0x0000000000000005");
    assert_eq!(d.state()["globals"].as_array().unwrap().len(), 256);
}
