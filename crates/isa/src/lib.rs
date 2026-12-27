//! Draft 2 C1 executable image and encoding.
//!
//! The raw word codecs do not accept or reject instructions; use [`validate_word`]
//! with the target's features before any operand access. [`disassemble`] understands
//! the full proposed C1 encoding, including records stored separately from code.
//! Neither utility replaces image sealing or runtime checks.

use serde::Serialize;
use std::collections::BTreeMap;

mod encoding;
pub mod numeric;
pub use encoding::{
    branch_target, decode_hex_word, decode_words_le, disassemble, encode_hex_word, encode_words_le,
    record_address, validate_encoding, validate_word,
};

pub const DIV: u64 = 2;
pub const FP: u64 = 4;
pub const BULK: u64 = 8;
pub const DEFAULT_FEATURES: u64 = DIV | FP | BULK;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ty {
    I32,
    I64,
    F32,
    F64,
    FuncRef,
    ExternRef,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Signature {
    pub params: Vec<Ty>,
    pub results: Vec<Ty>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Function {
    pub name: String,
    pub entry: u64,
    pub sig: Signature,
    pub locals: u32,
    pub peak: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Memory {
    pub wide: bool,
    pub shared: bool,
    pub min: u64,
    pub max: Option<u64>,
    pub data: Vec<(u64, Vec<u8>)>,
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    pub wide: bool,
    pub min: u64,
    pub max: Option<u64>,
    pub elements: Vec<(u64, Vec<u64>)>,
}

/// Debug information never participates in instruction execution.
#[derive(Clone, Debug, Serialize)]
pub struct WasmOp {
    pub function: usize,
    pub offset: usize,
    pub text: String,
}

/// Owned by the approved producer; consumers borrow the published image immutably.
#[derive(Clone, Debug, Default)]
pub struct Image {
    pub words: Vec<u32>,
    pub records: BTreeMap<u64, u64>,
    pub functions: Vec<Function>,
    pub exports: BTreeMap<String, usize>,
    pub start: Option<usize>,
    pub globals: Vec<u64>,
    pub memories: Vec<Memory>,
    pub tables: Vec<Table>,
    pub data_segments: Vec<Vec<u8>>,
    pub elem_segments: Vec<Vec<u64>>,
    pub required: u64,
    /// Software bulk helpers require private RAM without hidden physical aliases.
    pub requires_owned_memory: bool,
    pub wasm: Vec<WasmOp>,
    pub origins: Vec<Option<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fault {
    pub pc: u64,
    pub cause: u16,
    pub info0: u64,
    pub info1: u64,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "C1 fault {:04X} at {:#x} ({:#x}, {:#x})",
            self.cause, self.pc, self.info0, self.info1
        )
    }
}
impl std::error::Error for Fault {}
