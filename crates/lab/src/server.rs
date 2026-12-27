use anyhow::{Result, anyhow, bail, ensure};
use c1_lab::{Control, Debugger, Mode, Program, Settings, verify_configured};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Write};
use tiny_http::{Header, Method, Request, Response, Server};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Action {
    Compile {
        language: String,
        source: String,
        #[serde(default)]
        optimized: bool,
        #[serde(default)]
        entry: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        config: Settings,
    },
    Control {
        id: String,
        revision: String,
        #[serde(flatten)]
        command: Control,
    },
    Step {
        id: String,
        revision: Option<String>,
        mode: Mode,
        #[serde(default)]
        breakpoints: Vec<u64>,
    },
    Verify {
        id: String,
        revision: Option<String>,
    },
    Edit {
        #[serde(flatten)]
        access: DataAccess,
        value: String,
    },
    Inspect {
        #[serde(flatten)]
        access: DataAccess,
    },
}

#[derive(Deserialize)]
struct DataAccess {
    id: String,
    revision: String,
    target: String,
    index: usize,
    offset: usize,
}

#[derive(Debug)]
struct StaleSession;

impl std::fmt::Display for StaleSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The session changed. Compile again before continuing.")
    }
}
impl std::error::Error for StaleSession {}

#[derive(Default)]
struct Revision(u64);

impl Revision {
    /// The ID identifies a compilation; the revision distinguishes pauses within it, even after a
    /// loop returns to the same PC.
    fn check(&self, id: &str, current: &str, expected: Option<&str>) -> Result<()> {
        if id != current || expected.is_some_and(|token| token != self.0.to_string()) {
            bail!(StaleSession);
        }
        Ok(())
    }

    // Mint a new token for every successful state transition, including no-ops.
    // Check availability before invoking anything that can mutate the CPU.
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

fn header<'r>(req: &'r Request, name: &'static str) -> Option<&'r str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

/// Require loopback Host and an explicit same-origin POST, never accept forms or CORS.
fn decode(req: &mut Request, addr: &str) -> Result<Option<Action>> {
    ensure!(header(req, "Host") == Some(addr), "Invalid host");
    if req.method() == &Method::Get && req.url() == "/" {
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

fn reply(req: Request, result: Result<Option<Value>>) {
    let (status, mime, body) = match result {
        Ok(None) => match std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../web/index.html"
        )) {
            Ok(html) => (200, "text/html; charset=utf-8", html),
            Err(e) => (500, "text/plain", e.to_string()),
        },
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

/// A new successful compile replaces the only live session, including its CPU.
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
    for mut req in server.incoming_requests() {
        let action = match decode(&mut req, &addr) {
            Ok(Some(a)) => a,
            other => {
                reply(req, other.map(|_| None));
                continue;
            }
        };
        let result = match action {
            Action::Compile {
                language,
                source,
                optimized,
                entry,
                args,
                config,
            } => match config.validate().and_then(|_| {
                Program::load_for(
                    &language,
                    &source,
                    optimized,
                    &entry,
                    &args,
                    config.features,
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
        Action::Compile { .. } => unreachable!("handled before dispatch"),
    }
}
