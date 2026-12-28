//! Compare the scheduler’s actual result slots after private success and failure.

use anyhow::{Context, Error, Result, ensure};
use c1_cpu::Config;
use c1_isa::{Function, Image, Signature, Ty};
use c1_platform::{
    contexts::*,
    devices::Devices,
    machine::{Machine, Step},
};

/// Only the scheduler's own slots, never a serialized machine or worker snapshot.
#[derive(Debug, PartialEq)]
pub(super) struct Report {
    pub handle: u64,
    pub redirect: u64,
    pub terminal: u64,
    pub fields: [[u64; 2]; 6],
}

/// Use raw C1 to give the scheduler even the event selectors unavailable to Wasm.
/// Keep each result on the stack so an unexpected extra return is detectable.
fn kernel() -> Image {
    const TARGET: u32 = 0x2000_0000; // LOCAL.GET 0
    const SWITCH: u32 = 0xe003_0000;
    let mut words = vec![
        TARGET,
        SWITCH, // run until the nested yield
        TARGET, // read slot zero while the worker is suspended
        TARGET,
        0x0400_0001,
        0xe030_0051, // try FAULT.RESOLVE retry using a context as an event
        0xe031_0002, // try IRQ.RETURN outside its episode
        TARGET,
        SWITCH, // the authorized resume
        TARGET,
        SWITCH, // probe the retired worker
        TARGET,
        0xe030_0050, // FAULT.ACCEPT
    ];
    words.extend(EVENT_READS);
    raw(words, vec![Ty::I64])
}

/// All six readable event fields, in selector order, each returning value then status.
const EVENT_READS: [u32; 6] = [
    0xe0320000, 0xe0320001, 0xe0320002, 0xe0320003, 0xe0320004, 0xe0320005,
];

/// Fixed native probes are trusted fixtures, not an admission route for user code.
fn raw(words: Vec<u32>, params: Vec<Ty>) -> Image {
    Image {
        words,
        functions: vec![Function {
            sig: Signature {
                params,
                results: vec![],
            },
            peak: 32,
            ..Default::default()
        }],
        exports: [("run".into(), 0)].into(),
        ..Default::default()
    }
}

/// Keep unexpected provisioning errors distinct from guest refusals.
fn setup(status: Status) -> Error {
    anyhow::anyhow!("privacy board setup: {status:?}")
}

/// The scheduler has only Schedule over this worker’s domain, not recovery rights.
fn board<'a>() -> Result<(Machine<'a>, DomainId, DomainId)> {
    let mut c = Contexts::new([0]);
    let app = c.provision_domain([]).map_err(setup)?;
    let os = c
        .provision_domain([Permission {
            power: Power::Schedule,
            scope: Scope::Domain(app),
        }])
        .map_err(setup)?;
    Ok((
        Machine::new(c, Devices::new(1, 0).context("controller")?),
        app,
        os,
    ))
}

/// The same program either returns through its caller or faults on a private address.
pub(super) fn run(value: u32, fail: bool) -> Result<Report> {
    let wasm = wat::parse_str(
        r#"(module
        (import "c1" "context_yield" (func $pause (result i32)))
        (memory 1)
        (func $inner (param i32 i32) (result i32)
            local.get 0 call $pause drop
            local.get 1 if local.get 0 i32.load drop end)
        (func (export "run") (param i32 i32) (result i32)
            local.get 0 local.get 1 call $inner i32.const 1 i32.add))"#,
    )?;
    let program = c1_translate::translate_with_system_imports(&wasm, 0, &["context_yield"])?;
    let scheduler = kernel();
    let (mut m, app, os) = board()?;
    let worker = m
        .provision(
            app,
            ContextSpec::worker(1, 1, 1, 0),
            &program,
            "run",
            &[value.into(), fail.into()],
            Config::default(),
        )
        .map_err(Error::msg)?;
    let host = m
        .provision(
            os,
            ContextSpec::worker(2, 2, 2, 0),
            &scheduler,
            "run",
            &[worker.raw()],
            Config::default(),
        )
        .map_err(Error::msg)?;
    m.contexts
        .provision_route(Route::Scheduler(worker), host)
        .map_err(setup)?;
    m.contexts.bootstrap(0, host).map_err(setup)?;
    m.contexts.finish_boot();

    let mut saved = None;
    let mut resumed = false;
    let mut faulted = false;
    for _ in 0..128 {
        let step = m.step().map_err(Error::msg)?;
        let cpu = m.cpu(worker).context("missing worker")?;
        match step {
            Step::Transition(Transition::Transferred { from, to })
                if from == worker && to == host && saved.is_none() =>
            {
                ensure!(m.contexts.state(worker) == Some(State::Suspended) && cpu.depth == 1);
                ensure!(cpu.stack.get(cpu.fp) == Some(&u64::from(value)));
                saved = Some((
                    cpu.pc,
                    cpu.fp,
                    cpu.stack.clone(),
                    cpu.debug_frames().collect::<Vec<_>>(),
                ));
            }
            Step::Transition(Transition::Transferred { to, .. })
                if to == worker && saved.is_some() =>
            {
                let (pc, fp, stack, frames) = saved.as_ref().context("missing suspension")?;
                ensure!(
                    !resumed
                        && (cpu.pc, cpu.fp) == (*pc, *fp)
                        && &cpu.stack == stack
                        && cpu.debug_frames().eq(frames.iter().copied()),
                    "saved return changed"
                );
                resumed = true;
            }
            Step::Fault { context, fault, .. } => {
                ensure!(
                    context == worker && resumed && fail && fault.cause == 0x20,
                    "unexpected fault"
                );
                faulted = true;
            }
            Step::Stopped => anyhow::bail!("privacy board stopped"),
            _ => {}
        }
        let k = m.cpu(host).context("missing scheduler")?;
        if k.pc == (scheduler.words.len() * 4) as u64 {
            ensure!(
                resumed && fail == faulted && m.contexts.state(worker) == Some(State::Terminated)
            );
            if !fail {
                ensure!(cpu.result.as_deref() == Some(&[u64::from(value.wrapping_add(1))][..]));
            }
            let (prefix, fields) = k.stack.split_at_checked(8).context("missing results")?;
            let id = worker.raw();
            ensure!(
                prefix == [id, 0, id, 1, 1, 0, 2, 1],
                "unexpected scheduler output"
            );
            let fields: [[u64; 2]; 6] = fields.as_chunks::<2>().0.try_into()?;
            ensure!(
                k.stack.len() == 20 && fields == [[0, 1]; 6],
                "unexpected event data"
            );
            return Ok(Report {
                handle: prefix[2],
                redirect: prefix[3],
                terminal: prefix[6],
                fields,
            });
        }
    }
    anyhow::bail!("scheduler did not finish the probe")
}

