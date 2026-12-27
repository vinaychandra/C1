//! Draft 2 C1 executable image and encoding.
//!
//! The raw word codecs do not accept or reject instructions; use [`validate_word`]
//! with the target's features before any operand access. [`disassemble`] understands
//! the full proposed C1 encoding, including records stored separately from code.
//! Neither utility replaces image sealing or runtime checks.
//!
//! Start with [`Image`]: `words[0]` is at byte PC 0 and each word occupies four
//! bytes. Extended operands live in separate eight-byte record cells keyed by
//! byte address, not by instruction index. For example, pass `words[1]`, PC 4
//! and `records` to [`disassemble`] to inspect the second instruction.
//!
//! Execution values are untagged 64-bit slots. [`Ty`] describes a function's
//! interface rather than a runtime tag; [`numeric::eval`] interprets slot bits
//! according to the instruction and returns either result bits or a fault cause.
//!
//! For instance, `i32.add` wraps at 32 bits even though the slot has room for a carry.
//!
//! ```
//! let add = 0x086A_0000;
//! assert!(c1_isa::validate_word(add, 0)); // No extensions needed.
//! assert_eq!(c1_isa::numeric::eval(add, 0xffff_ffff, 1), Ok(0));
//! ```

use serde::Serialize;
use std::collections::BTreeMap;

mod encoding;
pub mod numeric;
pub use encoding::{
    branch_target, decode_hex_word, decode_words_le, disassemble, encode_hex_word, encode_words_le,
    record_address, validate_encoding, validate_word,
};

/// Feature bit enabling native integer division and remainder.
pub const DIV: u64 = 2;
/// Feature bit enabling native floating-point arithmetic and conversions.
pub const FP: u64 = 4;
/// Feature bit enabling native bulk memory instructions.
pub const BULK: u64 = 8;
/// All optional arithmetic and bulk features understood by this model.
pub const DEFAULT_FEATURES: u64 = DIV | FP | BULK;

/// Interface interpretation of an untagged 64-bit value slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Ty {
    /// Integer bits in the low 32 bits of a slot.
    I32,
    /// Integer bits occupying the entire slot.
    I64,
    /// IEEE 754 binary32 bits in the low 32 bits of a slot.
    F32,
    /// IEEE 754 binary64 bits occupying the entire slot.
    F64,
    /// Local function reference: zero is null, otherwise function index plus one.
    FuncRef,
    /// Opaque external reference bits; zero represents null.
    ExternRef,
}

/// Ordered parameter and result types at a function boundary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Signature {
    /// Parameter slots in declaration order.
    pub params: Vec<Ty>,
    /// Returned slots in result order.
    pub results: Vec<Ty>,
}

/// Entry point and stack budget for one local function.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Function {
    /// Human-readable label used by tooling, not call dispatch.
    pub name: String,
    /// Entry byte PC in the image's instruction stream.
    pub entry: u64,
    /// Types used to check arguments and interpret returned slot bits.
    pub sig: Signature,
    /// Local slots excluding parameters, including translator scratch slots.
    pub locals: u32,
    /// Peak additional operand slots beyond parameters and locals.
    pub peak: u32,
}

/// Linear memory limits and active initialization runs for a new instance.
#[derive(Clone, Debug, Default)]
pub struct Memory {
    /// Whether guest addresses use 64 bits rather than 32.
    pub wide: bool,
    /// Whether the source memory is declared shared.
    pub shared: bool,
    /// Initial extent in 65,536-byte WebAssembly pages.
    pub min: u64,
    /// Declared maximum in WebAssembly pages, or no declared maximum.
    pub max: Option<u64>,
    /// Active initialization runs as byte offsets paired with bytes to copy.
    pub data: Vec<(u64, Vec<u8>)>,
}

/// Reference table limits and active initialization runs for a new instance.
#[derive(Clone, Debug, Default)]
pub struct Table {
    /// Whether guest element indices use 64 bits rather than 32.
    pub wide: bool,
    /// Initial number of reference slots.
    pub min: u64,
    /// Declared maximum number of reference slots, if bounded.
    pub max: Option<u64>,
    /// Element offsets and reference bits; function references use index plus one.
    pub elements: Vec<(u64, Vec<u64>)>,
}

/// Debug information never participates in instruction execution.
#[derive(Clone, Debug, Serialize)]
pub struct WasmOp {
    /// Index of the containing function in the image.
    pub function: usize,
    /// Absolute byte offset in the original WebAssembly binary.
    pub offset: usize,
    /// Readable WAT-style operation text, including non-executable markers.
    pub text: String,
}

/// Owned by the approved producer; consumers borrow the published image immutably.
#[derive(Clone, Debug, Default)]
pub struct Image {
    /// Native instruction words starting at byte PC zero, four bytes per word.
    pub words: Vec<u32>,
    /// Extended operand cells keyed by aligned byte address, separate from code.
    /// A 16-byte record occupies two consecutive entries, eight bytes apart.
    pub records: BTreeMap<u64, u64>,
    /// Local function metadata indexed by call bindings and function references.
    pub functions: Vec<Function>,
    /// Exported function names mapped to local function indices.
    pub exports: BTreeMap<String, usize>,
    /// Optional start function index, invoked before the requested export.
    pub start: Option<usize>,
    /// Initial untagged global slots, each occupying eight bytes in direct storage.
    pub globals: Vec<u64>,
    /// Memory declarations and active byte initializers, in memory-index order.
    pub memories: Vec<Memory>,
    /// Table declarations and active reference initializers, in table-index order.
    pub tables: Vec<Table>,
    /// Passive data bytes by segment index; active segments have empty entries.
    pub data_segments: Vec<Vec<u8>>,
    /// Passive reference slots; active and declared segments have empty entries.
    pub elem_segments: Vec<Vec<u64>>,
    /// Optional feature bits actually required by the emitted instructions.
    pub required: u64,
    /// Software bulk helpers require private RAM without hidden physical aliases.
    pub requires_owned_memory: bool,
    /// Scalar table loops require private backing without shared or hidden aliases.
    pub requires_owned_table: bool,
    /// Source operations retained for debugging, never consulted for execution.
    pub wasm: Vec<WasmOp>,
    /// One entry per native word: an index into `wasm`, or `None` for synthetic code.
    pub origins: Vec<Option<usize>>,
}

/// Native execution failure with a byte PC and cause-specific diagnostic words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fault {
    /// Byte PC of the faulting instruction or attempted fetch.
    pub pc: u64,
    /// C1 cause code identifying the failed operation or check.
    pub cause: u16,
    /// First diagnostic word, interpreted according to `cause`.
    pub info0: u64,
    /// Second diagnostic word, interpreted according to `cause`.
    pub info1: u64,
}

impl std::fmt::Display for Fault {
    /// Render the cause, byte PC and both diagnostic words in hexadecimal.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "C1 fault {:04X} at {:#x} ({:#x}, {:#x})",
            self.cause, self.pc, self.info0, self.info1
        )
    }
}
impl std::error::Error for Fault {}
