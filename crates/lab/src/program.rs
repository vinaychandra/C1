//! Load frontend inputs into a native image while retaining Wasm for comparison.
//!
//! [`Program::load_for`] chooses the frontend and translation feature set.
//! [`Program::listing`] joins native byte PCs to Wasm operations and optional Rust
//! source lines, including Wasm operations that emit no native word.

use crate::instruction_help::{Help, explain};
use anyhow::{Context, Result, anyhow, bail, ensure};
use c1_isa::{Image, Signature, Ty};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write;

/// A lab exercise, not permission for a guest to name arbitrary system operations.
/// Each profile pairs an import list with a separate trusted machine setup.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SystemProfile {
    /// Allow one approved launch of the lab's fixed child worker.
    Domain,
    /// Schedule the new domain's exported `child` in an independent instance.
    Dispatch,
    /// Keep the launch valid but withhold the worker's creation power.
    Denied,
    /// Admit the complete checked ABI without providing any management authority.
    Probe,
    /// Grant or drop permission for a single launch before trying to use it.
    Authority,
    /// Retire and release a fixed, unrelated suspended worker.
    Lifecycle,
}

/// Symbolic arguments are resolved only after the lab has provisioned the actual machine.
#[derive(Clone, Copy)]
pub(crate) enum Handle {
    /// Approved one-use launch.
    Launch,
    /// Unstarted recipient whose ceiling allows the same launch.
    Peer,
    /// Domain the manager may retire.
    Target,
    /// Suspended worker the manager may release only after termination.
    Context,
}

impl SystemProfile {
    /// Keep the full ABI separate from exercises that supply live management powers.
    fn imports(self) -> Vec<&'static str> {
        match self {
            Self::Probe => c1_translate::SYSTEM_IMPORTS
                .iter()
                .map(|abi| abi.name)
                .collect(),
            Self::Authority => vec![
                "domain_create",
                "domain_create_checked",
                "auth_grant",
                "auth_drop",
            ],
            Self::Lifecycle => vec!["domain_retire", "context_release"],
            Self::Domain | Self::Denied | Self::Dispatch => {
                vec!["domain_create", "domain_create_checked"]
            }
        }
    }

    /// Reject handles outside their own exercise instead of substituting null.
    fn handle(self, name: &str) -> Result<Handle> {
        match (self, name) {
            (Self::Domain | Self::Denied | Self::Authority | Self::Dispatch, "$launch") => {
                Ok(Handle::Launch)
            }
            (Self::Authority, "$peer") => Ok(Handle::Peer),
            (Self::Lifecycle, "$target") => Ok(Handle::Target),
            (Self::Lifecycle, "$context") => Ok(Handle::Context),
            _ => bail!("{name} is not available in the {self:?} preset"),
        }
    }
}

/// Choose one translation path explicitly. A linked provider cannot authorize system imports.
#[derive(Clone, Copy)]
pub enum Translation<'a> {
    /// Normal import-free C1 profile, eligible for independent verification.
    Portable,
    /// A fixed lab exercise with its own import and authority policy.
    System(SystemProfile),
    /// Bind ordinary functions to an explicitly selected, stateless Wasm module.
    Linked {
        /// Exact module name expected by the caller.
        module: &'a str,
        /// Binary Wasm provider; no native host callbacks.
        provider: &'a [u8],
    },
    /// Opt-in scalarization of a small Relaxed SIMD subset outside Draft 2.
    Relaxed,
}

/// Original bytes are retained for comparison, not for CPU execution.
pub struct Program {
    /// Executable native words, descriptors, and native-to-Wasm origins.
    pub image: Image,
    /// Original Wasm module supplied to the independent execution oracle.
    pub bytes: Vec<u8>,
    /// Validated exported function selected for activation.
    pub entry: String,
    /// Initial slots. The lab fills symbolic launch arguments when it creates the machine.
    pub args: Vec<u64>,
    /// Host-selected exercise, if any. It stays fixed across resets and replay.
    pub(crate) system: Option<SystemProfile>,
    /// Arguments supplied by the host, kept separate from literal integers, including zero.
    pub(crate) handles: Vec<(usize, Handle)>,
    /// Only the portable path has an independent, unmodified Node invocation.
    pub(crate) portable: bool,
    /// Source line for each Wasm operation; zero denotes missing line information.
    pub lines: Vec<u32>,
}

/// Encode module bytes as lowercase hexadecimal for the oracle's JSON input.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

