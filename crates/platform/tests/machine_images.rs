//! Native image publication and retirement. Trusted admission prepares a launch;
//! native requests seal it and publish a binding, and real execution holds a lease
//! on the resolved version even after that binding is replaced.

use c1_cpu::Config;
#[path = "support/irq.rs"]
mod irq;
use c1_isa::{Function, Image, Signature, Ty};
use c1_platform::{
    admission::{Launch, Provider, Requirement},
    contexts::*,
    devices::Devices,
    machine::{Machine, Step},
};

use c1_platform::ownership::{AddressWidth, BindingId, DomainId as MemoryDomain, Rights, Width};
use std::{
    collections::BTreeMap,
    ops::{Deref, DerefMut},
};
/// Holds the per-request callers, shared operand buffer and IRQ probe for image admission tests.
struct Rig<'a> {
    m: Machine<'a>,
    irq: irq::Probe,
    callers: BTreeMap<String, ContextId>,
    memory: MemoryDomain,
    binding: BindingId,
    actor: DomainId,
    target: DomainId,
}
impl<'a> Deref for Rig<'a> {
    type Target = Machine<'a>;
    /// Gives observers direct access to machine state without going through request setup.
    fn deref(&self) -> &Self::Target {
        &self.m
    }
}
impl DerefMut for Rig<'_> {
    /// Gives trusted setup direct access to admission and execution services.
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.m
    }
}
/// Builds one native request loop per export, with 64-bit operands loaded from mapped memory.
fn requests() -> Image {
    let mut image = Image::default();
    image.memories.push(c1_isa::Memory {
        min: 1,
        ..Default::default()
    });
    for (name, word, inputs, outputs) in [
        ("seal", 0xe0300010, 2, 2),
        ("bind", 0xe0300011, 3, 2),
        ("replace", 0xe0300012, 3, 1),
        ("retire", 0xe0300013, 1, 1),
        ("domain_retire", 0xe0300004, 1, 1),
    ] {
        image.exports.insert(name.into(), image.functions.len());
        image.functions.push(Function {
            entry: image.words.len() as u64 * 4,
            peak: 8,
            ..Default::default()
        });
        for _ in 0..32 {
            for i in 0..inputs {
                image.words.extend([0x04000000 | (i * 8), 0x41000000]);
            }
            image.words.push(word);
            image.words.extend(std::iter::repeat_n(0x02000001, outputs));
        }
    }
    image
}
/// Boots the sealing caller and shares its operand page with the other request entry points.
fn machine(image: &Image) -> (Rig<'_>, DomainId) {
    let mut c = Contexts::new([c1_isa::DEFAULT_FEATURES]);
    let actor = c
        .provision_domain(
            [Power::Images, Power::Terminate, Power::Schedule]
                .map(|power| Permission {
                    power,
                    scope: Scope::AllDomains,
                })
                .into_iter()
                .chain([Permission {
                    power: Power::InterruptEnable,
                    scope: Scope::Core(0),
                }]),
        )
        .unwrap();
    let target = c.provision_domain([]).unwrap();
    let mut m = Machine::with_memory(c, Devices::new(1, 0).unwrap(), 1);
    let memory = m.memory_domain(actor).unwrap();
    let mem = m
        .ownership_mut()
        .create_memory(memory, AddressWidth::I32, 1, 1, false)
        .unwrap();
    let binding = m
        .ownership_mut()
        .bind_memory(memory, mem, Rights::RW)
        .unwrap();
    let mut callers = BTreeMap::new();
    for (i, op) in image.exports.keys().enumerate() {
        let id = m
            .provision_mapped(
                actor,
                ContextSpec::worker(1, 1, i as u64 + 1, 0),
                image,
                op,
                &[],
                Config::default(),
                &[binding],
            )
            .unwrap();
        callers.insert(op.clone(), id);
    }
    m.contexts.bootstrap(0, callers["seal"]).unwrap();
    let irq = irq::Probe::install(&mut m, actor);
    (
        Rig {
            m,
            irq,
            callers,
            memory,
            binding,
            actor,
            target,
        },
        actor,
    )
}
/// Selects the native caller, fills its operand buffer and brackets the commit with IRQ round trips.
fn request(m: &mut Rig<'_>, _image: &Image, domain: DomainId, op: &str, args: &[u64]) -> Vec<u64> {
    assert_eq!(domain, m.actor);
    let id = m.callers[op];
    if m.contexts.current(0) != Some(id) {
        assert!(matches!(
            m.contexts.switch(0, id),
            Transition::Transferred { .. }
        ));
    }
    let remaining = m.cpu(id).unwrap().stack.len();
    for _ in 0..remaining {
        assert!(matches!(m.step().unwrap(), Step::Instruction { .. }));
    }
    for (i, value) in args.iter().enumerate() {
        m.m.ownership_mut()
            .store(
                m.memory,
                m.binding,
                i as u64 * 8,
                0,
                Width::B8,
                false,
                *value,
            )
            .unwrap();
    }
    for _ in 0..args.len() * 2 {
        assert!(matches!(m.step().unwrap(),Step::Instruction {context,..} if context==id));
    }
    m.irq.around(&mut m.m);
    m.cpu(id).unwrap().stack.clone()
}
/// Authorizes a package whose exported entry calls a callee returning the supplied sentinel.
fn launch(m: &mut Machine<'_>, provider: &Provider, value: u64) -> Launch {
    let package = wat::parse_str(format!("(module (func $callee (result i64) i64.const {value}) (func (export \"run\") (result i64) call $callee))")).unwrap();
    let a = m.image_admission_mut();
    let artifact = a.translate(&package, provider).unwrap();
    a.authorize(
        &artifact,
        &Requirement {
            package,
            provider: provider.clone(),
            producer: a.producer(),
            export: "run".into(),
            signature: Signature {
                params: vec![],
                results: vec![Ty::I64],
            },
        },
        &[],
    )
    .unwrap()
}
/// Exchanges a trusted approval and staging handle for a sealed image through native execution.
fn seal<'a>(m: &mut Rig<'a>, image: &'a Image, owner: DomainId, l: Launch) -> u64 {
    let (staging, approval) = m.approve_image(owner, l).unwrap();
    let result = request(m, image, owner, "seal", &[staging, approval]);
    assert_eq!(result[1], 0);
    result[0]
}
/// Spends a binding plan through the native request and returns the published binding handle.
fn bind<'a>(m: &mut Rig<'a>, image: &'a Image, owner: DomainId, sealed: u64) -> u64 {
    let plan = m.approve_image_binding(owner, sealed).unwrap();
    let result = request(m, image, owner, "bind", &[owner.raw(), sealed, plan]);
    assert_eq!(result[1], 0);
    result[0]
}
/// A saved call finishes in the old image while new resolves use its replacement; live leases bar retirement.
#[test]
fn replacement_preserves_old_native_return_and_retirement_tracks_real_leases() {
    let image = requests();
    let (mut m, owner) = machine(&image);
    let provider = m.image_admission_mut().provider();
    let old = launch(&mut m, &provider, 41);
    let old_image = seal(&mut m, &image, owner, old);
    let binding = bind(&mut m, &image, owner, old_image);
    let resolved = m.resolve_image_binding(binding).unwrap();
    let mut running = resolved.start().unwrap();
    for _ in 0..100 {
        running.step().unwrap();
        if running.depth() > 0 {
            break;
        }
    }
    assert!(
        running.depth() > 0,
        "must stop at an actual outstanding native CALL return"
    );
    let new = launch(&mut m, &provider, 73);
    let new_image = seal(&mut m, &image, owner, new);
    assert_eq!(
        request(&mut m, &image, owner, "replace", &[binding, 1, new_image]),
        [0]
    );
    assert_eq!(m.image_binding_version(binding), Some(2));
    assert_eq!(request(&mut m, &image, owner, "retire", &[old_image]), [1]);
    assert_eq!(request(&mut m, &image, owner, "retire", &[binding]), [1]);
    assert_eq!(
        request(&mut m, &image, owner, "replace", &[binding, 1, old_image]),
        [1]
    );
    assert_eq!(m.image_binding_version(binding), Some(2));
    for _ in 0..100 {
        if running.result().is_some() {
            break;
        }
        running.step().unwrap();
    }
    assert_eq!(running.result(), Some([41].as_slice()));
    let future = m.resolve_image_binding(binding).unwrap();
    let mut fresh = future.start().unwrap();
    for _ in 0..100 {
        if fresh.result().is_some() {
            break;
        }
        fresh.step().unwrap();
    }
    assert_eq!(fresh.result(), Some([73].as_slice()));
    drop(running);
    drop(resolved);
    assert_eq!(request(&mut m, &image, owner, "retire", &[old_image]), [0]);
    assert_eq!(request(&mut m, &image, owner, "retire", &[old_image]), [1]);
    assert_eq!(request(&mut m, &image, owner, "retire", &[new_image]), [1]);
    drop(fresh);
    drop(future);
    assert_eq!(request(&mut m, &image, owner, "retire", &[binding]), [0]);
    assert!(m.resolve_image_binding(binding).is_err());
    assert_eq!(request(&mut m, &image, owner, "retire", &[new_image]), [0]);
}
/// Bad operands preserve seal and bind plans, success spends them, and dropping image power blocks further changes.
#[test]
fn exact_one_shot_plans_and_current_authority_are_rechecked() {
    let image = requests();
    let (mut m, owner) = machine(&image);
    let provider = m.image_admission_mut().provider();
    let l = launch(&mut m, &provider, 9);
    let (staging, approval) = m.approve_image(owner, l).unwrap();
    for bad in [0, approval + 1, approval | (1 << 63)] {
        assert_eq!(
            request(&mut m, &image, owner, "seal", &[staging, bad]),
            [0, 1]
        );
    }
    let sealed = request(&mut m, &image, owner, "seal", &[staging, approval])[0];
    assert_eq!(
        request(&mut m, &image, owner, "seal", &[staging, approval]),
        [0, 1]
    );
    let plan = m.approve_image_binding(owner, sealed).unwrap();
    for args in [
        [0, sealed, plan],
        [owner.raw(), sealed + 1, plan],
        [owner.raw(), sealed, 0],
    ] {
        assert_eq!(request(&mut m, &image, owner, "bind", &args), [0, 1]);
    }
    let bound = request(&mut m, &image, owner, "bind", &[owner.raw(), sealed, plan]);
    assert_eq!(bound[1], 0);
    assert_eq!(
        request(&mut m, &image, owner, "bind", &[owner.raw(), sealed, plan]),
        [0, 1]
    );
    let l = launch(&mut m, &provider, 10);
    let (s, a) = m.approve_image(owner, l).unwrap();
    let plan = m.approve_image_binding(owner, sealed).unwrap();
    assert_eq!(
        m.contexts.drop_authority(
            0,
            &[Permission {
                power: Power::Images,
                scope: Scope::Domain(owner)
            }]
        ),
        Status::Success
    );
    assert_eq!(request(&mut m, &image, owner, "seal", &[s, a]), [0, 1]);
    assert_eq!(
        request(&mut m, &image, owner, "bind", &[owner.raw(), sealed, plan]),
        [0, 1]
    );
    assert_eq!(
        request(&mut m, &image, owner, "replace", &[bound[0], 1, sealed]),
        [1]
    );
    assert_eq!(request(&mut m, &image, owner, "retire", &[bound[0]]), [1]);
    assert_eq!(m.image_binding_version(bound[0]), Some(1));
}
/// A foreign provider leaves the binding version intact, while warm reset invalidates handles and live execution.
#[test]
fn foreign_provider_replacement_and_reset_are_fail_closed() {
    let image = requests();
    let (mut m, owner) = machine(&image);
    let provider = m.image_admission_mut().provider();
    let l = launch(&mut m, &provider, 9);
    let sealed = seal(&mut m, &image, owner, l);
    let bound = bind(&mut m, &image, owner, sealed);
    let other = m.image_admission_mut().provider();
    let l = launch(&mut m, &other, 10);
    let foreign = seal(&mut m, &image, owner, l);
    assert_eq!(
        request(&mut m, &image, owner, "replace", &[bound, 1, foreign]),
        [1]
    );
    assert_eq!(m.image_binding_version(bound), Some(1));
    let resolved = m.resolve_image_binding(bound).unwrap();
    let mut running = resolved.start().unwrap();
    running.step().unwrap();
    let l = launch(&mut m, &provider, 11);
    let (s, a) = m.approve_image(owner, l).unwrap();
    let plan = m.approve_image_binding(owner, sealed).unwrap();
    m.image_admission_mut()
        .reset(c1_platform::admission::Reset::Warm);
    assert!(running.step().is_err());
    assert!(resolved.start().is_err());
    assert!(m.resolve_image_binding(bound).is_err());
    assert_eq!(m.image_binding_version(bound), None);
    assert_eq!(request(&mut m, &image, owner, "seal", &[s, a]), [0, 1]);
    assert_eq!(
        request(&mut m, &image, owner, "bind", &[owner.raw(), sealed, plan]),
        [0, 1]
    );
    assert_eq!(
        request(&mut m, &image, owner, "replace", &[bound, 1, foreign]),
        [1]
    );
    assert_eq!(request(&mut m, &image, owner, "retire", &[foreign]), [1]);
}
/// Retirement refuses while a resolved image runs; after both leases drop, its binding and pending plan fail.
#[test]
fn domain_retirement_waits_for_resolved_native_uses_and_withdraws_plans() {
    let image = requests();
    let (mut m, actor) = machine(&image);
    let owner = m.target;
    let provider = m.image_admission_mut().provider();
    let l = launch(&mut m, &provider, 7);
    let (s, a) = m.approve_image(owner, l).unwrap();
    let sealed = request(&mut m, &image, actor, "seal", &[s, a])[0];
    let plan = m.approve_image_binding(owner, sealed).unwrap();
    let binding = request(&mut m, &image, actor, "bind", &[owner.raw(), sealed, plan])[0];
    let pending = m.approve_image_binding(owner, sealed).unwrap();
    let resolved = m.resolve_image_binding(binding).unwrap();
    let mut running = resolved.start().unwrap();
    running.step().unwrap();
    assert_eq!(
        request(&mut m, &image, actor, "domain_retire", &[owner.raw()]),
        [1]
    );
    assert!(running.step().is_ok());
    drop(running);
    drop(resolved);
    assert_eq!(
        request(&mut m, &image, actor, "domain_retire", &[owner.raw()]),
        [0]
    );
    assert!(m.resolve_image_binding(binding).is_err());
    assert_eq!(
        request(
            &mut m,
            &image,
            actor,
            "bind",
            &[owner.raw(), sealed, pending]
        ),
        [0, 1]
    );
    assert_eq!(request(&mut m, &image, actor, "retire", &[sealed]), [1]);
}
/// Neither a mismatched signature nor a matching image from another owner can advance the binding version.
#[test]
fn incompatible_signature_and_wrong_owner_cannot_change_binding() {
    let image = requests();
    let (mut m, owner) = machine(&image);
    let provider = m.image_admission_mut().provider();
    let old = launch(&mut m, &provider, 41);
    let sealed = seal(&mut m, &image, owner, old);
    let binding = bind(&mut m, &image, owner, sealed);
    let package =
        wat::parse_str("(module (func (export \"run\") (result i32) i32.const 12))").unwrap();
    let a = m.image_admission_mut();
    let artifact = a.translate(&package, &provider).unwrap();
    let changed = a
        .authorize(
            &artifact,
            &Requirement {
                package,
                producer: a.producer(),
                provider: provider.clone(),
                export: "run".into(),
                signature: Signature {
                    params: vec![],
                    results: vec![Ty::I32],
                },
            },
            &[],
        )
        .unwrap();
    let incompatible = seal(&mut m, &image, owner, changed);
    assert_eq!(
        request(
            &mut m,
            &image,
            owner,
            "replace",
            &[binding, 1, incompatible]
        ),
        [1]
    );
    let same = launch(&mut m, &provider, 42);
    let target = m.target;
    let (s, a) = m.approve_image(target, same).unwrap();
    let other = request(&mut m, &image, owner, "seal", &[s, a])[0];
    assert_eq!(
        request(&mut m, &image, owner, "replace", &[binding, 1, other]),
        [1]
    );
    for args in [
        [0, 1, sealed],
        [binding, u64::MAX, sealed],
        [binding, 1, binding],
    ] {
        assert_eq!(request(&mut m, &image, owner, "replace", &args), [1]);
    }
    assert_eq!(m.image_binding_version(binding), Some(1));
    let plan = m.approve_image_binding(owner, incompatible).unwrap();
    assert_eq!(
        request(&mut m, &image, owner, "retire", &[incompatible]),
        [0]
    );
    assert_eq!(
        request(
            &mut m,
            &image,
            owner,
            "bind",
            &[owner.raw(), incompatible, plan]
        ),
        [0, 1]
    );
    for object in [0, plan, s, u64::MAX] {
        assert_eq!(request(&mut m, &image, owner, "retire", &[object]), [1]);
    }
}
/// Resolving a newly published binding runs the approved code to its expected native return value.
#[test]
fn native_seal_bind_resolves_real_approved_execution() {
    let image = requests();
    let (mut m, owner) = machine(&image);
    let provider = m.image_admission_mut().provider();
    let l = launch(&mut m, &provider, 41);
    let (staging, approval) = m.approve_image(owner, l).unwrap();
    let sealed = request(&mut m, &image, owner, "seal", &[staging, approval]);
    assert_eq!(sealed[1], 0);
    assert_ne!(sealed[0], 0);
    let plan = m.approve_image_binding(owner, sealed[0]).unwrap();
    let bound = request(
        &mut m,
        &image,
        owner,
        "bind",
        &[owner.raw(), sealed[0], plan],
    );
    assert_eq!(bound[1], 0);
    assert_eq!(m.image_binding_version(bound[0]), Some(1));
    let resolved = m.resolve_image_binding(bound[0]).unwrap();
    let mut execution = resolved.start().unwrap();
    for _ in 0..100 {
        if execution.result().is_some() {
            break;
        }
        execution.step().unwrap();
    }
    assert_eq!(execution.result(), Some([41].as_slice()));
}
