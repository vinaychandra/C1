use crate::instruction_help::{Help, explain};
use anyhow::{Context, Result, anyhow, bail, ensure};
use c1_isa::{Image, Signature, Ty};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write;

/// Original bytes are retained for comparison, not for CPU execution.
pub struct Program {
    pub image: Image,
    pub bytes: Vec<u8>,
    pub entry: String,
    pub args: Vec<u64>,
    pub lines: Vec<u32>,
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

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
        let bytes = match language {
            "rust" => c1_frontend::compile(source, optimized)?,
            "wat" => wat::parse_str(source)?,
            "wasm" => unhex(source)?,
            _ => bail!("Expected rust, wat or wasm"),
        };
        Self::translate(bytes, language == "rust", entry, args, features)
    }

    pub fn from_bytes(bytes: Vec<u8>, rust: bool, entry: &str, args: &[String]) -> Result<Self> {
        Self::translate(bytes, rust, entry, args, c1_isa::DEFAULT_FEATURES)
    }

    fn translate(
        bytes: Vec<u8>,
        rust: bool,
        entry: &str,
        args: &[String],
        features: u64,
    ) -> Result<Self> {
        ensure!(
            bytes.len() <= 16 << 20,
            "Wasm module exceeds the 16 MiB lab limit"
        );
        let mut image = c1_translate::translate_with_features(&bytes, features)?;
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
        ensure!(
            args.len() == sig.params.len(),
            "{entry} expects {} arguments {:?}; got {}",
            sig.params.len(),
            sig.params,
            args.len()
        );
        let args = sig
            .params
            .iter()
            .zip(args)
            .map(|(&ty, s)| {
                argument(ty, s).with_context(|| format!("Invalid {ty:?} argument {s:?}"))
            })
            .collect::<Result<_>>()?;
        let map = if rust {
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
            lines,
        })
    }

    pub fn signature(&self) -> &Signature {
        &self.image.functions[self.image.exports[&self.entry]].sig
    }

    /// Include erased Wasm operations; only native words receive a PC.
    pub fn listing(&self, id: &str, state: Value) -> Value {
        let image = &self.image;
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
            .zip(&self.lines)
            .map(|(op, line)| {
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
                json!({"pc":pc,"word":format!("{word:08X}"),"text":text,"op":image.origins[i],
                    "function":function,"inputs":c1_isa::numeric::arity(word),"doc":doc(true, &text)})
            })
            .collect::<Vec<_>>();
        json!({"id":id,"wasm":wasm,"isa":isa,"docs":docs,"functions":image.functions,
            "exports":image.exports,"state":state})
    }
}
