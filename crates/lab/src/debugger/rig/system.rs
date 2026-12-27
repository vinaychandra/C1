//! Trusted inputs for the system lessons. A name in the import list never grants a power.
//! Reset and reverse execution repeat this setup before replaying native requests.
use super::*;
use crate::{SystemProfile, program::Handle};

/// An inert root: no imports, instructions beyond return, or scheduling rights.
static CHILD: LazyLock<Image> = LazyLock::new(|| image(&[0x16000000]));

/// Keep raw identities inside the simulator; send decimal strings to the browser.
pub(super) enum SystemState {
    /// No approved resources or management powers; useful for observing refusals.
    Probe,
    /// Only the lab scheduler can look up the approved child's root context.
    Dispatch {
        launch: LaunchId,
        parent: ContextId,
        child: Option<(u64, ContextId)>,
    },
    /// A single approved launch, optionally with an unstarted delegation recipient.
    Launch {
        profile: SystemProfile,
        launch: LaunchId,
        peer: Option<DomainId>,
        child: Option<u64>,
        granted: bool,
        dropped: bool,
    },
    /// A disposable domain, never the worker itself or the interrupt runtime.
    Lifecycle {
        target: DomainId,
        context: ContextId,
    },
}

impl Rig<'_> {
    /// A scheduled child's IRQ suspension is not another launch opportunity.
    pub(in crate::debugger) fn pending_child(&self) -> Option<ContextId> {
        let SystemState::Dispatch {
            parent,
            child: Some((_, root)),
            ..
        } = self.system.as_ref()?
        else {
            return None;
        };
        (self.worker == *parent && self.machine.contexts.state(*root) == Some(State::Suspended))
            .then_some(*root)
    }

    /// Give pending IRQs priority. Otherwise use the checked scheduling service at
    /// a distinct host boundary, without consuming a guest instruction or timer tick.
    pub(in crate::debugger) fn dispatch_child(&mut self) -> Result<bool> {
        let Some(root) = self.pending_child() else {
            return Ok(false);
        };
        if self.active_irq() || (self.machine.devices.ie() && self.machine.devices.wait_ready()) {
            return Ok(false);
        }
        ensure!(
            matches!(self.machine.contexts.switch(0, root), Transition::Transferred { from, to } if from == self.worker && to == root),
            "Child dispatch refused"
        );
        self.worker = root;
        self.event("child scheduled", None);
        Ok(true)
    }
}

