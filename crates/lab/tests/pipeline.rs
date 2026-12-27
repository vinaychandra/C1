//! A smoke test from Wasm text to native execution, without the debugger or server.

use c1_cpu::Cpu;
use c1_translate::translate;

/// Checks the emitted local reads and add, then confirms that all-one `i32` bits are zero-extended in the result slot.
#[test]
fn addition_runs_as_c1_words_and_preserves_slot_width() {
    let wasm = wat::parse_str(
        r#"(module
        (func (export "add") (param i32 i32) (result i32)
            local.get 0 local.get 1 i32.add))"#,
    )
    .unwrap();
    let image = translate(&wasm).unwrap();
    assert!(
        image
            .words
            .windows(3)
            .any(|w| w == [0x20000000, 0x20000001, 0x086a0000])
    );
    let mut cpu = Cpu::new(&image, "add", &[0xffff_fffe, 1]).unwrap();
    for _ in 0..32 {
        if cpu.result.is_some() {
            break;
        }
        cpu.step().unwrap();
    }
    assert_eq!(cpu.result, Some(vec![0xffff_ffff]));
}
