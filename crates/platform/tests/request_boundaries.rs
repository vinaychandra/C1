//! Check precise faults and refusal boundaries for all 26 checked requests.
//!
//! The literal DRAFT2-ISA §6.3 manifest supplies selectors and stack arities,
//! independently of the decoder and dispatch table. The fixtures issue raw
//! `E030` words. Start with `all_26_irq_exposes_inputs_before_and_results_after_refusal`:
//! the same handler runs before issue and after commit, so the worker must
//! resume with either the intact inputs or the complete refusal result.
//!
//! Fault tests distinguish an instruction that never retires from a refusal
//! that consumes the inputs and advances the PC. `effects` then supplies valid
//! plans and observes actual effects, guarding against an always-refuse implementation.
use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{contexts::*, devices::*, machine::*};

/// Spec-derived selector and operand counts in 64-bit slots, including status in the outputs.
#[derive(Clone, Copy, Debug)]
struct Form {
    selector: u32,
    name: &'static str,
    inputs: usize,
    outputs: usize,
}

/// Literal specification manifest; adding a decoder arm cannot silently add coverage.
const FORMS: [Form; 26] = [
    Form {
        selector: 0x0001,
        name: "DOMAIN.CREATE",
        inputs: 1,
        outputs: 2,
    },
    Form {
        selector: 0x0002,
        name: "AUTH.GRANT",
        inputs: 3,
        outputs: 1,
    },
    Form {
        selector: 0x0003,
        name: "AUTH.DROP",
        inputs: 2,
        outputs: 1,
    },
    Form {
        selector: 0x0004,
        name: "DOMAIN.RETIRE",
        inputs: 1,
        outputs: 1,
    },
    Form {
        selector: 0x0010,
        name: "IMAGE.SEAL",
        inputs: 2,
        outputs: 2,
    },
    Form {
        selector: 0x0011,
        name: "INSTANCE.BIND",
        inputs: 3,
        outputs: 2,
    },
    Form {
        selector: 0x0012,
        name: "BIND.REPLACE",
        inputs: 3,
        outputs: 1,
    },
    Form {
        selector: 0x0013,
        name: "OBJECT.RETIRE",
        inputs: 1,
        outputs: 1,
    },
    Form {
        selector: 0x0020,
        name: "CONTEXT.CREATE",
        inputs: 5,
        outputs: 2,
    },
    Form {
        selector: 0x0021,
        name: "CONTEXT.RELEASE",
        inputs: 1,
        outputs: 1,
    },
    Form {
        selector: 0x0022,
        name: "STACK.EXTEND",
        inputs: 2,
        outputs: 1,
    },
    Form {
        selector: 0x0023,
        name: "ROUTE.BIND",
        inputs: 3,
        outputs: 1,
    },
    Form {
        selector: 0x0030,
        name: "MEMORY.PUBLISH",
        inputs: 4,
        outputs: 1,
    },
    Form {
        selector: 0x0031,
        name: "TABLE.BACK",
        inputs: 3,
        outputs: 1,
    },
    Form {
        selector: 0x0032,
        name: "PAGE.SURRENDER",
        inputs: 2,
        outputs: 1,
    },
    Form {
        selector: 0x0033,
        name: "PAGE.REACQUIRE",
        inputs: 3,
        outputs: 1,
    },
    Form {
        selector: 0x0034,
        name: "MAP.PUBLISH",
        inputs: 3,
        outputs: 1,
    },
    Form {
        selector: 0x0040,
        name: "GRANT.ISSUE",
        inputs: 5,
        outputs: 2,
    },
    Form {
        selector: 0x0041,
        name: "GRANT.DELEGATE",
        inputs: 5,
        outputs: 2,
    },
    Form {
        selector: 0x0042,
        name: "WINDOW.MAP",
        inputs: 6,
        outputs: 1,
    },
    Form {
        selector: 0x0043,
        name: "WINDOW.RELEASE",
        inputs: 3,
        outputs: 1,
    },
    Form {
        selector: 0x0044,
        name: "GRANT.REVOKE",
        inputs: 1,
        outputs: 1,
    },
    Form {
        selector: 0x0050,
        name: "FAULT.ACCEPT",
        inputs: 1,
        outputs: 1,
    },
    Form {
        selector: 0x0051,
        name: "FAULT.RESOLVE",
        inputs: 2,
        outputs: 1,
    },
    Form {
        selector: 0x0060,
        name: "DEVICE.ASSIGN",
        inputs: 3,
        outputs: 2,
    },
    Form {
        selector: 0x0061,
        name: "DEVICE.WITHDRAW",
        inputs: 1,
        outputs: 1,
    },
];
const CANARY: u64 = 0xfeed_beef_dead_cafe;

