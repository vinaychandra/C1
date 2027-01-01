//! Loopback-only transport for the program editor and an independent system board.
//!
//! `serve` decodes guarded JSON requests, compiles a replacement session or
//! dispatches an action against the current one, then replies with fresh state.
//! Compilation IDs distinguish sessions; monotonic revisions distinguish pauses
//! even when execution returns to the same PC. Stale requests receive HTTP 409.

use crate::first_boot::{Images, Monitor};
use anyhow::{Context, Result, anyhow, bail, ensure};
use c1_lab::{Control, Debugger, Mode, Program, Settings, SystemProfile, verify_configured};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Write};
use tiny_http::{Header, Method, Request, Response, Server};

/// The original two-worker example remains the default for existing clients.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Scenario {
    Lifecycle,
    Ipc,
    Apps,
}

/// Reject mismatched inputs before replacing a paused board.
fn boot_images(
    scenario: Option<Scenario>,
    ipc: Option<crate::first_boot::ipc::Options>,
    apps: Option<crate::first_boot::apps::Options>,
) -> Result<Images> {
    if matches!(scenario, Some(Scenario::Apps)) {
        ensure!(ipc.is_none(), "Choose one board configuration");
        return apps.context("Provide apps settings")?.build();
    }
    ensure!(apps.is_none(), "App settings require the apps scenario");
    match (scenario, ipc) {
        (Some(Scenario::Ipc), options) => {
            Images::build_board(false, Some(options.unwrap_or_default()))
        }
        (_, Some(_)) => bail!("IPC settings require the ipc scenario"),
        (scenario, None) => Images::for_scenario(scenario.is_some()),
    }
}

/// Tagged JSON protocol for compilation, execution, comparison, and data access.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Action {
    /// Run a self-contained experiment, never an operation on a paused session.
    Privacy { options: crate::privacy::Options },
    /// Start an OS without replacing the editor's live CPU.
    Boot {
        scenario: Option<Scenario>,
        ipc: Option<crate::first_boot::ipc::Options>,
        apps: Option<crate::first_boot::apps::Options>,
    },
    /// Re-run captured modules independently of the system board.
    AppCompare { id: String, revision: String },
    /// Return editable starter text without changing either running session.
    AppExamples,
    /// Admit a single import-free program, only at the board's input boundary.
    BootLoad {
        id: String,
        revision: String,
        source: String,
    },
    /// Only the exact pause in the system debugger can be advanced.
    BootStep {
        id: String,
        revision: String,
        #[serde(flatten)]
        command: crate::first_boot::Command,
    },
    /// Read the checked signatures without replacing or stepping the session.
    Imports,
    /// Loading errors keep the old session. If the new program loads but machine setup fails,
    /// the server clears the session.
    Compile {
        /// Frontend selector: `rust`, `wat`, or hexadecimal `wasm`.
        language: String,
        /// Source text or hexadecimal module bytes, subject to the request-size limit.
        source: String,
        /// Whether the Rust frontend should optimize its generated Wasm.
        #[serde(default)]
        optimized: bool,
        /// Export to invoke; an empty name selects `run`.
        #[serde(default)]
        entry: String,
        /// Typed argument strings parsed using the selected export's signature.
        #[serde(default)]
        args: Vec<String>,
        /// Optional local exercise; never take an opcode or an authority list from guest code.
        system: Option<SystemProfile>,
        /// CPU features, resource limits, and timer cadence for the new session.
        #[serde(default)]
        config: Settings,
    },
    /// Apply a host control to an exactly identified pause.
    Control {
        /// Compilation identity returned by the server.
        id: String,
        /// Required current pause token, encoded as a decimal string.
        revision: String,
        /// Flattened host command such as interrupt injection or deterministic step-back.
        #[serde(flatten)]
        command: Control,
    },
    /// Advance or reset the current debugger with a bounded execution budget.
    Step {
        /// Compilation identity to guard against another tab replacing the session.
        id: String,
        /// Optional pause token retained for compatibility with older step clients.
        revision: Option<String>,
        /// Granularity and call traversal policy, or reset/run command.
        mode: Mode,
        /// Worker byte PCs at which to stop; at most 256 are accepted.
        #[serde(default)]
        breakpoints: Vec<u64>,
    },
    /// Compare fresh engine instances only if the session has not been edited.
    Verify {
        /// Compilation identity whose original module should be compared.
        id: String,
        /// Optional pause token; comparison does not advance the live session.
        revision: Option<String>,
    },
    /// Modify existing worker data without executing an instruction.
    Edit {
        /// Exact session, pause, and location to change.
        #[serde(flatten)]
        access: DataAccess,
        /// Raw integer slot text or hexadecimal byte pairs, depending on the target.
        value: String,
    },
    /// Read a bounded window of worker data without changing its revision.
    Inspect {
        /// Exact session, pause, and starting data location to inspect.
        #[serde(flatten)]
        access: DataAccess,
    },
}

