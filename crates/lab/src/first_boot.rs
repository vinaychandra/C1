//! Single-core First Boot board. The host supplies a clock and initial bindings;
//! the translated scheduler and timer handler own every subsequent handoff.

use anyhow::{Context, Result, anyhow, bail, ensure};
use c1_cpu::Config;
use c1_lab::Program;
use serde_json::{Value, json};
mod monitor;
use c1_isa::{Function, Image};
use c1_platform::{
    contexts::{
        ContextId, ContextSpec, Contexts, Permission, Power, Role, Route, Scope, Status, Transition,
    },
    devices::{Bank, BankRights, Devices},
    machine::{Machine, Step},
};
pub(super) use monitor::{Command, Monitor};

#[cfg(all(test, target_os = "macos"))]
mod tests;

/// Source and line numbers belong to the exact executable the CPU borrows.
struct Code {
    image: Image,
    source: &'static str,
    lines: Vec<u32>,
}

impl Code {
    /// Provide native-only listings for idle and three mapped views for Rust.
    fn listing(&self) -> Value {
        let mut listing = Program::image_listing(&self.image, &self.lines);
        listing["source"] = json!(self.source);
        listing
    }
}

/// Immutable images kept alive for the duration of the machine.
pub(super) struct Images {
    scheduler: Code,
    handler: Code,
    application: Code,
    idle: Code,
}

impl Images {
    /// Compile only the bundled Rust sources. No application can select its own imports.
    pub(super) fn build() -> Result<Self> {
        let compile = |source, names: &[&str]| -> Result<Code> {
            let wasm = c1_frontend::compile(source, true)?;
            let image = c1_translate::translate_with_system_imports(&wasm, 0, names)?;
            let map = c1_frontend::lines(&wasm)?;
            let lines = image
                .wasm
                .iter()
                .map(|op| map.range(..=op.offset).next_back().map_or(0, |(_, v)| *v))
                .collect();
            Ok(Code {
                image,
                source,
                lines,
            })
        };
        let scheduler = compile(
            include_str!("../../../os/first-boot/scheduler.rs"),
            &[
                "context_switch",
                "context_release",
                "device_write32",
                "device_write64",
            ],
        )
        .context("compiling scheduler")?;
        let handler = compile(
            include_str!("../../../os/first-boot/interrupt.rs"),
            &["device_write32", "device_write64", "irq_schedule"],
        )
        .context("compiling timer handler")?;
        let application = compile(include_str!("../../../os/first-boot/application.rs"), &[])
            .context("compiling application")?;
        // WAIT is reserved for the idle role, not a general-purpose guest import.
        let mut idle = Image {
            words: vec![0xe0000000, 0x10ffffff],
            functions: vec![Function {
                peak: 1,
                ..Default::default()
            }],
            ..Default::default()
        };
        idle.exports.insert("run".into(), 0);
        Ok(Self {
            scheduler,
            handler,
            application,
            idle: Code {
                image: idle,
                source: "",
                lines: vec![],
            },
        })
    }
}

/// Trusted boot identities. Only the scheduler receives the two application handles.
struct Board<'a> {
    images: &'a Images,
    domains: [u64; 3],
    machine: Machine<'a>,
    apps: [ContextId; 2],
    scheduler: ContextId,
    handler: ContextId,
    idle: ContextId,
}

/// Keep boot refusals distinct from a refusal observed by a running guest.
fn boot_error(status: Status) -> anyhow::Error {
    anyhow!("First Boot provisioning failed: {status:?}")
}

impl<'a> Board<'a> {
    /// Install a fixed roster and routes. All sources and the timer start disabled.
    fn provision(images: &'a Images) -> Result<Self> {
        let mut contexts = Contexts::new([0]);
        let a = contexts.provision_domain([]).map_err(boot_error)?;
        let b = contexts.provision_domain([]).map_err(boot_error)?;
        let rights = [a, b].into_iter().flat_map(|domain| {
            [Power::Schedule, Power::Release].map(|power| Permission {
                power,
                scope: Scope::Domain(domain),
            })
        });
        let os = contexts.provision_domain(rights).map_err(boot_error)?;
        let mut devices = Devices::new(1, 0).context("timer controller")?;
        let mut assign = |bank, extent| {
            devices
                .assign_bank(bank, os.raw(), extent, BankRights::WRITE)
                .context("device assignment")
        };
        let enable = assign(Bank::Controller, 0x10008..0x1000c)?;
        let complete = assign(Bank::Controller, 8..12)?;
        let timer = assign(Bank::Timer, 8..16)?;
        let mut machine = Machine::new(contexts, devices);
        let mut resident = |domain, token, role, image, args: &[u64]| {
            machine
                .provision(
                    domain,
                    ContextSpec::worker(token, token, token, 0).with_role(role),
                    image,
                    "run",
                    args,
                    Config {
                        features: 0,
                        ..Default::default()
                    },
                )
                .map_err(anyhow::Error::msg)
        };
        let apps = [
            resident(a, 1, Role::Worker, &images.application.image, &[32])?,
            resident(b, 2, Role::Worker, &images.application.image, &[24])?,
        ];
        let scheduler = resident(
            os,
            3,
            Role::Worker,
            &images.scheduler.image,
            &[apps[0].raw(), apps[1].raw(), enable, timer],
        )?;
        let handler = resident(
            os,
            4,
            Role::Irq(0),
            &images.handler.image,
            &[complete, timer],
        )?;
        let idle = resident(os, 5, Role::Idle(0), &images.idle.image, &[])?;
        for (route, target) in [
            (Route::Scheduler(apps[0]), scheduler),
            (Route::Scheduler(apps[1]), scheduler),
            (Route::Irq(0), handler),
            (Route::IrqScheduler(0), scheduler),
            (Route::Idle(0), idle),
        ] {
            machine
                .contexts
                .provision_route(route, target)
                .map_err(boot_error)?;
        }
        machine
            .contexts
            .bootstrap(0, scheduler)
            .map_err(boot_error)?;
        machine.contexts.finish_boot();
        Ok(Self {
            images,
            domains: [a.raw(), b.raw(), os.raw()],
            machine,
            apps,
            scheduler,
            handler,
            idle,
        })
    }

    /// Issue one instruction or accept an interrupt before fetch. Only an issue ticks the timer.
    fn advance(&mut self) -> Result<Step> {
        let step = self.machine.step().map_err(anyhow::Error::msg)?;
        if !matches!(step, Step::Interrupt { .. }) {
            self.machine.devices.advance_ticks(1);
        }
        Ok(step)
    }

    /// A refused switch belongs to guest policy. Only idle after cleanup is a normal halt.
    fn halted(&self, step: &Step) -> Result<bool> {
        match step {
            Step::Wait {
                context,
                ready: false,
            } if *context == self.idle => {
                ensure!(
                    self.apps.iter().all(|id| self.machine.cpu(*id).is_none()),
                    "idle before both releases"
                );
                Ok(true)
            }
            Step::Instruction { .. }
            | Step::Interrupt { .. }
            | Step::Transition(Transition::Transferred { .. } | Transition::Stayed(_)) => Ok(false),
            other => bail!("unexpected boundary: {other:?}"),
        }
    }
}

/// Print the same committed events a browser user can rewind to.
pub(super) fn run() -> Result<()> {
    let images = Images::build()?;
    let mut monitor = Monitor::new(&images)?;
    println!("C1 First Boot | base ISA | one core | two application domains");
    monitor.execute(
        |_, _, _| {},
        |event| println!("{:5}  {}", event.tick, event.text),
    )
}
