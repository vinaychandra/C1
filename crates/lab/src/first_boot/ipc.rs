//! A single in-flight service call on three dedicated pages. No host copying or guest callbacks.
use super::*;
use c1_platform::ownership::{self, AddressWidth::I32, BindingId, Rights, Width};
use serde::{Deserialize, Serialize};

/// Only the second call changes behavior; the first establishes a valid previous reply.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    #[default]
    Normal,
    Stale,
    Revoke,
    Failure,
}

/// Arguments for the bundled programs, not authority or a host-computed result.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    pub left: u32,
    pub right: u32,
    pub mode: Mode,
}

impl Default for Options {
    /// A second request increments the first operand, so the two answers are easy to distinguish.
    fn default() -> Self {
        Self {
            left: 6,
            right: 7,
            mode: Mode::Normal,
        }
    }
}

impl Options {
    /// Keep browser and CLI exercise names and limits identical.
    pub(crate) fn parse(args: &[String]) -> Result<Self> {
        let mut config = Self::default();
        if let Some(mode) = args.first() {
            config.mode = serde_json::from_value(json!(mode))?;
        }
        match args {
            [] | [_] => (),
            [_, x, y] => {
                config.left = x.parse()?;
                config.right = y.parse()?;
            }
            _ => bail!("Use --ipc [normal|stale|revoke|failure [left right]]"),
        }
        Ok(config)
    }
}

/// Verify both the memory extent and the actual linker address before granting a whole page.
fn endpoint(source: &str, imports: &[&str]) -> Result<Code> {
    let code = Code::compile(source, imports)?;
    ensure!(
        matches!(code.image.memories.as_slice(),[m] if m.min==4 && !m.wide && !m.shared && m.data.is_empty()),
        "Expected a private stack page followed by three zeroed IPC pages"
    );
    let mut cpu = c1_cpu::Cpu::with_config(&code.image, "layout", &[], board_config())
        .map_err(anyhow::Error::msg)?;
    for _ in 0..32 {
        if cpu.result.is_some() {
            break;
        }
        cpu.step().map_err(|fault| anyhow!("IPC layout: {fault}"))?;
    }
    ensure!(
        cpu.result.as_deref() == Some(&[65536][..]),
        "IPC buffer must start at page one"
    );
    Ok(code)
}

/// Build separate, least-privilege images. Neither endpoint can dispatch another context.
pub(super) fn programs() -> Result<(Code, Code, Code)> {
    let scheduler = Code::compile(
        include_str!("../../../../os/ipc/scheduler.rs"),
        &[
            "context_switch",
            "context_release",
            "domain_retire",
            "device_write32",
            "device_write64",
        ],
    )?;
    let client = endpoint(
        include_str!("../../../../os/ipc/client.rs"),
        &["context_yield", "grant_issue_handle", "grant_revoke"],
    )?;
    let service = endpoint(
        include_str!("../../../../os/ipc/service.rs"),
        &["context_yield", "window_map", "window_release"],
    )?;
    Ok((scheduler, client, service))
}

/// Boot mounts a private stack page and the read-only directory, never a request or reply.
pub(super) fn provision<'a>(
    m: &mut Machine<'a>,
    a: DomainId,
    b: DomainId,
    client: &'a Code,
    service: &'a Code,
    options: Options,
) -> Result<([ContextId; 2], Trace)> {
    let owner = m.memory_domain(a).map_err(anyhow::Error::msg)?;
    let peer = m.memory_domain(b).map_err(anyhow::Error::msg)?;
    let fail = |_| anyhow!("IPC provisioning refused");
    m.allow_grants(a, b, Rights::RW).map_err(fail)?;
    let o = m.ownership_mut();
    let pages = o.create_memory(owner, I32, 4, 4, false).map_err(fail)?;
    let outgoing = o.bind_memory(owner, pages, Rights::RW).map_err(fail)?;
    let private = o.create_memory(peer, I32, 1, 1, false).map_err(fail)?;
    let inbox = o.create_window(peer, I32, 4).map_err(fail)?;
    let local = o
        .issue(peer, private, 0, 1, peer, Rights::RW)
        .map_err(fail)?;
    o.map_window(peer, inbox, 0, local, 0, 1, Rights::RW)
        .map_err(fail)?;
    let control = o
        .issue(owner, pages, 1, 1, peer, Rights::READ)
        .map_err(fail)?;
    o.map_window(peer, inbox, 1, control, 1, 1, Rights::READ)
        .map_err(fail)?;
    let incoming = o.bind_window(peer, inbox, Rights::RW).map_err(fail)?;
    let mode = options.mode as u64;
    let first = m
        .provision_mapped(
            a,
            ContextSpec::worker(1, 1, 1, 0),
            &client.image,
            "run",
            &[
                pages.raw(),
                b.raw(),
                options.left.into(),
                options.right.into(),
                mode,
            ],
            board_config(),
            &[outgoing],
        )
        .map_err(anyhow::Error::msg)?;
    let second = m
        .provision_mapped(
            b,
            ContextSpec::worker(2, 2, 2, 0),
            &service.image,
            "run",
            &[inbox.raw(), mode],
            board_config(),
            &[incoming],
        )
        .map_err(anyhow::Error::msg)?;
    Ok((
        [first, second],
        Trace {
            owner,
            outgoing,
            service_domain: b.raw(),
            mappings: [None; 2],
            options,
            view: View {
                status: "Ready to send",
                ..View::default()
            },
            grants: [None; 2],
        },
    ))
}

/// These values are observations of committed native operations, never protocol inputs.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct View {
    fault: Option<&'static str>,
    request: u64,
    reply: Option<u32>,
    reply_id: Option<u32>,
    accepted: Vec<u32>,
    early: u64,
    stale: u32,
    revoked: u32,
    status: &'static str,
}