/// Shared location and freshness guard for data reads and writes.
#[derive(Deserialize)]
struct DataAccess {
    /// Identity of the compilation that owns the requested data.
    id: String,
    /// Required pause token; a matching PC alone is insufficient.
    revision: String,
    /// Data pane selector: `stack`, `global`, or `memory`.
    target: String,
    /// Absolute slot index for stack/globals, or memory-bank index for memory.
    index: usize,
    /// Byte offset for memory; must be zero for slot-based targets.
    offset: usize,
}

/// Distinct error marker used to turn missing or stale sessions into HTTP conflicts.
#[derive(Debug)]
struct StaleSession;

impl std::fmt::Display for StaleSession {
    /// Explain how a client can obtain a fresh session after a conflict.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The session changed. Compile again before continuing.")
    }
}
impl std::error::Error for StaleSession {}

/// Monotonic pause counter shared across compilations within one server process.
#[derive(Default)]
struct Revision(/** Last successfully issued pause counter. */ u64);

impl Revision {
    /// The ID identifies a compilation; the revision distinguishes pauses within it, even after a
    /// loop returns to the same PC.
    fn check(&self, id: &str, current: &str, expected: Option<&str>) -> Result<()> {
        if id != current || expected.is_some_and(|token| token != self.0.to_string()) {
            bail!(StaleSession);
        }
        Ok(())
    }

    /// Mint a token for every successful transition, including no-ops.
    /// Check counter capacity before invoking an update that can mutate the CPU.
    fn change(&mut self, update: impl FnOnce() -> Result<Value>) -> Result<Value> {
        let next = self
            .0
            .checked_add(1)
            .ok_or_else(|| anyhow!("Revision limit reached"))?;
        let mut state = update()?;
        self.0 = next;
        state["revision"] = json!(next.to_string());
        Ok(state)
    }
}

/// Read the first matching HTTP header using case-insensitive field-name comparison.
fn header<'r>(req: &'r Request, name: &'static str) -> Option<&'r str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

