//! Interrupt preservation probe over an admitted image's translated stack moves.
//!
//! Private access locates native move boundaries; a trusted test-only IRQ stub
//! exercises return without becoming an untrusted native admission route.
use super::*;
use crate::devices::{Bank, BankRights};

/// IRQ entry and return preserve every overlapping move's PC, stack and private call state.
#[test]
fn s2_irq_after_each_translated_overlapping_move_preserves_private_state() {
    let a = Admission::new();
    let p = a.provider();
    let results = vec!["i32"; 40].join(" ");
    let constants = (0..40)
        .map(|n| format!("i32.const {n} "))
        .collect::<String>();
    let wasm = wat::parse_str(format!("(module (func (export \"run\") (result {results}) (local i32) (block (result {results}) i32.const 999 {constants} br 0)))")).unwrap();
    let artifact = a.translate(&wasm, &p).unwrap();
    let launch = a
        .authorize(
            &artifact,
            &Requirement {
                package: wasm,
                producer: a.producer(),
                provider: p,
                export: "run".into(),
                signature: Signature {
                    params: vec![],
                    results: vec![c1_isa::Ty::I32; 40],
                },
            },
            &[],
        )
        .unwrap();
    let image = &launch.artifact.0.image;
    assert!(image.words.iter().filter(|w| *w >> 24 == 0x2d).count() >= 2);
    // Trusted test-only platform IRQ stub, not an admitted application or an
    // imports bypass. IRQ.RETURN is an existing architectural instruction.
    let mut handler = Image {
        words: vec![0xe0310002],
        ..Image::default()
    };
    handler.functions.push(c1_isa::Function {
        peak: 1,
        ..Default::default()
    });
    handler.exports.insert("irq".into(), 0);
    let mut boundaries = Vec::new();
    let mut probe = launch.start().unwrap();
    while probe.result().is_none() {
        let pc = probe.machine.cpu(probe.context).unwrap().pc;
        let word = image.words[(pc / 4) as usize];
        probe.step().unwrap();
        if word >> 24 == 0x2d {
            boundaries.push(pc);
        }
    }
    assert!(!boundaries.is_empty());
    for boundary in boundaries {
        let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
        let d = c
            .provision_domain([Permission {
                power: Power::InterruptEnable,
                scope: Scope::Core(0),
            }])
            .unwrap();
        let mut m = Machine::new(c, Devices::new(1, 0).unwrap());
        let w = m
            .provision(
                d,
                ContextSpec::worker(1, 1, 1, c1_isa::DEFAULT_FEATURES),
                image,
                "run",
                &[],
                Config::default(),
            )
            .unwrap();
        let h = m
            .provision(
                d,
                ContextSpec::worker(2, 2, 2, 0).with_role(Role::Irq(0)),
                &handler,
                "irq",
                &[],
                Config::default(),
            )
            .unwrap();
        m.contexts.provision_route(Route::Irq(0), h).unwrap();
        m.contexts.bootstrap(0, w).unwrap();
        m.contexts.exchange_ie(0, 1).unwrap();
        let bank = m
            .devices
            .assign_bank(
                Bank::Controller,
                d.raw(),
                0..0x20000,
                BankRights::READ_WRITE,
            )
            .unwrap();
        m.devices.write(d.raw(), bank, 0x10008, 4, 1).unwrap();
        for _ in 0..1000 {
            let pc = m.cpu(w).unwrap().pc;
            m.step().unwrap();
            if pc == boundary {
                break;
            }
        }
        let cpu = m.cpu(w).unwrap();
        let before = (cpu.pc, cpu.stack.clone(), cpu.fp, cpu.depth);
        assert_eq!(before.0, boundary + 4);
        m.devices.pend(0);
        assert!(
            matches!(m.step().unwrap(), Step::Interrupt { from, to, .. } if from == w && to == h)
        );
        assert!(m.devices.complete(0));
        m.step().unwrap();
        assert_eq!(m.contexts.current(0), Some(w));
        let cpu = m.cpu(w).unwrap();
        assert_eq!((cpu.pc, cpu.stack.clone(), cpu.fp, cpu.depth), before);
        for _ in 0..1000 {
            if m.cpu(w).unwrap().result.is_some() {
                break;
            }
            m.step().unwrap();
        }
        assert_eq!(m.cpu(w).unwrap().result, Some((0..40).collect()));
    }
}
