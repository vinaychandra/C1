//! Check that missing stack space or a lost return record cannot destroy the caller.
use super::*;
use c1_isa::Function;

/// Build two nested calls with a live caller operand and a larger innermost peak.
fn nested() -> Image {
    let mut image = Image {
        words: vec![
            0x0400002a, 0x18000001, 0x16000001, 0x18000002, 0x16000000, 0x16000000,
        ],
        ..Default::default()
    };
    for (entry, peak) in [(0, 1), (12, 0), (20, 2)] {
        image.functions.push(Function {
            entry,
            peak,
            ..Default::default()
        });
    }
    image.exports.insert("run".into(), 0);
    image
}

/// Operand and control deficits are independent and leave the existing caller intact.
#[test]
fn s1_refused_nested_calls_preserve_each_private_record_and_operand() {
    let image = nested();
    for (operand_bytes, control_bytes, deficits) in [
        (16, 48, (8, 0)),
        (24, 40, (0, 8)),
        (16, 40, (8, 8)),
        (24, 48, (0, 0)),
    ] {
        let mut cpu = Cpu::with_config(
            &image,
            "run",
            &[],
            Config {
                operand_bytes,
                control_bytes,
                ..Default::default()
            },
        )
        .unwrap();
        cpu.step().unwrap();
        cpu.step().unwrap();
        assert_eq!(cpu.frames, [(8, 0, 0)]);
        if deficits == (0, 0) {
            cpu.step().unwrap();
            assert_eq!(cpu.frames, [(8, 0, 0), (16, 1, 1)]);
        } else {
            let fault = cpu.step().unwrap_err();
            assert_eq!(
                (fault.cause, fault.info0, fault.info1),
                (0x30, deficits.0, deficits.1)
            );
            assert_eq!((cpu.pc, cpu.fp, cpu.function, cpu.depth), (12, 1, 1, 1));
            assert_eq!(cpu.frames, [(8, 0, 0)]);
        }
        assert_eq!(cpu.stack, [42]);
    }
}

/// Missing return backing cannot authorize root exit or consume a pending physical fault.
#[test]
fn s4_missing_control_record_is_not_root_authority() {
    let image = nested();
    let mut cpu = Cpu::new(&image, "run", &[]).unwrap();
    cpu.step().unwrap();
    cpu.step().unwrap();
    cpu.pc = 16;
    cpu.inject_physical_failure(PhysicalFailure::before(PhysicalSource::CallStack, 3))
        .unwrap();
    let frame = cpu.frames.pop().unwrap(); // simulate absent backing at non-root depth
    let fault = cpu.step().unwrap_err();
    assert_eq!((fault.cause, cpu.pc, cpu.depth), (0x31, 16, 1));
    assert!(cpu.result.is_none());
    assert_eq!(cpu.stack, [42]);
    cpu.frames.push(frame);
    let rejected = cpu.step().unwrap_err();
    assert_eq!(
        (rejected.cause, rejected.info0, rejected.info1),
        (0x60, 0, 0x30359)
    );
    assert_eq!((cpu.pc, cpu.depth), (16, 1));
    assert_eq!(cpu.frames, [frame]);
    cpu.step().unwrap();
    assert_eq!((cpu.pc, cpu.depth), (8, 0));
    cpu.step().unwrap();
    assert_eq!(cpu.result, Some(vec![42]));
}
