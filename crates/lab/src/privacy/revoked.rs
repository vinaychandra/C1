//! Native read-window withdrawal probe; uses only a public sentinel.

use anyhow::{Context, Result, anyhow, bail, ensure};
use c1_cpu::Config;
use c1_isa::{DEFAULT_FEATURES, Function, Image, Memory, Ty};
use c1_platform::{
    contexts::{ContextId, ContextSpec, Contexts, Permission, Power, Route, Scope, Transition},
    devices::Devices,
    machine::{Machine, Step},
    ownership::{AddressWidth, Rights, Width},
};

const SENTINEL: u64 = 0x51a7;

/// Attribute setup failures to the probe rather than a guest refusal.
fn checked<T, E: std::fmt::Debug>(result: std::result::Result<T, E>) -> Result<T> {
    result.map_err(|e| anyhow!("revoked-window fixture: {e:?}"))
}

/// Only the reader needs a window; the owner receives a grant handle.
fn image(words: &[u32], memory: bool) -> Image {
    let mut function = Function {
        peak: 4,
        ..Default::default()
    };
    function.sig.params = vec![Ty::I64];
    Image {
        words: words.to_vec(),
        functions: vec![function],
        exports: [("run".into(), 0)].into(),
        memories: if memory {
            vec![Memory {
                min: 1,
                ..Default::default()
            }]
        } else {
            vec![]
        },
        ..Default::default()
    }
}

/// Require an ordinary retirement from the expected context, not a handoff or fault.
fn instruction(machine: &mut Machine<'_>, context: ContextId) -> Result<()> {
    let pc = machine.cpu(context).context("missing probe CPU")?.pc;
    ensure!(
        checked(machine.step())? == Step::Instruction { context, pc },
        "expected native instruction"
    );
    Ok(())
}

/// Read through a live grant, revoke it with the owner's native `grant.revoke`,
/// then require the same scheduler's next load to fault without retiring. Trusted
/// setup supplies memory and a read-only window, not the revocation or load result.
/// Schedule authority over the owner remains live throughout the probe.
pub(super) fn probe() -> Result<u16> {
    run(&[0xe0300044, 0xe0310000])
}

/// The negative control substitutes an owner that never revokes its grant.
fn run(owner_words: &[u32]) -> Result<u16> {
    let read = image(&[0x40000000, 0x02000001, 0x04000000, 0x40000000], true);
    let revoke = image(owner_words, false);
    let mut contexts = Contexts::new([DEFAULT_FEATURES]);
    let home = checked(contexts.provision_domain([]))?;
    let kernel = checked(contexts.provision_domain([Permission {
        power: Power::Schedule,
        scope: Scope::Domain(home),
    }]))?;
    let mut machine = Machine::with_memory(contexts, Devices::new(1, 0).context("devices")?, 1);
    let owner = checked(machine.memory_domain(home))?;
    let reader = checked(machine.memory_domain(kernel))?;
    let ownership = machine.ownership_mut();
    let memory = checked(ownership.create_memory(owner, AddressWidth::I32, 1, 1, false))?;
    let own = checked(ownership.bind_memory(owner, memory, Rights::RW))?;
    checked(ownership.store(owner, own, 0, 0, Width::B4, false, SENTINEL))?;
    let grant = checked(ownership.issue(owner, memory, 0, 1, reader, Rights::READ))?;
    let window = checked(ownership.create_window(reader, AddressWidth::I32, 1))?;
    let binding = checked(ownership.bind_window(reader, window, Rights::READ))?;
    checked(ownership.map_window(reader, window, 0, grant, 0, 1, Rights::READ))?;
    let scheduler = checked(machine.provision_mapped(
        kernel,
        ContextSpec::worker(1, 1, 1, 0),
        &read,
        "run",
        &[0],
        Config::default(),
        &[binding],
    ))?;
    let revoker = checked(machine.provision(
        home,
        ContextSpec::worker(2, 2, 2, 0),
        &revoke,
        "run",
        &[grant.raw()],
        Config::default(),
    ))?;
    checked(
        machine
            .contexts
            .provision_route(Route::Scheduler(revoker), scheduler),
    )?;
    checked(machine.contexts.bootstrap(0, scheduler))?;
    instruction(&mut machine, scheduler)?;
    ensure!(
        machine.cpu(scheduler).context("scheduler")?.stack == [SENTINEL],
        "live native read mismatch"
    );
    ensure!(
        machine.contexts.switch(0, revoker)
            == Transition::Transferred {
                from: scheduler,
                to: revoker
            },
        "scheduler cannot dispatch owner"
    );
    instruction(&mut machine, revoker)?;
    ensure!(
        machine.cpu(revoker).context("owner")?.stack == [0],
        "native revoke refused"
    );
    ensure!(
        checked(machine.step())?
            == Step::Transition(Transition::Transferred {
                from: revoker,
                to: scheduler
            }),
        "owner did not yield to same scheduler"
    );
    instruction(&mut machine, scheduler)?; // discard the previously authorized read
    instruction(&mut machine, scheduler)?; // address zero; the stale slot is untouched
    let before = machine.cpu(scheduler).context("scheduler")?;
    let pc = before.pc;
    let stack = before.stack.clone();
    let Step::Fault { context, fault, .. } = checked(machine.step())? else {
        bail!("stale read window did not fault");
    };
    ensure!(
        context == scheduler
            && fault.cause == 0x24
            && fault.pc == pc
            && fault.info0 == 0
            && fault.info1 == (1 << 32) | (2 << 41),
        "wrong revoked-load fault: {fault:?}"
    );
    let after = machine.cpu(scheduler).context("scheduler after fault")?;
    ensure!(
        after.pc == pc && after.stack == stack,
        "revoked load retired or exposed data"
    );
    ensure!(
        checked(
            machine
                .ownership_mut()
                .load(owner, own, 0, 0, Width::B4, false)
        )? == SENTINEL,
        "owner data changed"
    );
    Ok(fault.cause)
}

#[cfg(test)]
mod tests {
    //! A stale-slot fault only counts when withdrawal actually committed.

    /// A no-op must not suffice to pass the stale-read check.
    #[test]
    fn missing_native_revoke_fails_closed() {
        let error = super::run(&[0x01000000, 0xe0310000]).unwrap_err();
        assert!(error.to_string().contains("native revoke refused"));
    }

    /// The second load raises the architectural revoked-window fault.
    #[test]
    fn native_scheduler_read_is_revoked() {
        assert_eq!(super::probe().unwrap(), 0x24);
    }
}
