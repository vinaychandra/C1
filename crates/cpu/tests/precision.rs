//! Preflight checks for byte-PC arithmetic, record extent, and root startup capacity.

use c1_cpu::{Config, Cpu};
use c1_isa::{Function, Image};

/// Builds a single-word `run` export with no records or start function by default.
fn image(w: u32) -> Image {
    let mut i = Image {
        words: vec![w],
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 8,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i
}

/// An injected push whose next PC would wrap faults before placing its constant on the stack.
#[test]
fn fallthrough_overflow_does_not_mutate() {
    let i = image(0);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.pc = u64::MAX - 3;
    let e = c.step_word(0x04000001).unwrap_err();
    assert_eq!((e.cause, e.info0), (0, 0x04000001));
    assert!(c.stack.is_empty());
}

/// A missing record reports the record backing source and a redacted address at the original PC.
#[test]
fn record_fault_is_physical_and_hides_address() {
    let i = image(0x06000010);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    let e = c.step().unwrap_err();
    assert_eq!((e.cause, e.info0), (0x60, 0));
    assert_eq!((e.info1 >> 8) & 255, 0x12);
    assert_eq!(c.pc, 0);
}

/// A multiword record that extends past the address space is illegal, not a missing-record fault.
#[test]
fn full_record_extent_checked_before_read() {
    let i = image(0);
    let mut c = Cpu::new(&i, "run", &[]).unwrap();
    c.pc = u64::MAX - 7;
    let e = c.step_word(0x61000000).unwrap_err();
    assert_eq!((e.cause, e.info0), (0, 0x61000000));
}

/// Construction rejects a nine-slot export under an eight-slot limit even when start would fit.
#[test]
fn root_export_preflight_before_start() {
    let mut i = image(0x16000000);
    i.functions[0].peak = 9;
    i.functions.push(Function::default());
    i.start = Some(1);
    assert!(
        Cpu::with_config(
            &i,
            "run",
            &[],
            Config {
                operand_bytes: 64,
                ..Default::default()
            }
        )
        .is_err()
    );
}
