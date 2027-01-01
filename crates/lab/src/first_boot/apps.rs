//! Admit editable portable workers as a single board. The scheduler never sees
//! their Wasm, argument lists, memory bindings or debugger results.
use super::*;
use c1_isa::Ty;
use serde::{Deserialize, Serialize};
pub(super) mod mail;

/// The editor starts from the same files used by the workload tests. Selecting an
/// example copies text, never a pre-approved image or an answer.
pub(crate) fn examples() -> Value {
    json!({"examples":[
        {"key":"parser","title":"CSV parser","detail":"Sum four decimal fields and divide by 3 → 20. Try 4 → 15.","language":"rust","source":include_str!("../../../../examples/apps/parser.rs"),"args":["3"]},
        {"key":"compress","title":"Run-length compressor","detail":"14 input bytes compress to 10. Try just the first 7 → 4.","language":"rust","source":include_str!("../../../../examples/apps/compress.rs"),"args":["14"]},
        {"key":"database","title":"Key/value database","detail":"Look up updated key 7 → 25. Try deleted key 9 → 0.","language":"rust","source":include_str!("../../../../examples/apps/database.rs"),"args":["7"]},
        {"key":"trap","title":"Store then trap","detail":"Zero traps after a write. Try 2 → 42. The other apps keep running.","language":"wat","source":include_str!("../../../../examples/apps/trap.wat"),"args":["0"]}
    ],"shared":[
        {"language":"wat","source":include_str!("../../../../examples/apps/request.wat"),"args":["6","7"]},
        {"language":"wat","source":include_str!("../../../../examples/apps/respond.wat"),"args":[]}
    ]})
}

/// Both emulator profiles run the same guest OS and timer handler.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Profile {
    Base,
    Extended,
}

impl Profile {
    /// Choose the lowering target before emitting any native words.
    pub(super) fn features(self) -> u64 {
        match self {
            Self::Base => 0,
            Self::Extended => c1_isa::DEFAULT_FEATURES,
        }
    }
}

/// Only source and scalar arguments are editable. No guest-supplied capabilities.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    language: String,
    source: String,
    args: Vec<String>,
}

/// A fresh submission replaces all workers together or none of them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Options {
    profile: Profile,
    shared: bool,
    programs: Vec<Draft>,
}

/// Keep exact inputs for independent verification, never recompile a mutable editor.
struct Input {
    wasm: Vec<u8>,
    args: Vec<u64>,
}

/// App A occupies the ordinary application slot. B and optional C have their own code.
pub(super) struct Workspace {
    pub profile: Profile,
    pub shared: bool,
    pub second: Code,
    pub third: Option<Code>,
    inputs: Vec<Input>,
}

impl Draft {
    /// Validate the image and all allocation limits before evicting the old board.
    fn compile(self, features: u64, shared: bool) -> Result<(Code, Input)> {
        ensure!(self.source.len() <= 16 * 1024, "Source exceeds 16 KiB");
        ensure!(self.args.len() <= 4, "At most four i32 arguments");
        let args = self
            .args
            .iter()
            .map(|s| {
                let n = s
                    .parse::<i64>()
                    .context("Expected a decimal i32 argument")?;
                ensure!(
                    (i32::MIN as i64..=u32::MAX as i64).contains(&n),
                    "Argument outside i32 range"
                );
                Ok(n as u32 as u64)
            })
            .collect::<Result<Vec<_>>>()?;
        let wasm = match self.language.as_str() {
            "rust" => c1_frontend::compile(&self.source, true)?,
            "wat" => wat::parse_str(&self.source)?,
            _ => bail!("Choose Rust or WAT"),
        };
        // Rust line tables count toward the sandbox file limit, not guest code size.
        ensure!(wasm.len() <= 8 * 1024 * 1024, "Compiled Wasm exceeds 8 MiB");
        let image = if shared {
            c1_translate::board::translate(&wasm, features)?
        } else {
            c1_translate::translate_with_features(&wasm, features)?
        };
        let entry = *image
            .exports
            .get("run")
            .context("Export a function named run")?;
        let sig = &image.functions[entry].sig;
        ensure!(
            sig.params.iter().all(|t| *t == Ty::I32)
                && sig.results == [Ty::I32]
                && image.start.is_none(),
            "Expected run(0–4 i32 arguments) → i32 and no start function"
        );
        ensure!(
            args.len() == sig.params.len(),
            "run expects {} arguments; got {}",
            sig.params.len(),
            args.len()
        );
        ensure!(
            image.words.len() <= 16384
                && image.wasm.len() <= 16384
                && image.globals.len() <= 1024
                && image.tables.len() <= 4
                && image.tables.iter().all(|t| t.min <= 1024),
            "Program exceeds board limits"
        );
        ensure!(
            image.memories.len() <= 1
                && image
                    .memories
                    .iter()
                    .all(|m| !m.wide && !m.shared && m.min <= 2),
            "Use at most one unshared Memory32 of at most two initial pages"
        );
        let lines = if self.language == "rust" {
            let map = c1_frontend::lines(&wasm)?;
            image
                .wasm
                .iter()
                .map(|op| {
                    map.range(..=op.offset)
                        .next_back()
                        .map_or(0, |(_, line)| *line)
                })
                .collect()
        } else {
            vec![]
        };
        Ok((
            Code {
                source: self.source,
                image,
                lines,
            },
            Input { wasm, args },
        ))
    }
}

impl Options {
    /// Check every draft before provisioning any guest authority or starting execution.
    pub(crate) fn build(self) -> Result<Images> {
        ensure!(
            (2..=3).contains(&self.programs.len()),
            "Provide two or three apps"
        );
        ensure!(
            !self.shared || self.programs.len() == 2,
            "Sharing requires exactly two apps"
        );
        let mut inputs = Vec::new();
        let mut programs = Vec::new();
        for (draft, name) in self.programs.into_iter().zip(["A", "B", "C"]) {
            let (code, input) = draft
                .compile(self.profile.features(), self.shared)
                .with_context(|| format!("App {name}"))?;
            inputs.push(input);
            programs.push(code);
        }
        let mut iter = programs.into_iter();
        let first = iter.next().context("Missing app A")?;
        let workspace = Workspace {
            profile: self.profile,
            shared: self.shared,
            second: iter.next().context("Missing app B")?,
            third: iter.next(),
            inputs,
        };
        let scheduler = Code::compile(
            include_str!("../../../../os/first-boot/apps.rs"),
            &[
                "context_switch",
                "context_release",
                "domain_retire",
                "device_write32",
                "device_write64",
            ],
        )?;
        let images = Images::assemble(scheduler, first, None, None, Some(workspace))?;
        // Provisioning checks the actual machine, not just the source type. Do it
        // before the HTTP server drops its previous self-borrowing monitor.
        Board::provision(&images)?;
        Ok(images)
    }
}

impl Workspace {
    /// These arguments are captured once, including across reset and seek.
    pub(super) fn args(&self, index: usize) -> &[u64] {
        &self.inputs[index].args
    }

    /// Guest time and the board's revision stand still during fresh comparisons.
    pub(crate) fn compare(&self) -> Result<Value> {
        ensure!(
            !self.shared,
            "A shared page needs its peer, not an isolated Wasm run"
        );
        let reports = self
            .inputs
            .iter()
            .map(|i| c1_lab::compare_app(&i.wasm, &i.args))
            .collect::<Vec<_>>();
        Ok(json!({"reports":reports}))
    }
}
