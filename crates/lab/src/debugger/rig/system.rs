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

impl SystemState {
    /// Bind only handles admitted by the preset and keep bootstrap IRQ setup separate.
    pub(super) fn prepare(
        profile: SystemProfile,
        machine: &mut Machine<'_>,
        worker: DomainId,
        bootstrap: Permission,
        handles: &[(usize, Handle)],
        args: &mut [u64],
    ) -> Result<Self> {
        let mut grants = vec![bootstrap];
        let fixture = match profile {
            SystemProfile::Probe => Self::Probe,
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
        for &(slot, handle) in handles {
            *args
                .get_mut(slot)
                .ok_or_else(|| anyhow!("missing handle argument"))? = match (&fixture, handle) {
                (Self::Launch { launch, .. }, Handle::Launch) => launch.raw(),
                (Self::Launch { peer: Some(id), .. }, Handle::Peer) => id.raw(),
                (Self::Lifecycle { target, .. }, Handle::Target) => target.raw(),
                (Self::Lifecycle { context, .. }, Handle::Context) => context.raw(),
                _ => anyhow::bail!("handle not provisioned for this exercise"),
            };
        }
        Ok(fixture)
    }

    /// Observe the committed result before a DROP or debugger edit can change it.
    pub(super) fn observe(&mut self, machine: &Machine<'_>, worker: ContextId, word: u32) {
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
    pub(super) fn snapshot(&self, machine: &Machine<'_>) -> Value {
        match self {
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
