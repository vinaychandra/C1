use anyhow::{Result, anyhow, bail, ensure};
use c1_lab::{Debugger, Mode, Program, verify};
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
    },
    Step {
        id: String,
        mode: Mode,
        #[serde(default)]
        breakpoints: Vec<u64>,
    },
    Verify {
        id: String,
    },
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
            400,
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
    let mut generation = 0u64;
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
            } => match Program::load(&language, &source, optimized, &entry, &args) {
                Ok(p) => {
                    program = p;
                    generation += 1;
                    match Debugger::new(&program) {
                        Ok(d) => {
                            let data = program.listing(&generation.to_string(), d.state());
                            debugger = Some(d);
                            Ok(data)
                        }
                        Err(e) => {
                            debugger = None;
                            Err(e)
                        }
                    }
                }
                Err(e) => Err(e),
            },
            other => dispatch(other, debugger.as_mut(), generation),
        };
        reply(req, result.map(Some));
    }
    Ok(())
}

fn dispatch(action: Action, debugger: Option<&mut Debugger<'_>>, generation: u64) -> Result<Value> {
    let Some(d) = debugger else {
        bail!("Compile a program first");
    };
    match action {
        Action::Step {
            id,
            mode,
            breakpoints,
        } if id == generation.to_string() => {
            ensure!(breakpoints.len() <= 256, "Too many breakpoints");
            d.advance(mode, &breakpoints)
        }
        Action::Verify { id } if id == generation.to_string() => Ok(verify(d.program)),
        _ => bail!("Session replaced. Compile again."),
    }
}
