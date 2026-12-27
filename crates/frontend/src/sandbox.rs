//! Contain the local rustc/linker process and validate its Wasm output.
//!
//! Compilation writes a wrapped snippet into a private temporary directory,
//! resolves the trusted installed toolchain, then launches it under a default-deny
//! macOS profile. Source diagnostics and output reads are bounded; CPU, file-size,
//! and wall-time limits do not provide a hard RAM quota.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use wasmparser::{Validator, WasmFeatures};

use crate::{PRELUDE_LINES, SNIPPET_FILE, source};

/// Maximum submitted source size in bytes, checked before creating work files.
const MAX_SOURCE: usize = 64 * 1024;
/// Per-file output limit in bytes, also used when reading the resulting module.
const MAX_FILE: u64 = 8 * 1024 * 1024;
/// Maximum raw stderr prefix read in bytes before filtering source diagnostics.
const MAX_DIAGNOSTIC: u64 = 16 * 1024;
/// Elapsed-time allowance for the sandboxed compiler and linker process group.
const WALL: Duration = Duration::from_secs(8);
/// CPU-time limit in seconds for each compiler or linker subprocess.
const CPU: u64 = 5;

/// Default-deny policy granting toolchain reads and private work-directory writes.
/// No network or broad home/system reads are allowed; cached Apple libraries load
/// from dyld's shared cache, and the literal root read grants no descendants.
const PROFILE: &str = r#"
(version 1)
(deny default)
(allow process-fork)
(allow process-exec (literal (param "RUSTC")) (literal (param "LINKER")))
(allow file-read* (subpath (param "SYSROOT")) (subpath (param "WORK")))
; macOS startup opens the root directory itself; no descendants are granted.
(allow file-read-data (literal "/"))
(allow file-map-executable (subpath (param "SYSROOT")))
(allow file-write* (subpath (param "WORK")))
(allow sysctl-read)
"#;

/// Compile in temporary storage and reject output outside the C1 feature profile.
/// Temporary source, runtime, diagnostics, and output are removed on return.
pub(crate) fn compile(snippet: &str, optimized: bool) -> Result<Vec<u8>> {
    ensure!(snippet.len() <= MAX_SOURCE, "Rust snippet exceeds 64 KiB");
    let work = tempfile::Builder::new().prefix("c1-rust-").tempdir()?;
    let dir = work.path().canonicalize()?;
    fs::write(dir.join(SNIPPET_FILE), source::wrap(snippet))?;
    fs::write(dir.join("__c1_runtime.rs"), source::RUNTIME)?;
    let (rustc, sysroot, linker) = toolchain()?;
    run(&dir, &rustc, &sysroot, &linker, optimized)?;
    let wasm = read_capped(&dir.join("snippet.wasm"), MAX_FILE).context("reading compiled Wasm")?;
    let profile = WasmFeatures::WASM2.difference(WasmFeatures::SIMD)
        | WasmFeatures::TAIL_CALL
        | WasmFeatures::THREADS
        | WasmFeatures::MULTI_MEMORY
        | WasmFeatures::MEMORY64;
    Validator::new_with_features(profile)
        .validate_all(&wasm)
        .context("compiled module is outside the C1 Wasm profile")?;
    Ok(wasm)
}

/// Resolve trusted rustc, sysroot, and rust-lld paths before entering the sandbox.
/// The rustup proxy receives no snippet data; a missing Wasm target is an error.
fn toolchain() -> Result<(PathBuf, PathBuf, PathBuf)> {
    let output = Command::new("rustup")
        .args(["which", "rustc"])
        .output()
        .context("locating installed rustc with rustup")?;
    ensure!(
        output.status.success(),
        "rustup could not locate an installed rustc"
    );
    let rustc = Path::new(std::str::from_utf8(&output.stdout)?.trim()).canonicalize()?;
    let sysroot = rustc
        .parent()
        .and_then(Path::parent)
        .context("invalid rustup layout")?
        .to_owned();
    let host = format!("{}-apple-darwin", std::env::consts::ARCH);
    let linker = sysroot
        .join("lib/rustlib")
        .join(host)
        .join("bin/rust-lld")
        .canonicalize()?;
    ensure!(
        linker.starts_with(&sysroot),
        "rust-lld is outside the installed sysroot"
    );
    ensure!(
        sysroot
            .join("lib/rustlib/wasm32-unknown-unknown/lib")
            .is_dir(),
        "install the Wasm standard library with `rustup target add wasm32-unknown-unknown`"
    );
    Ok((rustc, sysroot, linker))
}

