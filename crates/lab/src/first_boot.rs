//! Single-core First Boot board. The host supplies a clock and initial bindings;
//! the translated scheduler and timer handler own every subsequent handoff.

use anyhow::{Context, Result, anyhow, bail, ensure};
use c1_cpu::Config;
use c1_lab::Program;
use serde_json::{Value, json};
pub(crate) mod apps;
pub(crate) mod ipc;
mod monitor;
use c1_isa::{Function, Image};
use c1_platform::{
    contexts::{
        ContextId, ContextSpec, Contexts, DomainId, LaunchId, Permission, Power, Role, Route,
        Scope, Status, Transition,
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
    source: String,
    lines: Vec<u32>,
}

/// Suggested input is text only; it is not compiled or linked into the initial board.
const SAMPLE: &str = include_str!("../../../os/first-boot/replacement.rs");

impl Code {
    /// Translate the actual compiler output and retain its source map for inspection.
    fn compile(source: &str, names: &[&str]) -> Result<Self> {
        let wasm = c1_frontend::compile(source, true)?;
        let image = c1_translate::translate_with_system_imports(&wasm, 0, names)?;
        let map = c1_frontend::lines(&wasm)?;
        let lines = image
            .wasm
            .iter()
            .map(|op| {
                map.range(..=op.offset)
                    .next_back()
                    .map_or(0, |(_, line)| *line)
            })
            .collect();
        Ok(Self {
            image,
            source: source.into(),
            lines,
        })
    }

    /// Check a private, one-page worker before consuming a slot. It receives no OS imports.
    fn replacement(source: &str) -> Result<Self> {
        ensure!(
            source.len() <= 16 * 1024,
            "Program exceeds 16 KiB of Rust source"
        );
        let mut code = Self::compile(source, &[])?;
        let image = &code.image;
        let entry = *image
            .exports
            .get("run")
            .context("Provide pub fn run() -> u32")?;
        let sig = &image.functions[entry].sig;
        ensure!(
            sig.params.is_empty() && sig.results == [c1_isa::Ty::I32] && image.start.is_none(),
            "Expected run() -> i32 in Wasm and no start function"
        );
        ensure!(
            matches!(image.memories.as_slice(), [m] if m.min==1 && !m.wide && !m.shared),
            "The replacement must fit one private 64 KiB page"
        );
        ensure!(
            image.required == 0
                && image.words.len() <= 16_384
                && image.tables.iter().all(|t| t.min <= 1024),
            "Replacement exceeds the board budget"
        );
        // This board allocates one page, even if the module omits a maximum.
        code.image.memories[0].max = Some(1);
        c1_cpu::Cpu::with_config(&code.image, "run", &[], board_config())
            .map_err(anyhow::Error::msg)?;
        Ok(code)
    }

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
    faulting: Option<Code>,
    service: Option<(ipc::Options, Code)>,
    workspace: Option<apps::Workspace>,
    /// Once admitted, the external input is immutable for this board and all its replays.
    replacement: std::cell::OnceCell<Code>,
}

impl Images {
    /// Compile only the bundled Rust sources. No application can select its own imports.
    pub(super) fn build() -> Result<Self> {
        Self::for_scenario(false)
    }

    /// Select an original board without granting a user-provided replacement any imports.
    pub(super) fn for_scenario(lifecycle: bool) -> Result<Self> {
        Self::build_board(lifecycle, None)
    }

    /// Each scenario fixes the exact set of OS imports and memory bindings.
    pub(crate) fn build_board(lifecycle: bool, ipc: Option<ipc::Options>) -> Result<Self> {
        ensure!(!lifecycle || ipc.is_none(), "Select exactly one board");
        let (scheduler, application, faulting, service) = if let Some(options) = ipc {
            let (scheduler, client, server) = ipc::programs()?;
            (scheduler, client, None, Some((options, server)))
        } else {
            let (scheduler, faulting) = if lifecycle {
                let scheduler = Code::compile(
                    include_str!("../../../os/first-boot/lifecycle.rs"),
                    &[
                        "context_switch",
                        "context_release",
                        "device_write32",
                        "device_write64",
                        "domain_create",
                        "domain_retire",
                    ],
                )
                .context("compiling lifecycle scheduler")?;
                let worker = Code::replacement(include_str!("../../../os/first-boot/faulting.rs"))?;
                (scheduler, Some(worker))
            } else {
                let scheduler = Code::compile(
                    include_str!("../../../os/first-boot/scheduler.rs"),
                    &[
                        "context_switch",
                        "context_release",
                        "device_write32",
                        "device_write64",
                    ],
                )
                .context("compiling scheduler")?;
                (scheduler, None)
            };
            let application =
                Code::compile(include_str!("../../../os/first-boot/application.rs"), &[])
                    .context("compiling application")?;
            (scheduler, application, faulting, None)
        };
        Self::assemble(scheduler, application, faulting, service, None)
    }

    /// Every roster uses the same trusted interrupt handler and idle entry.
    fn assemble(
        scheduler: Code,
        application: Code,
        faulting: Option<Code>,
        service: Option<(ipc::Options, Code)>,
        workspace: Option<apps::Workspace>,
    ) -> Result<Self> {
        let handler = Code::compile(
            include_str!("../../../os/first-boot/interrupt.rs"),
            &["device_write32", "device_write64", "irq_schedule"],
        )
        .context("compiling timer handler")?;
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
            faulting,
            service,
            workspace,
            replacement: Default::default(),
            idle: Code {
                image: idle,
                source: String::new(),
                lines: vec![],
            },
        })
    }
}

