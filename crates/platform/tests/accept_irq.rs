//! Fault acceptance when recovery yields with a live occurrence.
//!
//! Follow the handler through retirement of the first worker and acceptance of
//! the second, with a real interrupt before and after each checked request.

use c1_cpu::Config;
use c1_isa::{Function, Image, Ty};
use c1_platform::{contexts::*, devices::Devices, machine::*};

#[path = "support/irq.rs"]
mod irq;

/// Wraps raw words as `run`, with I64 parameters for passing context IDs.
fn image(words: &[u32], params: usize) -> Image {
    let mut image = Image {
        words: words.to_vec(),
        ..Default::default()
    };
    let mut function = Function {
        peak: 16,
        ..Default::default()
    };
    function.sig.params = vec![Ty::I64; params];
    image.functions.push(function);
    image.exports.insert("run".into(), 0);
    image
}

/// The pending fault gets its own occurrence; duplicate acceptance leaves it latched.
#[test]
fn delayed_native_accept_survives_two_sided_irq_and_rejects_duplicate() {
    let worker = image(&[0xffffffff], 0);
    let recovery = image(
        &[
            0xe0310000, // yield while holding A's occurrence
            0xe0320003, 0x02000001, 0x04000000, 0xe0300051, // retire A
            0x20000000, 0xe0300050, // accept B
            0x20000000, 0xe0300050, // duplicate must fail
        ],
        1,
    );
    let scheduler = image(&[0x20000000, 0xe0030000, 0x20000001, 0xe0030000], 2);
    let mut contexts = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let domain = contexts
        .provision_domain([
            Permission {
                power: Power::Schedule,
                scope: Scope::AllDomains,
            },
            Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            },
        ])
        .unwrap();
    let mut m = Machine::new(contexts, Devices::new(1, 0).unwrap());
    let mut provision_worker = |id| {
        m.provision(
            domain,
            ContextSpec::worker(id, id, id, 0),
            &worker,
            "run",
            &[],
            Config::default(),
        )
        .unwrap()
    };
    let a = provision_worker(1);
    let b = provision_worker(2);
    let h = m
        .provision(
            domain,
            ContextSpec::worker(3, 3, 3, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[b.raw()],
            Config::default(),
        )
        .unwrap();
    let s = m
        .provision(
            domain,
            ContextSpec::worker(4, 4, 4, 0),
            &scheduler,
            "run",
            &[b.raw(), h.raw()],
            Config::default(),
        )
        .unwrap();
    m.contexts.provision_route(Route::Fault(domain), h).unwrap();
    m.contexts.provision_route(Route::Scheduler(h), s).unwrap();
    m.contexts.provision_route(Route::Scheduler(b), s).unwrap();
    m.contexts.bootstrap(0, a).unwrap();
    let irq = irq::Probe::install(&mut m, domain);

    assert!(matches!(m.step().unwrap(), Step::Fault { context, .. } if context == a));
    assert_eq!(m.contexts.current(0), Some(h));
    let first = m.contexts.event_read(0, EventField::Occurrence);
    assert_eq!(
        m.contexts.event_read(0, EventField::Worker),
        EventRead::success(a.raw())
    );
    m.step().unwrap(); // recovery yields
    m.step().unwrap(); // scheduler loads B
    m.step().unwrap(); // scheduler switches to B
    assert_eq!(m.contexts.current(0), Some(b));
    assert!(matches!(m.step().unwrap(), Step::Fault { context, .. } if context == b));
    assert_eq!(m.contexts.current(0), Some(s));
    assert_eq!(m.contexts.state(b), Some(State::Suspended));
    m.step().unwrap();
    m.step().unwrap(); // return to busy recovery
    assert_eq!(m.contexts.current(0), Some(h));
    assert_eq!(m.contexts.event_read(0, EventField::Occurrence), first);
    for _ in 0..3 {
        m.step().unwrap();
    }
    assert_eq!(irq.around(&mut m), Step::Instruction { context: h, pc: 16 });
    assert_eq!(m.contexts.state(a), Some(State::Terminated));
    assert_eq!(
        m.contexts.event_read(0, EventField::Occurrence),
        EventRead::unavailable()
    );
    m.step().unwrap(); // B operand
    assert_eq!(irq.around(&mut m), Step::Instruction { context: h, pc: 24 });
    assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&0));
    assert_eq!(m.contexts.state(b), Some(State::Suspended));
    assert_eq!(m.cpu(b).unwrap().pc, 0);
    assert!(m.cpu(b).unwrap().stack.is_empty());
    assert_eq!(
        m.contexts.event_read(0, EventField::Worker),
        EventRead::success(b.raw())
    );
    let second = m.contexts.event_read(0, EventField::Occurrence);
    assert_ne!(second, first);
    assert_ne!(second, EventRead::unavailable());
    m.step().unwrap();
    assert_eq!(irq.around(&mut m), Step::Instruction { context: h, pc: 32 });
    assert_eq!(m.cpu(h).unwrap().stack.last(), Some(&1));
    assert_eq!(m.contexts.event_read(0, EventField::Occurrence), second);
    assert_eq!(m.contexts.state(b), Some(State::Suspended));
}