/// Wraps raw words in a `run` entry with the requested number of initial operand slots.
fn image(words: &[u32], params: usize) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Image::default()
    };
    let mut f = Function::default();
    f.sig.params = vec![Ty::I64; params];
    image.functions.push(f);
    image.exports.insert("run".into(), 0);
    image
}
/// Boots a lone worker with an explicit operand capacity in bytes and no checked-request authority.
fn plain<'a>(code: &'a Image, args: &[u64], bytes: usize) -> (Machine<'a>, ContextId, DomainId) {
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let owner = contexts
        .provision_domain([Permission {
            power: Power::InterruptEnable,
            scope: Scope::Core(0),
        }])
        .unwrap();
    let mut m = Machine::new(contexts, Devices::new(1, 0).unwrap());
    let w = m
        .provision(
            owner,
            ContextSpec::worker(1, 1, 1, 0),
            code,
            "run",
            args,
            Config {
                operand_bytes: bytes,
                ..Config::default()
            },
        )
        .unwrap();
    m.contexts.bootstrap(0, w).unwrap();
    (m, w, owner)
}
/// Requires an ordinary retired instruction at the given context and byte PC.
fn instruction(m: &mut Machine<'_>, w: ContextId, pc: u64) {
    assert_eq!(m.step().unwrap(), Step::Instruction { context: w, pc });
}
/// Checks the precise cause and confirms that the faulting context keeps its PC and operands.
fn preserved_fault(m: &mut Machine<'_>, w: ContextId, cause: u16, args: &[u64]) {
    let pc = m.cpu(w).unwrap().pc;
    let Step::Fault { context, fault, .. } = m.step().unwrap() else {
        panic!("expected fault")
    };
    assert_eq!(context, w);
    assert_eq!((fault.pc, fault.cause), (pc, cause));
    assert_eq!(m.cpu(w).unwrap().pc, pc);
    assert_eq!(m.cpu(w).unwrap().stack, args);
}
/// Every partial input list, not just an empty stack, must fault without consuming operands.
#[test]
fn all_26_every_input_shortfall_is_precise() {
    for form in FORMS {
        for available in 0..form.inputs {
            let args = vec![CANARY; available];
            let code = image(&[0xe0300000 | form.selector], available);
            let (mut m, w, _) = plain(&code, &args, 256);
            preserved_fault(&mut m, w, 0x31, &args);
        }
    }
}

/// A fetch fault must win even when the unavailable instruction would also underflow.
#[test]
fn all_26_fetch_failures_precede_request_and_stack_checks() {
    for form in FORMS {
        for available in [0, form.inputs] {
            let args = vec![CANARY; available];
            let code = image(&[0xe0300000 | form.selector], available);
            let (mut m, w, _) = plain(&code, &args, 256);
            m.inject_fetch_failure(w, 0).unwrap();
            preserved_fault(&mut m, w, 0x60, &args);
        }
    }
}

/// A full stack faults on the extra output slot before the null launch can be refused.
#[test]
fn domain_create_output_peak_fault_precedes_missing_launch_refusal() {
    let code = image(&[0xe0300001], 2);
    let args = [CANARY, 0];
    let (mut m, w, _) = plain(&code, &args, 16);
    preserved_fault(&mut m, w, 0x30, &args);
}

