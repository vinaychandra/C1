use crate::{Debugger, Mode, Program, program::hex};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{Read, Seek};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Compare fresh instances, never mutate the user's debugger session.
pub fn verify(program: &Program) -> Value {
    compare(program).unwrap_or_else(|e| json!({"status":"unavailable","detail":format!("{e:#}")}))
}

fn compare(p: &Program) -> Result<Value> {
    let mut native = Debugger::new(p)?;
    native.execute(Mode::Run, &[], 2_000_000);
    ensure!(native.finished(), "C1 instruction budget exhausted");
    let actual = if let Some(f) = native.fault {
        json!({"trap":f.cause})
    } else {
        json!({"values":native.cpu.result.unwrap().iter().map(u64::to_string).collect::<Vec<_>>()})
    };
    let sig = p.signature();
    let payload = json!({"wasm":hex(&p.bytes), "entry":p.entry,"params":sig.params,"results":sig.results,"args":p.args.iter().map(u64::to_string).collect::<Vec<_>>()});
    let expected = node(&payload)?;
    if let Some(e) = expected.get("error") {
        bail!("WebAssembly reference: {e}");
    }
    let (status, detail) = if actual == expected {
        ("match", format!("C1 and Node WebAssembly agree: {actual}"))
    } else {
        (
            "mismatch",
            format!("C1: {actual} · Node WebAssembly: {expected}"),
        )
    };
    Ok(json!({"status":status,"detail":detail}))
}

/// A separate process and deadline keep a non-terminating oracle interruptible.
fn node(payload: &Value) -> Result<Value> {
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(&mut input, payload)?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new("node")
        .env_remove("NODE_OPTIONS")
        .arg("--max-old-space-size=128")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/src/oracle.mjs"))
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()
        .context("Starting Node.js")?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "Node reference exited with {status}");
            break;
        }
        if start.elapsed() >= Duration::from_secs(3) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Node reference timed out");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    output.rewind()?;
    Ok(serde_json::from_reader(output.take(1 << 20))?)
}
