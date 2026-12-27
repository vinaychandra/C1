//! Physical fault diagnostics for missing global storage.

use c1_cpu::Cpu;
use c1_isa::{Function, Image};

/// A missing global redacts the address but reports the original read/write direction and width.
#[test]
fn missing_global_reports_original_transfer() {
    for (word, rights, logwidth) in [(0x24000000, 1, 2), (0x25800000, 2, 3), (0x25000000, 2, 2)] {
        let mut i = Image {
            words: vec![word],
            ..Default::default()
        };
        i.functions.push(Function {
            peak: 1,
            ..Default::default()
        });
        i.exports.insert("run".into(), 0);
        let mut c = Cpu::new(&i, "run", &[]).unwrap();
        c.stack = vec![77];
        let e = c.step().unwrap_err();
        assert_eq!(
            (
                e.cause,
                e.info0,
                e.info1 & 3,
                (e.info1 >> 3) & 7,
                (e.info1 >> 8) & 255
            ),
            (0x60, 0, rights, logwidth, 6)
        );
        assert_eq!(c.stack, vec![77]);
    }
}