/// Only the slot and its rights are fixed at boot, not the future program or its state.
#[derive(Clone, Copy)]
struct Successor {
    launch: LaunchId,
    domain: DomainId,
    root: ContextId,
}

/// Use one base-only feature profile for the initial board and later arrivals.
fn board_config() -> Config {
    Config {
        features: 0,
        ..Default::default()
    }
}

/// Trusted boot identities. Only the scheduler receives the application handles.
struct Board<'a> {
    images: &'a Images,
    domains: [u64; 3],
    machine: Machine<'a>,
    apps: [ContextId; 2],
    third: Option<(DomainId, ContextId)>,
    mailbox: Option<apps::mail::Mailbox>,
    successor: Option<Successor>,
    ipc: Option<ipc::Trace>,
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
        let workspace = images.workspace.as_ref();
        let features = workspace.map_or(0, |w| w.profile.features());
        let mut contexts = Contexts::new([features]);
        let a = contexts.provision_domain([]).map_err(boot_error)?;
        let b = contexts.provision_domain([]).map_err(boot_error)?;
        let os = contexts.provision_domain([]).map_err(boot_error)?;
        let mut devices = Devices::new(1, 0).context("timer controller")?;
        let mut assign = |bank, extent| {
            devices
                .assign_bank(bank, os.raw(), extent, BankRights::WRITE)
                .context("device assignment")
        };
        let enable = assign(Bank::Controller, 0x10008..0x1000c)?;
        let complete = assign(Bank::Controller, 8..12)?;
        let timer = assign(Bank::Timer, 8..16)?;
        let mut machine = Machine::with_memory(
            contexts,
            devices,
            if images.service.is_some() {
                5
            } else if workspace.is_some_and(|w| w.shared) {
                3
            } else {
                0
            },
        );
        let resident =
            |machine: &mut Machine<'a>, domain, token, role, image: &'a Image, args: &[u64]| {
                machine
                    .provision(
                        domain,
                        ContextSpec::worker(token, token, token, features).with_role(role),
                        image,
                        "run",
                        args,
                        Config {
                            features,
                            ..board_config()
                        },
                    )
                    .map_err(anyhow::Error::msg)
            };
        let mut third = None;
        let mut mailbox = None;
        let (apps, ipc) = if let Some(w) = workspace.filter(|w| w.shared) {
            let (ids, view) = apps::mail::pair(&mut machine, a, b, &images.application, w)?;
            mailbox = Some(view);
            (ids, None)
        } else if let Some(w) = workspace {
            let first = resident(
                &mut machine,
                a,
                1,
                Role::Worker,
                &images.application.image,
                w.args(0),
            )?;
            let second = resident(&mut machine, b, 2, Role::Worker, &w.second.image, w.args(1))?;
            if let Some(code) = &w.third {
                let c = machine.contexts.provision_domain([]).map_err(boot_error)?;
                let id = resident(&mut machine, c, 6, Role::Worker, &code.image, w.args(2))?;
                third = Some((c, id));
            }
            ([first, second], None)
        } else if let Some((options, service)) = &images.service {
            let (apps, trace) =
                ipc::provision(&mut machine, a, b, &images.application, service, *options)?;
            (apps, Some(trace))
        } else {
            let first = resident(
                &mut machine,
                a,
                1,
                Role::Worker,
                &images.application.image,
                &[32],
            )?;
            let second = if let Some(worker) = &images.faulting {
                resident(&mut machine, b, 2, Role::Worker, &worker.image, &[])?
            } else {
                resident(
                    &mut machine,
                    b,
                    2,
                    Role::Worker,
                    &images.application.image,
                    &[24],
                )?
            };
            ([first, second], None)
        };
        let [first, second] = apps;

        let mut args = vec![first.raw(), second.raw()];
        if ipc.is_some() {
            args.extend([a.raw(), b.raw()]);
        }
        let mut domains = vec![a, b];
        if workspace.is_some() {
            let (dc, c) = third.map_or((0, 0), |(domain, id)| (domain.raw(), id.raw()));
            args.extend([c, a.raw(), b.raw(), dc]);
            domains.extend(third.map(|(domain, _)| domain));
        }
        let mut rights = Vec::new();
        let successor = if images.faulting.is_some() {
            let (launch, domain, root) = machine
                .reserve_successor(second)
                .map_err(anyhow::Error::msg)?;
            rights.push(Permission {
                power: Power::CreateDomain,
                scope: Scope::Launch(launch),
            });
            domains.push(domain);
            args.extend([a.raw(), b.raw(), launch.raw(), root.raw()]);
            Some(Successor {
                launch,
                domain,
                root,
            })
        } else {
            None
        };
        for domain in domains {
            let scope = Scope::Domain(domain);
            rights
                .extend([Power::Schedule, Power::Release].map(|power| Permission { power, scope }));
            if successor.is_some() || ipc.is_some() || workspace.is_some() {
                rights.push(Permission {
                    power: Power::Terminate,
                    scope,
                });
            }
        }
        machine
            .contexts
            .provision_authority(os, rights.iter().copied(), rights.iter().copied())
            .map_err(boot_error)?;
        args.extend([enable, timer]);
        let scheduler = resident(
            &mut machine,
            os,
            3,
            Role::Worker,
            &images.scheduler.image,
            &args,
        )?;
        let handler = resident(
            &mut machine,
            os,
            4,
            Role::Irq(0),
            &images.handler.image,
            &[complete, timer],
        )?;
        let idle = resident(&mut machine, os, 5, Role::Idle(0), &images.idle.image, &[])?;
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
        if let Some((_, c)) = third {
            machine
                .contexts
                .provision_route(Route::Scheduler(c), scheduler)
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
            third,
            mailbox,
            successor,
            ipc,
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
                    self.apps.iter().all(|id| self.machine.cpu(*id).is_none())
                        && self
                            .third
                            .is_none_or(|(_, id)| self.machine.cpu(id).is_none())
                        && self
                            .successor
                            .is_none_or(|s| self.machine.cpu(s.root).is_none()),
                    "idle before worker release"
                );
                Ok(true)
            }
            // Only an unhandled application fault with verified retirement may continue.
            Step::Fault {
                context,
                transition: Transition::Transferred { from, to },
                ..
            } if (self
                .successor
                .is_some_and(|s| self.apps.contains(context) || *context == s.root)
                || (self.ipc.is_some() && *context == self.apps[1])
                || (self.images.workspace.is_some()
                    && (self.apps.contains(context)
                        || self.third.is_some_and(|(_, id)| id == *context))))
                && from == context
                && *to == self.scheduler
                && self.machine.contexts.state(*context)
                    == Some(c1_platform::contexts::State::Terminated) =>
            {
                Ok(false)
            }
            Step::Instruction { .. }
            | Step::Interrupt { .. }
            | Step::Transition(Transition::Transferred { .. } | Transition::Stayed(_)) => Ok(false),
            other => bail!("unexpected boundary: {other:?}"),
        }
    }
}

/// Print the same committed events a browser user can rewind to.
pub(super) fn run(lifecycle: bool, file: Option<String>, ipc: Option<ipc::Options>) -> Result<()> {
    let images = if ipc.is_some() {
        Images::build_board(false, ipc)?
    } else if lifecycle {
        Images::for_scenario(true)?
    } else {
        Images::build()?
    };
    let mut monitor = Monitor::new(&images)?;
    println!("C1 First Boot | base ISA | one core | two application domains at boot");
    let print = |event: &monitor::Event| println!("{:5}  {}", event.tick, event.text);
    monitor.execute(|_, _, _| {}, print)?;
    if lifecycle {
        let source = match file {
            Some(path) => {
                std::fs::read_to_string(path).context("reading replacement Rust source")?
            }
            None => SAMPLE.to_owned(),
        };
        print(monitor.load(&source)?);
        monitor.execute(|_, _, _| {}, print)?;
    }
    Ok(())
}