/// Read the actual fault address on both sides of a scheduler handoff. This
/// distinguishes a protected report from one that was already discarded.
pub(super) fn live_fault(address: u32) -> Result<[[u64; 2]; 6]> {
    let mut load = raw(vec![0x40000000], vec![Ty::I32]);
    load.memories.push(c1_isa::Memory {
        min: 1,
        ..Default::default()
    });
    let recovery = raw(vec![0xe0320001, 0xe0310000, 0xe0320001], vec![]);
    let mut reads = EVENT_READS.to_vec();
    reads.extend([0x20000000, 0xe0030000]); // switch back to the handler
    let kernel = raw(reads, vec![Ty::I64]);
    let (mut m, app, os) = board()?;
    let worker = m
        .provision(
            app,
            ContextSpec::worker(1, 1, 1, 0),
            &load,
            "run",
            &[address.into()],
            Config::default(),
        )
        .map_err(Error::msg)?;
    let handler = m
        .provision(
            app,
            ContextSpec::worker(2, 2, 2, 0).with_role(Role::Recovery),
            &recovery,
            "run",
            &[],
            Config::default(),
        )
        .map_err(Error::msg)?;
    let observer = m
        .provision(
            os,
            ContextSpec::worker(3, 3, 3, 0),
            &kernel,
            "run",
            &[handler.raw()],
            Config::default(),
        )
        .map_err(Error::msg)?;
    m.contexts
        .provision_route(Route::Fault(app), handler)
        .map_err(setup)?;
    m.contexts
        .provision_route(Route::Scheduler(handler), observer)
        .map_err(setup)?;
    m.contexts.bootstrap(0, worker).map_err(setup)?;
    m.contexts.finish_boot();
    ensure!(matches!(m.step().map_err(Error::msg)?, Step::Fault{fault,..} if fault.cause == 0x20));
    for _ in 0..recovery.words.len() + kernel.words.len() {
        m.step().map_err(Error::msg)?;
    }
    let addr = u64::from(address);
    ensure!(
        m.cpu(handler).context("handler")?.stack == [addr, 0, 0, addr, 0],
        "fault address was not retained"
    );
    let slots = &m.cpu(observer).context("observer")?.stack;
    ensure!(slots.len() == 14 && slots[0] == handler.raw() && slots[13] == 0);
    Ok(slots[1..13].as_chunks::<2>().0.try_into()?)
}

#[cfg(test)]
mod tests {
    //! Compare authorized and unauthorized observations of the same state.
    use super::*;

    /// The recovery handler can still read a report hidden from the scheduler.
    #[test]
    fn live_event_is_scoped_to_recovery() {
        for address in [65536, 0x1234_5678] {
            assert_eq!(live_fault(address).unwrap(), [[0, 1]; 6]);
        }
    }

    /// Changing a private local and the reason for retirement must not change the report.
    #[test]
    fn same_report_for_different_frames_and_faults() {
        let normal = run(0x1234_5678, false).unwrap();
        assert_eq!(normal, run(0x8012_3456, true).unwrap());
        assert_eq!(normal, run(u32::MAX, true).unwrap());
        assert_eq!(normal.terminal, 2);
        assert_eq!(normal.fields, [[0, 1]; 6]);
    }
}