/// Keep the host-side trace separate from the service's and scheduler's memory bindings.
pub(super) struct Trace {
    service_domain: u64,
    mappings: [Option<u64>; 2],
    owner: ownership::DomainId,
    outgoing: BindingId,
    options: Options,
    view: View,
    grants: [Option<u64>; 2],
}

type Note = (&'static str, String);

impl Trace {
    /// An error uses the high word; all 32-bit values including zero remain valid products.
    pub(super) fn outcome(result: u64) -> Option<&'static str> {
        match result >> 32 {
            1 => Some("Cancelled"),
            2 => Some("Timed out"),
            _ => None,
        }
    }

    /// Report both grant lifetimes, even between the two revocations.
    pub(super) fn state(&self) -> Value {
        let mut state = json!(self.view);
        state["mode"] = json!(self.options.mode);
        state["left"] = json!(self.options.left);
        state["right"] = json!(self.options.right);
        state["requestAccess"] = json!(self.grants[0].is_some());
        state["replyAccess"] = json!(self.grants[1].is_some());
        state["requestMapped"] = json!(self.mappings[0].is_some());
        state["replyMapped"] = json!(self.mappings[1].is_some());
        state
    }

    /// Match IDs from successful checked instructions rather than assuming issue order.
    pub(super) fn observe(
        &mut self,
        m: &mut Machine<'_>,
        who: ContextId,
        word: u32,
        operand: Option<u64>,
        step: &Step,
    ) -> Option<Note> {
        if let Step::Fault { fault, .. } = step {
            self.view.fault = Some(match fault.cause {
                0x24 => "Late reply store blocked",
                _ => "Service trapped",
            });
        }
        if !matches!(step, Step::Instruction { .. }) {
            return None;
        }
        if word == 0xe0300004
            && operand == Some(self.service_domain)
            && m.cpu(who)?.stack.last() == Some(&0)
        {
            self.mappings = [None; 2];
        }
        if matches!(word, 0xe0300040..=0xe0300044) {
            let stack = &m.cpu(who)?.stack;
            if stack.last() != Some(&0) {
                return Some(("refused", "IPC request refused".into()));
            }
            let page = |i| if i == 0 { "request" } else { "reply" };
            if word == 0xe0300040 {
                let i = usize::from(operand? == 2);
                let grant = stack[stack.len() - 2];
                self.grants[i] = Some(grant);
                return Some((
                    "grant",
                    format!(
                        "A granted {} #{} · {} only",
                        page(i),
                        grant,
                        if i == 0 { "read" } else { "write" }
                    ),
                ));
            }
            if word == 0xe0300042 {
                let i = usize::from(operand? == 2);
                self.mappings[i] = self.grants[i];
                return Some(("map", format!("B mapped {}", page(i))));
            }
            if word == 0xe0300043 {
                let i = self.mappings.iter().position(|g| *g == operand)?;
                self.mappings[i] = None;
                return Some((
                    "unmap",
                    format!("B released window slot for grant #{}", operand?),
                ));
            }
            if word == 0xe0300044 {
                let i = self.grants.iter().position(|g| *g == operand)?;
                self.grants[i] = None;
                self.view.revoked += 1;
                return Some(("revoke", format!("A revoked {} #{}", page(i), operand?)));
            }
        }
        // Inspect committed stores through A's authoritative binding, not the serviced CPU's return.
        // The compiler can select inline or record-based addressing for an i64.store.
        if !matches!(word >> 24, 0x4f | 0x6f) {
            return None;
        }
        self.inspect_store(m.ownership_mut())
    }

    /// Only read guest-published protocol words. In particular, never compute a product here.
    fn inspect_store(&mut self, o: &ownership::Ownership) -> Option<Note> {
        let load = |addr| {
            o.load(self.owner, self.outgoing, addr, 0, Width::B8, false)
                .ok()
        };
        let v = &mut self.view;
        let serial = load(65536)?;
        if serial != v.request {
            v.request = serial;
            v.status = "Waiting for service";
            let pair = load(2 * 65536)?;
            return Some((
                "request",
                format!(
                    "A published request {serial}: {} × {}",
                    pair as u32,
                    pair >> 32
                ),
            ));
        }
        let message = load(3 * 65536)?;
        if message == 0 {
            v.reply_id = None;
            v.reply = None;
        } else if v.reply_id != Some((message >> 32) as u32) {
            v.reply_id = Some((message >> 32) as u32);
            v.reply = Some(message as u32);
            v.status = "Reply posted · not yet accepted";
            return Some((
                "reply",
                format!("B posted reply {}: {}", message >> 32, message as u32),
            ));
        }
        let early = load(65536 + 40)?;
        if early != v.early {
            v.early = early;
            return Some(("early", "A woke early · no reply, checking again".into()));
        }
        if load(65536 + 24)? != 0 && v.stale == 0 {
            v.stale += 1;
            v.status = "Stale reply rejected";
            return Some(("stale", "A rejected stale reply 1 · waiting for 2".into()));
        }
        let accepted = load(65536 + 48)?;
        if accepted >> 32 > v.accepted.len() as u64 {
            v.accepted.push(accepted as u32);
            v.status = "Reply accepted";
            return Some((
                "accept",
                format!("A accepted reply {}: {}", accepted >> 32, accepted as u32),
            ));
        }
        let outcome = load(65536 + 56)?;
        if outcome != 0 && !matches!(v.status, "Cancelled" | "Timed out") {
            v.status = if outcome == 1 {
                "Cancelled"
            } else {
                "Timed out"
            };
            return Some(("cancel", format!("A: {} · no answer accepted", v.status)));
        }
        None
    }
}