/// Run rustc with line tables, a cleared environment, and bounded resources.
/// A timeout or wait error kills the process group; compiler failures expose only
/// filtered snippet diagnostics, not the full linker command or stderr log.
fn run(dir: &Path, rustc: &Path, sysroot: &Path, linker: &Path, optimized: bool) -> Result<()> {
    let diagnostics = dir.join("diagnostics");
    let error_log = File::create_new(&diagnostics)?;
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .env_clear()
        .env("TMPDIR", ".")
        .env("LC_ALL", "C")
        .current_dir(dir)
        .args(["-p", PROFILE]);
    for (key, path) in [
        ("WORK", dir),
        ("RUSTC", rustc),
        ("SYSROOT", sysroot),
        ("LINKER", linker),
    ] {
        let mut param = std::ffi::OsString::from(key);
        param.push("=");
        param.push(path);
        command.arg("-D").arg(param);
    }
    command
        .arg(rustc)
        .arg("--sysroot")
        .arg(sysroot)
        .arg("-C")
        .arg(format!("linker={}", linker.display()))
        .arg(format!("--remap-path-prefix={}=/c1", dir.display()))
        .arg(format!(
            "--remap-path-prefix={}=/rust-toolchain",
            sysroot.display()
        ))
        .args([
            "--target=wasm32-unknown-unknown",
            "--crate-type=cdylib",
            "--edition=2024",
            "--error-format=short",
            "--color=never",
            "--crate-name=snippet",
            "-Cpanic=abort",
            "-Ccodegen-units=1",
            "-Cdebuginfo=line-tables-only",
            "-Ctarget-cpu=mvp",
            "-Cno-vectorize-loops",
            "-Cno-vectorize-slp",
            "-Clink-arg=--stack-first",
            "-Clink-arg=-zstack-size=16384",
            if optimized {
                "-Copt-level=2"
            } else {
                "-Copt-level=0"
            },
            "-o",
            "snippet.wasm",
            SNIPPET_FILE,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(error_log)
        .process_group(0);
    // Only async-signal-safe syscalls here, before exec in the forked child.
    unsafe {
        command.pre_exec(|| {
            limit(libc::RLIMIT_CPU, CPU)?;
            limit(libc::RLIMIT_FSIZE, MAX_FILE)?;
            limit(libc::RLIMIT_CORE, 0)?;
            Ok(())
        });
    }
    let mut child = command.spawn().context("starting macOS compile sandbox")?;
    let deadline = Instant::now() + WALL;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let bytes = read_prefix(&diagnostics, MAX_DIAGNOSTIC)?;
                let diagnostics = snippet_diagnostics(&bytes);
                if diagnostics.is_empty() {
                    bail!("Rust compiler or sandbox failed ({status}) without a source diagnostic");
                }
                bail!("Rust compilation failed ({status}):\n{diagnostics}");
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            result => {
                // Kill/reap both compiler and linker, not just their leader.
                unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
                let _ = child.wait();
                result.context("waiting for sandboxed rustc")?;
                bail!(
                    "Rust compilation timed out after {} seconds",
                    WALL.as_secs()
                );
            }
        }
    }
}

/// Keep only snippet-prefixed diagnostics and restore submitted line numbers.
/// Other stderr lines may contain host paths or internal linker commands.
fn snippet_diagnostics(bytes: &[u8]) -> String {
    let log = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    for diagnostic in log.lines() {
        let Some((line, rest)) = diagnostic
            .strip_prefix("snippet.rs:")
            .or_else(|| diagnostic.strip_prefix("/c1/snippet.rs:"))
            .and_then(|s| s.split_once(':'))
        else {
            continue;
        };
        let Ok(line) = line.parse::<u32>() else {
            continue;
        };
        let Some(line) = line.checked_sub(PRELUDE_LINES).filter(|&line| line > 0) else {
            continue;
        };
        use std::fmt::Write;
        let _ = writeln!(out, "{SNIPPET_FILE}:{line}:{rest}");
    }
    out
}

/// Set identical soft and hard process limits using an async-signal-safe syscall.
/// `max` uses the resource's native units; syscall failures abort child setup.
fn limit(resource: libc::c_int, max: u64) -> io::Result<()> {
    let limit = libc::rlimit {
        rlim_cur: max,
        rlim_max: max,
    };
    if unsafe { libc::setrlimit(resource, &limit) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Read at most `max` bytes, allowing diagnostic logs to be truncated safely.
fn read_prefix(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(max).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Read an entire output file or reject it if it exceeds `max` bytes.
/// One extra byte distinguishes an exact-limit file from truncated output.
fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>> {
    let bytes = read_prefix(path, max + 1)?;
    ensure!(
        bytes.len() as u64 <= max,
        "compiled Wasm exceeds the output limit"
    );
    Ok(bytes)
}