/// Builds two native source-zero completions; reentry first drops the previous `IRQ.RETURN` status.
fn handler() -> Image {
    image(
        &[
            0x20000000, 0x04000008, 0x04000000, 0xe0330006, 0x02000001, 0xe0310002, 0x02000001,
            0x20000000, 0x04000008, 0x04000000, 0xe0330006, 0x02000001, 0xe0310002,
        ],
        1,
    )
}
/// Enables source zero and core IE, routing delivery to a handler with controller-bank access.
fn install_irq<'a>(m: &mut Machine<'a>, d: DomainId, code: &'a Image) -> (ContextId, u64) {
    let ctl = m
        .devices
        .assign_bank(
            Bank::Controller,
            d.raw(),
            0..0x20000,
            BankRights::READ_WRITE,
        )
        .unwrap();
    m.devices.write(d.raw(), ctl, 0x10008, 4, 1).unwrap();
    let h = m
        .provision(
            d,
            ContextSpec::worker(900, 900, 900, 0).with_role(Role::Irq(0)),
            code,
            "run",
            &[ctl],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Irq(0), h).unwrap();
    m.contexts.exchange_ie(0, 1).unwrap();
    (h, ctl)
}
/// Claims, completes and returns without disturbing the worker's PC, frame base or operands.
fn interrupt(m: &mut Machine<'_>, w: ContextId, h: ContextId, ctl: u64) {
    let cpu = m.cpu(w).unwrap();
    let (pc, fp, stack) = (cpu.pc, cpu.fp, cpu.stack.clone());
    m.devices.pend(0);
    assert_eq!(
        m.step().unwrap(),
        Step::Interrupt {
            from: w,
            to: h,
            source: 0
        }
    );
    assert_eq!(m.cpu(w).unwrap().pc, pc);
    assert_eq!(m.cpu(w).unwrap().stack, stack);
    for _ in 0..7 {
        m.step().unwrap();
        if m.contexts.current(0) == Some(w) {
            break;
        }
    }
    assert_eq!(m.contexts.current(0), Some(w));
    assert_eq!(m.cpu(w).unwrap().pc, pc);
    assert_eq!(m.cpu(w).unwrap().fp, fp);
    assert_eq!(m.cpu(w).unwrap().stack, stack);
    assert_eq!(m.cpu(h).unwrap().stack, [ctl, 0]);
    assert!(!m.devices.ia());
}

/// The first IRQ preserves inputs; after refusal, the second preserves results through continuation.
#[test]
fn all_26_irq_exposes_inputs_before_and_results_after_refusal() {
    for form in FORMS {
        let mut args = vec![0; form.inputs + 1];
        args[0] = CANARY;
        let code = image(&[0xe0300000 | form.selector, 0x0400002a], args.len());
        let irq = handler();
        let (mut m, w, d) = plain(&code, &args, 256);
        let (h, ctl) = install_irq(&mut m, d, &irq);
        interrupt(&mut m, w, h, ctl);
        assert_eq!(m.cpu(w).unwrap().stack, args);
        instruction(&mut m, w, 0);
        assert_eq!(m.cpu(w).unwrap().stack, refusal(form), "{}", form.name);
        interrupt(&mut m, w, h, ctl);
        instruction(&mut m, w, 4);
        let mut expected = refusal(form);
        expected.push(42);
        assert_eq!(m.cpu(w).unwrap().stack, expected, "{}", form.name);
    }
}

/// Filling the stack leaves room for equal or shrinking results; only a net increase faults.
#[test]
fn all_26_exact_capacity_preflight_uses_net_output_peak() {
    for form in FORMS {
        let mut args = vec![0; form.inputs + 1];
        args[0] = CANARY;
        let code = image(&[0xe0300000 | form.selector], args.len());
        let (mut m, w, _) = plain(&code, &args, args.len() * 8);
        if form.outputs > form.inputs {
            preserved_fault(&mut m, w, 0x30, &args);
        } else {
            instruction(&mut m, w, 0);
            assert_eq!(m.cpu(w).unwrap().stack, refusal(form), "{}", form.name);
            assert_eq!(m.cpu(w).unwrap().pc, 4);
        }
    }
}

