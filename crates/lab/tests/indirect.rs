//! Indirect calls from the Wasm table index through native dispatch and back to the caller.
//! Node checks portable outcomes; native fault records distinguish failures the oracle may merge.

use c1_lab::{Debugger, Mode, Program, instruction_help, verify};

/// Checks that help identifies the stack index and explains both null and signature checks.
#[test]
fn indirect_reference_explains_the_index_and_checks() {
    let help = instruction_help::explain(false, "call_indirect table=0 type=0").unwrap();
    assert!(help.stack.contains("index"));
    assert!(help.note.contains("null") && help.note.contains("signature"));
}

/// Steps over table dispatch and the callee in one Wasm step, then checks the final result against Node.
#[test]
fn indirect_dispatch_uses_one_wasm_boundary_and_agrees_with_node() {
    let p = Program::load(
        "wat",
        include_str!("../../../examples/indirect.wat"),
        false,
        "run",
        &["6".into(), "0".into()],
    )
    .unwrap();
    let mut d = Debugger::new(&p).unwrap();
    let op = p
        .image
        .wasm
        .iter()
        .position(|op| op.text == "call_indirect table=0 type=0")
        .unwrap();
    let pos = p.image.origins.iter().position(|&o| o == Some(op)).unwrap() as u64 * 4;
    d.advance(Mode::Run, &[pos]).unwrap();
    assert_eq!(d.cpu.pc, pos);
    let over = d.advance(Mode::WasmOver, &[]).unwrap();
    assert_eq!(over["depth"], 0);
    assert_eq!(over["op"], op + 1);
    let check = verify(&p);
    assert_eq!(check["status"], "match", "{check}");
    assert_eq!(d.advance(Mode::Run, &[]).unwrap()["results"][0], "13");
}

/// Checks that native step-out stops inside the dispatch lowering while mapped modes reach the next Wasm op.
#[test]
fn wasm_out_finishes_the_dispatch_but_native_out_stops_at_the_return_pc() {
    let p = Program::load(
        "wat",
        include_str!("../../../examples/indirect.wat"),
        false,
        "run",
        &["6".into(), "1".into()],
    )
    .unwrap();
    let call = p
        .image
        .wasm
        .iter()
        .position(|op| op.text.starts_with("call_indirect"))
        .unwrap();
    for mode in [Mode::WasmOut, Mode::SourceOut, Mode::IsaOut] {
        let mut d = Debugger::new(&p).unwrap();
        let pc = p.image.functions[1].entry;
        d.advance(Mode::Run, &[pc]).unwrap();
        assert_eq!(d.cpu.depth, 1);
        let state = d.advance(mode, &[]).unwrap();
        assert_eq!(state["depth"], 0);
        assert_eq!(
            state["op"],
            if mode == Mode::IsaOut { call } else { call + 1 }
        );
    }
}

/// Checks distinct native causes and index payloads without requiring Node to distinguish null and bad signatures.
#[test]
fn indirect_traps_are_distinct_even_if_node_combines_them() {
    for (index, cause) in [(2, 0x41), (3, 0x42), (4, 0x40)] {
        let p = Program::load(
            "wat",
            include_str!("../../../examples/indirect.wat"),
            false,
            "run",
            &["6".into(), index.to_string()],
        )
        .unwrap();
        let mut d = Debugger::new(&p).unwrap();
        d.advance(Mode::Run, &[]).unwrap();
        let fault = d.fault.unwrap();
        assert_eq!((fault.cause, fault.info0, fault.info1), (cause, index, 0));
        let report = verify(&p);
        if index != 4 && report["status"] == "unavailable" {
            assert!(
                report["detail"]
                    .as_str()
                    .unwrap()
                    .contains("cannot distinguish"),
                "{report}"
            );
        } else {
            assert_eq!(report["status"], "match", "{report}");
        }
    }
}