/// Require the bound loopback Host and guarded JSON POSTs, rejecting a mismatched Origin.
/// Only embedded pages accept GET; API bodies are capped at two million bytes.
fn decode(req: &mut Request, addr: &str) -> Result<Option<Action>> {
    ensure!(header(req, "Host") == Some(addr), "Invalid host");
    if req.method() == &Method::Get && matches!(req.url(), "/" | "/boot" | "/privacy") {
        return Ok(None);
    }
    ensure!(
        req.method() == &Method::Post && req.url() == "/api",
        "Expected POST /api"
    );
    ensure!(
        header(req, "Origin").is_none_or(|v| v == format!("http://{addr}")),
        "Invalid origin"
    );
    ensure!(
        header(req, "X-C1") == Some("1")
            && header(req, "Content-Type").and_then(|s| s.split(';').next())
                == Some("application/json"),
        "Expected JSON with X-C1: 1"
    );
    let mut bytes = Vec::new();
    req.as_reader().take(2_000_001).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 2_000_000, "Request too large");
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// Send the workbench page, JSON result, or typed error with no-cache and browser safety headers.
fn reply(req: Request, result: Result<Option<Value>>) {
    let (status, mime, body) = match result {
        // Ship the UI and translator together so old servers cannot serve newer controls.
        Ok(None) => (
            200,
            "text/html; charset=utf-8",
            match req.url() {
                "/boot" => include_str!("../../../web/boot.html"),
                "/privacy" => include_str!("../../../web/privacy.html"),
                _ => include_str!("../../../web/index.html"),
            }
            .to_owned(),
        ),
        Ok(Some(value)) => (200, "application/json", value.to_string()),
        Err(e) => (
            if e.is::<StaleSession>() { 409 } else { 400 },
            "application/json",
            json!({"error":format!("{e:#}")}).to_string(),
        ),
    };
    let mut response = Response::from_string(body).with_status_code(status);
    for (key, value) in [
        ("Content-Type", mime),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        (
            "Content-Security-Policy",
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; frame-ancestors 'none'; base-uri 'none'",
        ),
    ] {
        response = response.with_header(Header::from_bytes(key, value).unwrap());
    }
    let _ = req.respond(response);
}

/// Attach the disassembler's own help to the signatures accepted by the translator.
fn import_catalog() -> Value {
    let types = |slots: &[c1_isa::Ty]| {
        slots
            .iter()
            .map(|ty| format!("{ty:?}").to_lowercase())
            .collect::<Vec<_>>()
            .join(" ")
    };
    Value::Array(
        c1_translate::SYSTEM_IMPORTS
            .iter()
            .map(|abi| {
                let text = c1_isa::disassemble(abi.word, 0, &Default::default());
                json!({"name":abi.name, "word":format!("{:08X}", abi.word), "text":text,
            "params":types(abi.params), "results":types(abi.results),
            "help":c1_lab::instruction_help::explain(true, &text)})
            })
            .collect(),
    )
}