impl SystemState {
    /// Bind only handles admitted by the preset and keep bootstrap IRQ setup separate.
    pub(super) fn prepare<'a>(
        profile: SystemProfile,
        machine: &mut Machine<'a>,
        worker: DomainId,
        bootstrap: Permission,
        parent: ContextId,
        image: &'a Image,
        config: Config,
    ) -> Result<Self> {
        let mut grants = vec![bootstrap];
        let fixture = match profile {
            SystemProfile::Probe => Self::Probe,
            SystemProfile::Dispatch => {
                let launch = machine
                    .approve_domain_launch(
                        [],
                        ContextSpec::worker(4, 4, 4, config.features),
                        Some(parent),
                        image,
                        "child",
                        &[],
                        config,
                    )
                    .map_err(anyhow::Error::msg)?;
                grants.push(Permission {
                    power: Power::CreateDomain,
                    scope: Scope::Launch(launch),
                });
                // The future domain has no ID at boot. Only the trusted lab hook below
                // can exercise scheduling; the guest ABI exposes creation alone.
                grants.push(Permission {
                    power: Power::Schedule,
                    scope: Scope::AllDomains,
                });
                Self::Dispatch {
                    launch,
                    parent,
                    child: None,
                }
            }
            SystemProfile::Lifecycle => {
                let target = machine
                    .contexts
                    .provision_domain([])
                    .map_err(|e| anyhow!("target: {e:?}"))?;
                let context = machine
                    .provision(
                        target,
                        ContextSpec::worker(4, 4, 4, 0),
                        &CHILD,
                        "run",
                        &[],
                        Config::default(),
                    )
                    .map_err(anyhow::Error::msg)?;
                for power in [Power::Terminate, Power::Release] {
                    grants.push(Permission {
                        power,
                        scope: Scope::Domain(target),
                    });
                }
                Self::Lifecycle { target, context }
            }
            SystemProfile::Domain | SystemProfile::Denied | SystemProfile::Authority => {
                let launch = machine
                    .approve_domain_launch(
                        [],
                        ContextSpec::worker(4, 4, 4, 0),
                        None,
                        &CHILD,
                        "run",
                        &[],
                        Config::default(),
                    )
                    .map_err(anyhow::Error::msg)?;
                let create = Permission {
                    power: Power::CreateDomain,
                    scope: Scope::Launch(launch),
                };
                if profile != SystemProfile::Denied {
                    grants.push(create);
                }
                let peer = if profile == SystemProfile::Authority {
                    // Local convention: (power 1, launch ID) names exactly this creation right.
                    machine
                        .define_permission(1, launch.raw(), create)
                        .map_err(|_| anyhow!("cannot register creation permission"))?;
                    let peer = machine
                        .contexts
                        .provision_domain([])
                        .map_err(|e| anyhow!("peer: {e:?}"))?;
                    machine
                        .contexts
                        .provision_authority(peer, [create], [])
                        .map_err(|e| anyhow!("peer ceiling: {e:?}"))?;
                    Some(peer)
                } else {
                    None
                };
                Self::Launch {
                    profile,
                    launch,
                    peer,
                    child: None,
                    granted: false,
                    dropped: false,
                }
            }
        };
        machine
            .contexts
            .provision_authority(worker, grants.iter().copied(), grants.iter().copied())
            .map_err(|e| anyhow!("worker authority: {e:?}"))?;
        Ok(fixture)
    }

    /// Resolve protected IDs after launch approval, never from the program's data.
    pub(super) fn bind_handles(&self, handles: &[(usize, Handle)], args: &mut [u64]) -> Result<()> {
        for &(slot, handle) in handles {
            *args
                .get_mut(slot)
                .ok_or_else(|| anyhow!("missing handle argument"))? = match (self, handle) {
                (Self::Launch { launch, .. } | Self::Dispatch { launch, .. }, Handle::Launch) => {
                    launch.raw()
                }
                (Self::Launch { peer: Some(id), .. }, Handle::Peer) => id.raw(),
                (Self::Lifecycle { target, .. }, Handle::Target) => target.raw(),
                (Self::Lifecycle { context, .. }, Handle::Context) => context.raw(),
                _ => anyhow::bail!("handle not provisioned for this exercise"),
            };
        }
        Ok(())
    }

    /// A root return must transfer to the parent named in the launch, not an unrelated worker.
    pub(super) fn is_child_exit(&self, from: ContextId, to: ContextId) -> bool {
        matches!(self, Self::Dispatch { parent, child: Some((_, root)), .. } if (*root, *parent) == (from, to))
    }

    /// Observe the committed result before a DROP or debugger edit can change it.
    pub(super) fn observe(&mut self, machine: &Machine<'_>, worker: ContextId, word: u32) {
        if let Self::Dispatch { child, parent, .. } = self {
            if worker == *parent
                && word == 0xe0300001
                && let Some([.., id, 0]) = machine.cpu(worker).map(|c| c.stack.as_slice())
                && let Some(root) = machine.created_domain_root(*id)
            {
                *child = Some((*id, root));
            }
            return;
        }
        let Self::Launch {
            child,
            granted,
            dropped,
            ..
        } = self
        else {
            return;
        };
        let Some(cpu) = machine.cpu(worker) else {
            return;
        };
        match (word, cpu.stack.as_slice()) {
            (0xe0300001, [.., id, 0]) if machine.created_domain_root(*id).is_some() => {
                *child = Some(*id)
            }
            (0xe0300002, [.., 0]) => *granted = true,
            (0xe0300003, [.., 0]) => *dropped = true,
            _ => {}
        }
    }

    /// Distinguish a terminated resident from a released context using the live context service.
    pub(super) fn snapshot(&self, machine: &Machine<'_>, worker: ContextId) -> Value {
        match self {
            Self::Dispatch {
                launch,
                parent,
                child,
            } => {
                let state = child
                    .and_then(|(_, id)| machine.contexts.state(id))
                    .map(|s| match s {
                        State::Suspended => "suspended",
                        State::Running => "running",
                        State::Terminated => "terminated",
                    });
                let result = child
                    .and_then(|(_, id)| machine.cpu(id))
                    .and_then(|cpu| cpu.result.as_ref()?.first())
                    .map(|bits| crate::program::display(Ty::I32, *bits));
                json!({"profile":SystemProfile::Dispatch, "launch":launch.raw().to_string(),
                    "domain":child.map(|(id, _)| id.to_string()), "childState":state, "childResult":result,
                    "active":if worker == *parent { "parent" } else { "child" },
                    "parentPc":machine.cpu(*parent).map(|cpu| cpu.pc)})
            }
            Self::Probe => json!({"profile": SystemProfile::Probe}),
            Self::Launch {
                profile,
                launch,
                child,
                peer,
                granted,
                dropped,
            } => json!({
                "profile":profile, "launch":launch.raw().to_string(), "domain":child.map(|id| id.to_string()),
                "peer":peer.map(|id| id.raw().to_string()), "granted":granted, "dropped":dropped
            }),
            Self::Lifecycle { target, context } => {
                let state = match machine.contexts.state(*context) {
                    Some(State::Suspended) => "suspended",
                    Some(State::Running) => "running",
                    Some(State::Terminated) => "terminated",
                    None => "released",
                };
                json!({"profile":SystemProfile::Lifecycle,"target":target.raw().to_string(),"context":context.raw().to_string(),"targetState":state})
            }
        }
    }
}