/// An eligible IRQ runs before a failing fetch, and the untouched request still faults after return.
#[test]
fn all_26_pending_irq_precedes_injected_request_fetch_failure() {
    for form in FORMS {
        let mut args = vec![0; form.inputs + 1];
        args[0] = CANARY;
        let code = image(&[0xe0300000 | form.selector], args.len());
        let irq = handler();
        let (mut m, w, d) = plain(&code, &args, 256);
        let (h, ctl) = install_irq(&mut m, d, &irq);
        m.inject_fetch_failure(w, 0).unwrap();
        interrupt(&mut m, w, h, ctl);
        preserved_fault(&mut m, w, 0x60, &args);
    }
}

/// Enough words below the frame base cannot satisfy a callee's missing inputs, even after IRQ return.
#[test]
fn all_26_callee_underflow_cannot_consume_caller_slots() {
    for form in FORMS {
        let args = vec![CANARY; form.inputs];
        let mut code = image(
            &[0x18000001, 0x0400002a, 0xe0300000 | form.selector],
            args.len(),
        );
        code.functions.push(Function {
            entry: 8,
            ..Function::default()
        });
        let irq = handler();
        let (mut m, w, d) = plain(&code, &args, 256);
        let (h, ctl) = install_irq(&mut m, d, &irq);
        instruction(&mut m, w, 0);
        assert_eq!(m.cpu(w).unwrap().fp, form.inputs);
        interrupt(&mut m, w, h, ctl);
        preserved_fault(&mut m, w, 0x31, &args);
        assert_eq!(m.cpu(w).unwrap().fp, form.inputs);
    }
}

/// IRQs around a refusal must preserve the continuation for `RETURN.PLACED` to resume the caller.
#[test]
fn all_26_nested_request_irq_preserves_private_return_continuation() {
    for form in FORMS {
        let mut args = vec![0; form.inputs + 1];
        args[0] = CANARY;
        let mut code = image(
            &[
                0x18000001,
                0x0400002a,
                0xe0300000 | form.selector,
                0x17000000 | form.outputs as u32,
            ],
            args.len(),
        );
        code.functions.push(Function {
            entry: 8,
            peak: 2,
            sig: c1_isa::Signature {
                params: vec![Ty::I64; form.inputs],
                results: vec![Ty::I64; form.outputs],
            },
            ..Function::default()
        });
        let irq = handler();
        let (mut m, w, d) = plain(&code, &args, 256);
        let (h, ctl) = install_irq(&mut m, d, &irq);
        instruction(&mut m, w, 0);
        assert_eq!(m.cpu(w).unwrap().fp, 1);
        interrupt(&mut m, w, h, ctl);
        instruction(&mut m, w, 8);
        assert_eq!(m.cpu(w).unwrap().stack, refusal(form), "{}", form.name);
        interrupt(&mut m, w, h, ctl);
        instruction(&mut m, w, 12);
        assert_eq!(m.cpu(w).unwrap().fp, 0);
        instruction(&mut m, w, 4);
        let mut expected = refusal(form);
        expected.push(42);
        assert_eq!(m.cpu(w).unwrap().stack, expected, "{}", form.name);
    }
}

#[path = "request_boundaries/effects.rs"]
mod effects;

/// Predicts the full refusal stack: lower canary, zeroed non-status outputs and status one.
fn refusal(form: Form) -> Vec<u64> {
    let mut expected = vec![CANARY];
    expected.extend(std::iter::repeat_n(0, form.outputs - 1));
    expected.push(1);
    expected
}

/// Unresolvable operands yield the exact refusal at the next PC without a context switch.
#[test]
fn all_26_null_and_unresolvable_requests_have_exact_refusal_successors() {
    for form in FORMS {
        for invalid in [0, u64::MAX, 1 << 63] {
            let mut args = vec![invalid; form.inputs + 1];
            args[0] = CANARY;
            let code = image(&[0xe0300000 | form.selector], args.len());
            let (mut m, w, _) = plain(&code, &args, 256);
            instruction(&mut m, w, 0);
            assert_eq!(m.cpu(w).unwrap().stack, refusal(form), "{}", form.name);
            assert_eq!(m.cpu(w).unwrap().pc, 4);
            assert_eq!(m.contexts.current(0), Some(w));
            assert_eq!(m.contexts.state(w), Some(State::Running));
        }
    }
}