/// Compiles and board launches each replace only their own kind of session.
pub fn serve(port: u16) -> Result<()> {
    let server = Server::http((std::net::Ipv4Addr::LOCALHOST, port)).map_err(|e| anyhow!("{e}"))?;
    let addr = server.server_addr().to_string();
    println!("http://{addr}");
    std::io::stdout().flush()?;
    let mut program;
    let mut debugger: Option<Debugger<'_>> = None;
    // An old tab can reconnect to the same port after a restart.
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|e| anyhow!("cannot initialize session: {e}"))?;
    let server_id = u128::from_le_bytes(nonce);
    let mut current_id = String::new();
    let mut revision = Revision::default();
    let mut images;
    let mut boot_revision = Revision::default();
    let mut boot: Option<(String, Monitor<'_>)> = None;
    for mut req in server.incoming_requests() {
        let action = match decode(&mut req, &addr) {
            Ok(Some(a)) => a,
            other => {
                reply(req, other.map(|_| None));
                continue;
            }
        };
        let result = match action {
            Action::Privacy { options } => crate::privacy::record(options)
                .map_err(|_| anyhow!("Privacy check failed; run c1-lab privacy for details")),
            Action::AppCompare {
                id,
                revision: expected,
            } => (|| {
                let (current, monitor) = boot.as_ref().ok_or(StaleSession)?;
                boot_revision.check(&id, current, Some(&expected))?;
                monitor.compare_apps()
            })(),
            Action::Boot {
                scenario,
                ipc,
                apps,
            } => match boot_images(scenario, ipc, apps) {
                Err(error) => Err(error),
                Ok(fresh) => {
                    // Never retain an earlier board’s admitted source in a new session.
                    boot = None;
                    images = fresh;
                    Monitor::new(&images).and_then(|monitor| {
                        let state = boot_revision.change(|| Ok(monitor.state()))?;
                        let id = format!("{server_id:032x}-boot-{}", boot_revision.0);
                        let reply = monitor.listing(&id, state);
                        boot = Some((id, monitor));
                        Ok(reply)
                    })
                }
            },
            Action::BootLoad {
                id,
                revision: expected,
                source,
            } => (|| {
                let (current, monitor) = boot.as_mut().ok_or(StaleSession)?;
                boot_revision.check(&id, current, Some(&expected))?;
                let state = boot_revision.change(|| {
                    monitor.load(&source)?;
                    Ok(monitor.state())
                })?;
                Ok(monitor.listing(&id, state))
            })(),
            Action::Imports => Ok(import_catalog()),
            Action::AppExamples => Ok(crate::first_boot::apps::examples()),
            Action::BootStep {
                id,
                revision: expected,
                command,
            } => (|| {
                let (current, monitor) = boot.as_mut().ok_or(StaleSession)?;
                boot_revision.check(&id, current, Some(&expected))?;
                boot_revision.change(|| monitor.advance(command))
            })(),
            Action::Compile {
                language,
                source,
                optimized,
                entry,
                args,
                system,
                config,
            } => match config.validate().and_then(|_| {
                Program::load_profile(
                    &language,
                    &source,
                    optimized,
                    &entry,
                    &args,
                    config.features,
                    system,
                )
            }) {
                Ok(p) => {
                    program = p;
                    match Debugger::configured(&program, config) {
                        Ok(d) => {
                            let data = revision.change(|| Ok(d.state())).map(|state| {
                                current_id = format!("{server_id:032x}-{}", revision.0);
                                program.listing(&current_id, state)
                            });
                            debugger = Some(d);
                            data
                        }
                        Err(e) => {
                            debugger = None;
                            Err(e)
                        }
                    }
                }
                Err(e) => Err(e),
            },
            other => dispatch(other, debugger.as_mut(), &current_id, &mut revision),
        };
        reply(req, result.map(Some));
    }
    Ok(())
}

/// Enforce session freshness before executing non-compile actions against the live debugger.
fn dispatch(
    action: Action,
    debugger: Option<&mut Debugger<'_>>,
    current_id: &str,
    revision: &mut Revision,
) -> Result<Value> {
    let Some(d) = debugger else {
        bail!(StaleSession);
    };
    match action {
        Action::Step {
            id,
            revision: expected,
            mode,
            breakpoints,
        } => {
            revision.check(&id, current_id, expected.as_deref())?;
            ensure!(breakpoints.len() <= 256, "Too many breakpoints");
            revision.change(|| d.advance(mode, &breakpoints))
        }
        Action::Verify {
            id,
            revision: expected,
        } => {
            revision.check(&id, current_id, expected.as_deref())?;
            ensure!(!d.edited(), "Cannot verify edited session; reset first");
            Ok(verify_configured(d.program, d.settings()))
        }
        Action::Control {
            id,
            revision: expected,
            command,
        } => {
            revision.check(&id, current_id, Some(&expected))?;
            revision.change(|| d.control(command))
        }
        Action::Edit { access, value } => {
            revision.check(&access.id, current_id, Some(&access.revision))?;
            revision.change(|| {
                d.edit(&access.target, access.index, access.offset, &value)?;
                Ok(d.state())
            })
        }
        Action::Inspect { access } => {
            revision.check(&access.id, current_id, Some(&access.revision))?;
            let values = d.inspect(&access.target, access.index, access.offset)?;
            Ok(json!({"values": values}))
        }
        Action::BootStep { .. }
        | Action::AppCompare { .. }
        | Action::AppExamples
        | Action::Privacy { .. }
        | Action::Boot { .. }
        | Action::BootLoad { .. }
        | Action::Imports
        | Action::Compile { .. } => {
            unreachable!("handled before dispatch")
        }
    }
}
