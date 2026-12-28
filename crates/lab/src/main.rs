//! Run the C1 debugger from a terminal or serve its local web interface.
//!
//! With no arguments, `c1-lab` starts the loopback server. For a file, `disasm`
//! shows the generated words, `run` executes them, and `verify` compares a fresh
//! run with Node. See [`server`] for the HTTP session and request types.

mod first_boot;
mod privacy;
mod server;
use anyhow::{Context, Result, bail, ensure};
use c1_lab::{Debugger, Mode, Program, SystemProfile, Translation, verify};
use std::{env, fs, path::Path};

/// Usage text shared by help output and invalid command or file diagnostics.
const HELP: &str = "c1-lab serve [port]
c1-lab first-boot [--lifecycle [replacement.rs]]
c1-lab first-boot --ipc [normal|stale|revoke|failure [left right]]
c1-lab privacy [keep|inspect [sample]]
c1-lab run|disasm [--system domain|dispatch|denied|authority|lifecycle|probe | --link MODULE PROVIDER | --relaxed] FILE [export [args...]]
c1-lab verify FILE [export [args...]]
FILE: .rs, .wat or .wasm. Quote handles: '$launch' (domain, dispatch, denied, authority),
'$peer' (authority), '$target' and '$context' (lifecycle). Probe grants no powers.";

/// Keep file access in the CLI. No guest import or HTTP parameter can select a host path.
fn module_bytes(file: &str) -> Result<(Vec<u8>, bool)> {
    match Path::new(file).extension().and_then(|s| s.to_str()) {
        Some("wasm") => Ok((fs::read(file)?, false)),
        Some("wat") => Ok((wat::parse_str(fs::read_to_string(file)?)?, false)),
        Some("rs") => Ok((
            c1_frontend::compile(&fs::read_to_string(file)?, false)?,
            true,
        )),
        _ => bail!("{HELP}"),
    }
}

/// Select a server or file workflow and fail unsuccessful verification or bounded execution.
fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "serve".into());
    match command.as_str() {
        "privacy" => {
            let decision = match args.next().as_deref() {
                None | Some("keep") => privacy::Decision::Keep,
                Some("inspect") => privacy::Decision::Inspect,
                _ => bail!("{HELP}"),
            };
            let sample = args.next().map(|n| n.parse()).transpose()?.unwrap_or(37);
            ensure!(args.next().is_none(), "{HELP}");
            let report = privacy::record(privacy::Options { decision, sample })?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        "first-boot" => {
            let scenario = args.next();
            if scenario.as_deref() == Some("--ipc") {
                let options = first_boot::ipc::Options::parse(&args.collect::<Vec<_>>())?;
                return first_boot::run(false, None, Some(options));
            }
            ensure!(
                scenario.as_deref().is_none_or(|s| s == "--lifecycle"),
                "{HELP}"
            );
            let file = args.next();
            ensure!(args.next().is_none(), "{HELP}");
            return first_boot::run(scenario.is_some(), file, None);
        }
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
    let first = args.next().context(HELP)?;
    let (module, provider);
    let path = match first.as_str() {
        "--system" => Translation::System(match args.next().as_deref() {
            Some("domain") => SystemProfile::Domain,
            Some("dispatch") => SystemProfile::Dispatch,
            Some("denied") => SystemProfile::Denied,
            Some("authority") => SystemProfile::Authority,
            Some("lifecycle") => SystemProfile::Lifecycle,
            Some("probe") => SystemProfile::Probe,
            _ => bail!("{HELP}"),
        }),
        "--link" => {
            module = args.next().context(HELP)?;
            (provider, _) = module_bytes(&args.next().context(HELP)?)?;
            Translation::Linked {
                module: &module,
                provider: &provider,
            }
        }
        "--relaxed" => Translation::Relaxed,
        _ => Translation::Portable,
    };
    let file = if matches!(path, Translation::Portable) {
        first
    } else {
        ensure!(command != "verify", "Verify requires the portable profile");
        args.next().context(HELP)?
    };
    let entry = args.next().unwrap_or_else(|| "run".into());
    let argv = args.collect::<Vec<_>>();
    let (bytes, rust) = module_bytes(&file)?;
    let p = Program::translate(bytes, rust, &entry, &argv, c1_isa::DEFAULT_FEATURES, path)?;
    match command.as_str() {
        "verify" => {
            let result = verify(&p);
            println!("{}", result["detail"].as_str().unwrap_or_default());
            ensure!(result["status"] == "match", "Verification did not match");
        }
        "disasm" => {
            if matches!(path, Translation::Linked { .. } | Translation::Relaxed) {
                println!("Wasm offsets refer to the generated module, not the original source.");
            }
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
            let state = d.state();
            if let Some(result) = state["system"]["childResult"].as_str() {
                println!("Child returned {result} (debugger observation)");
            }
            println!("{}  ({} C1 steps)", state["results"], d.steps);
        }
    }
    Ok(())
}