/// Decode hexadecimal module input, ignoring ASCII whitespace but requiring complete bytes.
fn unhex(source: &str) -> Result<Vec<u8>> {
    let digits: Vec<_> = source
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    ensure!(
        digits.len().is_multiple_of(2),
        "Enter complete hexadecimal bytes"
    );
    digits
        .chunks_exact(2)
        .map(|s| Ok(u8::from_str_radix(std::str::from_utf8(s)?, 16)?))
        .collect()
}

/// Parse one typed argument into slot bits, accepting only null for reference types.
fn argument(ty: Ty, s: &str) -> Result<u64> {
    let s = s.trim();
    Ok(match ty {
        Ty::I32 | Ty::I64 => {
            let v = if let Some(hex) = s.strip_prefix("0x") {
                i128::from_str_radix(hex, 16)?
            } else {
                s.parse::<i128>()?
            };
            if ty == Ty::I32 {
                ensure!(
                    (i32::MIN as i128..=u32::MAX as i128).contains(&v),
                    "outside i32 range"
                );
                v as u32 as u64
            } else {
                ensure!(
                    (i64::MIN as i128..=u64::MAX as i128).contains(&v),
                    "outside i64 range"
                );
                v as u64
            }
        }
        Ty::F32 => s.parse::<f32>()?.to_bits() as u64,
        Ty::F64 => s.parse::<f64>()?.to_bits(),
        Ty::FuncRef | Ty::ExternRef if s == "null" => 0,
        _ => bail!("only null references are accepted"),
    })
}

/// Display slot bits using the declared result type without exposing reference identities.
pub fn display(ty: Ty, v: u64) -> String {
    match ty {
        Ty::I32 => (v as i32).to_string(),
        Ty::I64 => (v as i64).to_string(),
        Ty::F32 => f32::from_bits(v as u32).to_string(),
        Ty::F64 => f64::from_bits(v).to_string(),
        _ if v == 0 => "null".into(),
        _ => "opaque reference".into(),
    }
}

impl Program {
    /// Prepare a function call for the default CPU without running it.
    ///
    /// Set `language` to `"rust"` for a snippet, `"wat"` for Wasm text or `"wasm"`
    /// for hex bytes. Only Rust uses `optimized`. An empty `entry` selects `run`.
    /// Supply one string per argument in the exported function's parameter order.
    /// Use [`Self::from_bytes`] if you already have the binary module.
    pub fn load(
        language: &str,
        source: &str,
        optimized: bool,
        entry: &str,
        args: &[String],
    ) -> Result<Self> {
        Self::load_for(
            language,
            source,
            optimized,
            entry,
            args,
            c1_isa::DEFAULT_FEATURES,
        )
    }

    /// Lower for the selected CPU rather than disabling extensions after code generation.
    pub fn load_for(
        language: &str,
        source: &str,
        optimized: bool,
        entry: &str,
        args: &[String],
        features: u64,
    ) -> Result<Self> {
        Self::load_profile(language, source, optimized, entry, args, features, None)
    }

    /// Select an isolated system exercise. Only `i64` parameters may name handles.
    /// Omitting the profile keeps the normal import-free translation policy.
    pub fn load_profile(
        language: &str,
        source: &str,
        optimized: bool,
        entry: &str,
        args: &[String],
        features: u64,
        system: Option<SystemProfile>,
    ) -> Result<Self> {
        let bytes = match language {
            "rust" => c1_frontend::compile(source, optimized)?,
            "wat" => wat::parse_str(source)?,
            "wasm" => unhex(source)?,
            _ => bail!("Expected rust, wat or wasm"),
        };
        let path = system.map_or(Translation::Portable, Translation::System);
        Self::translate(bytes, language == "rust", entry, args, features, path)
    }

    /// Translate existing Wasm bytes, optionally reading Rust names and source-line metadata.
    pub fn from_bytes(bytes: Vec<u8>, rust: bool, entry: &str, args: &[String]) -> Result<Self> {
        Self::translate(
            bytes,
            rust,
            entry,
            args,
            c1_isa::DEFAULT_FEATURES,
            Translation::Portable,
        )
    }

