//! Bracket native request commits with real controller interrupts. Each handler
//! completes source zero and returns without executing the interrupted instruction.

use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{
    contexts::{ContextId, ContextSpec, DomainId, Role, Route},
    devices::{Bank, BankRights},
    machine::{Machine, Step},
};
use std::sync::LazyLock;

/// Handler image that completes source zero and loops for the next acceptance.
static HANDLER: LazyLock<Image> = LazyLock::new(|| {
    // Write source zero to COMPLETE. Discard IRQ.RETURN's result on re-entry.
    let mut image = Image {
        words: vec![
            0x20000000, 0x04000008, 0x04000000, 0xe0330006, 0x02000001, 0xe0310002, 0x02000001,
            0x10fffff9,
        ],
        ..Default::default()
    };
    let mut f = Function {
        peak: 3,
        ..Default::default()
    };
    f.sig.params.push(Ty::I64);
    image.functions.push(f);
    image.exports.insert("run".into(), 0);
    image
});

/// A reusable core-zero IRQ handler and its controller-bank assignment.
pub struct Probe {
    handler: ContextId,
    bank: u64,
}

impl Probe {
    /// Assigns the controller bank, installs the source-zero handler and enables interrupts on core zero.
    pub fn install(m: &mut Machine<'_>, domain: DomainId) -> Self {
        let bank = m
            .devices
            .assign_bank(
                Bank::Controller,
                domain.raw(),
                0..0x20000,
                BankRights::READ_WRITE,
            )
            .unwrap();
        m.devices.write(domain.raw(), bank, 0x10008, 4, 1).unwrap();
        let handler = m
            .provision(
                domain,
                ContextSpec::worker(900, 900, 900, 0).with_role(Role::Irq(0)),
                &HANDLER,
                "run",
                &[bank],
                Config::default(),
            )
            .unwrap();
        m.contexts.provision_route(Route::Irq(0), handler).unwrap();
        m.contexts.exchange_ie(0, 1).unwrap();
        Self { handler, bank }
    }

    /// Completes one IRQ and checks that return preserves PC, frame position, call depth and operands.
    pub fn interrupt(&self, m: &mut Machine<'_>) {
        let from = m.contexts.current(0).unwrap();
        let cpu = m.cpu(from).unwrap();
        let (pc, fp, depth, stack) = (cpu.pc, cpu.fp, cpu.depth, cpu.stack.clone());
        assert!(m.devices.pend(0));
        assert_eq!(
            m.step().unwrap(),
            Step::Interrupt {
                from,
                to: self.handler,
                source: 0
            }
        );
        assert!(m.devices.ia());
        for _ in 0..8 {
            m.step().unwrap();
            if m.contexts.current(0) == Some(from) {
                break;
            }
        }
        assert_eq!(m.contexts.current(0), Some(from));
        assert!(!m.devices.ia());
        assert_eq!(m.cpu(self.handler).unwrap().stack, [self.bank, 0]);
        let cpu = m.cpu(from).unwrap();
        assert_eq!((cpu.pc, cpu.fp, cpu.depth), (pc, fp, depth));
        assert_eq!(cpu.stack, stack);
    }

    /// Executes one local native instruction between IRQ round trips and returns its commit step.
    pub fn around(&self, m: &mut Machine<'_>) -> Step {
        self.interrupt(m);
        let result = m.step().unwrap();
        assert!(matches!(result, Step::Instruction { .. }), "{result:?}");
        self.interrupt(m);
        result
    }
}
