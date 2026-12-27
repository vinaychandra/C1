//! Run the C1 debugger from a terminal or serve its local web interface.
//!
//! With no arguments, `c1-lab` starts the loopback server. For a file, `disasm`
//! shows the generated words, `run` executes them, and `verify` compares a fresh
//! run with Node. See [`server`] for the HTTP session and request types.

mod server;
use anyhow::{Context, Result, bail, ensure};
use c1_lab::{Debugger, Mode, Program, verify};
use std::{env, fs, path::Path};

/// Usage text shared by help output and invalid command or file diagnostics.
const HELP: &str =
    "c1-lab serve [port]\nc1-lab run|verify|disasm FILE.rs|FILE.wat|FILE.wasm [export [args...]]";

/// Select a server or file workflow and fail unsuccessful verification or bounded execution.
fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "serve".into());
    match command.as_str() {
        "serve" => {
            return server::serve(args.next().map(|p| p.parse()).transpose()?.unwrap_or(7321));
        }
        "--help" | "-h" => {
            println!("{HELP}");
            return Ok(());
        }
        "run" | "verify" | "disasm" => (),
        _ => bail!("{HELP}"),
    }
    let file = args.next().context(HELP)?;
    let entry = args.next().unwrap_or_else(|| "run".into());
    let argv = args.collect::<Vec<_>>();
    let p = match Path::new(&file).extension().and_then(|s| s.to_str()) {
        Some("wasm") => Program::from_bytes(fs::read(&file)?, false, &entry, &argv)?,
        Some(ext @ ("rs" | "wat")) => Program::load(
            if ext == "rs" { "rust" } else { "wat" },
            &fs::read_to_string(&file)?,
            false,
            &entry,
            &argv,
        )?,
        _ => bail!("{HELP}"),
    };
    match command.as_str() {
        "verify" => {
            let result = verify(&p);
            println!("{}", result["detail"].as_str().unwrap_or_default());
            ensure!(result["status"] == "match", "Verification did not match");
        }
        "disasm" => {
            for (i, &word) in p.image.words.iter().enumerate() {
                let pc = i as u64 * 4;
                let op = p.image.origins[i]
                    .map(|o| {
                        format!(
                            "{:06x}  {:24}  L{}",
                            p.image.wasm[o].offset, p.image.wasm[o].text, p.lines[o]
                        )
                    })
                    .unwrap_or_default();
                println!(
                    "{pc:08x}  {word:08X}  {:36}  {op}",
                    c1_isa::disassemble(word, pc, &p.image.records)
                );
            }
        }
        _ => {
            let mut d = Debugger::new(&p)?;
            d.execute(Mode::Run, &[], 10_000_000);
            if let Some(error) = &d.error {
                bail!("{error}")
            }
            if let Some(fault) = d.fault {
                bail!("{fault}")
            }
            ensure!(d.finished(), "instruction budget exhausted");
            println!("{}  ({} C1 steps)", d.state()["results"], d.steps);
        }
    }
    Ok(())
}