    /// Translate binary Wasm for a specific target and host policy. Rewritten modules use
    /// generated Wasm offsets, so only the original portable and system paths retain Rust lines.
    pub fn translate(
        bytes: Vec<u8>,
        rust: bool,
        entry: &str,
        args: &[String],
        features: u64,
        path: Translation<'_>,
    ) -> Result<Self> {
        ensure!(
            bytes.len() <= 16 << 20,
            "Wasm module exceeds the 16 MiB lab limit"
        );
        let mut image = match path {
            Translation::Portable => c1_translate::translate_with_features(&bytes, features)?,
            Translation::System(profile) => {
                c1_translate::translate_with_system_imports(&bytes, features, &profile.imports())?
            }
            Translation::Linked { module, provider } => {
                c1_translate::link::translate_linked(&bytes, module, provider, features)?
            }
            Translation::Relaxed => {
                c1_translate::relaxed::translate_experimental(&bytes, features)?
            }
        };
        let portable = matches!(path, Translation::Portable);
        let system = match path {
            Translation::System(profile) => Some(profile),
            _ => None,
        };
        ensure!(
            image.words.len() <= 250_000,
            "Image exceeds the interactive instruction budget"
        );
        let entry = if entry.is_empty() { "run" } else { entry };
        let index = image.exports.get(entry).ok_or_else(|| {
            anyhow!(
                "No function export {entry:?}. Available: {:?}",
                image.exports.keys()
            )
        })?;
        let sig = &image.functions[*index].sig;
        if system == Some(SystemProfile::Dispatch) {
            let child = image
                .exports
                .get("child")
                .context("Create & run needs an exported child() -> i32")?;
            let signature = &image.functions[*child].sig;
            ensure!(
                image.start.is_none()
                    && child != index
                    && signature.params.is_empty()
                    && signature.results == [Ty::I32],
                "Create & run needs a separate child() -> i32 and no start function"
            );
        }
        ensure!(
            args.len() == sig.params.len(),
            "{entry} expects {} arguments {:?}; got {}",
            sig.params.len(),
            sig.params,
            args.len()
        );
        let mut handles = Vec::new();
        let args = sig
            .params
            .iter()
            .zip(args)
            .enumerate()
            .map(|(slot, (&ty, s))| {
                if s.trim().starts_with('$') {
                    let profile = system.context("Select a C1 system preset to use handles")?;
                    ensure!(ty == Ty::I64, "{s} needs an i64 parameter");
                    handles.push((slot, profile.handle(s.trim())?));
                    return Ok(0);
                }
                argument(ty, s).with_context(|| format!("Invalid {ty:?} argument {s:?}"))
            })
            .collect::<Result<_>>()?;
        let map = if rust && (portable || system.is_some()) {
            // Only the Rust frontend emits compiler names. Preserve literal WAT labels.
            for function in &mut image.functions {
                if let Ok(name) = rustc_demangle::try_demangle(&function.name) {
                    function.name = format!("{name:#}");
                }
            }
            c1_frontend::lines(&bytes)?
        } else {
            Default::default()
        };
        let lines = image
            .wasm
            .iter()
            .map(|op| map.range(..=op.offset).next_back().map_or(0, |(_, v)| *v))
            .collect();
        Ok(Self {
            image,
            bytes,
            entry: entry.into(),
            args,
            system,
            handles,
            portable,
            lines,
        })
    }

    /// Return the selected export's validated parameter and result types.
    pub fn signature(&self) -> &Signature {
        &self.image.functions[self.image.exports[&self.entry]].sig
    }

    /// Include erased Wasm operations; only native words receive a PC.
    pub fn listing(&self, id: &str, state: Value) -> Value {
        let mut listing = Self::image_listing(&self.image, &self.lines);
        listing["id"] = json!(id);
        listing["state"] = state;
        listing
    }

    /// Use the same address map and help format for programs and system images.
    pub fn image_listing(image: &Image, lines: &[u32]) -> Value {
        // A loop or large function can repeat the same explanation thousands of times.
        let mut docs = Vec::new();
        let mut ids = HashMap::<Help, usize>::new();
        let mut doc = |native, text: &str| {
            let help = explain(native, text)?;
            Some(*ids.entry(help).or_insert_with_key(|help| {
                docs.push(help.clone());
                docs.len() - 1
            }))
        };
        let wasm = image
            .wasm
            .iter()
            .enumerate()
            .map(|(index, op)| {
                let line = lines.get(index).copied().unwrap_or_default();
                json!({"function":op.function,"text":op.text,"offset":op.offset,"line":line,
                "doc":doc(false, &op.text)})
            })
            .collect::<Vec<_>>();
        let isa = image
            .words
            .iter()
            .enumerate()
            .map(|(i, &word)| {
                let pc = i as u64 * 4;
                let text = c1_isa::disassemble(word, pc, &image.records);
                // Even a prologue without a Wasm origin belongs to a native function.
                let function = image
                    .functions
                    .partition_point(|f| f.entry <= pc)
                    .checked_sub(1);
                json!({"pc":pc,"word":format!("{word:08X}"),"text":text,"op":image.origins.get(i).copied().flatten(),
                    "function":function,"inputs":c1_isa::numeric::arity(word),"doc":doc(true, &text)})
            })
            .collect::<Vec<_>>();
        json!({"wasm":wasm,"isa":isa,"docs":docs,"functions":image.functions,
            "exports":image.exports})
    }
}
