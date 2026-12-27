//! Structured labels become native jumps; cleanup belongs only to taken edges.
//!
//! `Control::lower` tracks validated block heights and reachability. A taken
//! `br_if` first places label values and drops excess operands, while its untaken
//! edge skips that cleanup. Loop edges target the header; other exits are patched
//! when the enclosing frame ends.
use super::*;
use wasmparser::BlockType;

/// Label category determining branch destinations and carried values.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Function label, whose end emits a return.
    Root,
    /// Forward label carrying block results.
    Block,
    /// Backward label carrying loop parameters.
    Loop,
    /// Conditional region with a deferred false edge.
    If,
}
/// One open Wasm label and its unresolved native edges.
struct Frame {
    /// Branch and end behavior of this label.
    kind: Kind,
    /// Operand height below the label's parameters, in slots.
    base: u32,
    /// Values carried to a loop header.
    params: u32,
    /// Values carried to a non-loop label's end.
    results: u32,
    /// Native word index of the loop header.
    start: usize,
    /// Forward jump word indices awaiting the label's end.
    exits: Vec<usize>,
    /// Conditional jump awaiting an else arm or implicit empty arm.
    false_jump: Option<usize>,
    /// Whether the label was entered from reachable code.
    entry_live: bool,
    /// Whether a recorded forward edge reaches the label's end.
    end_live: bool,
}
/// Per-function label stack and stack-placement accounting.
pub(super) struct Control {
    /// Open labels, starting with the function's implicit root.
    frames: Vec<Frame>,
    /// Whether the next ordinary operation has a reachable incoming edge.
    pub live: bool,
    /// Parameter and local slots below the operand stack.
    slots: u32,
    /// Private local index used to evaluate a branch-table selector once.
    scratch: u32,
}
impl Control {
    /// Start a reachable function with its result arity and reserved scratch index.
    pub fn new(slots: u32, results: u32, scratch: u32) -> Self {
        Self {
            frames: vec![Frame {
                kind: Kind::Root,
                base: 0,
                params: 0,
                results,
                start: 0,
                exits: vec![],
                false_jump: None,
                entry_live: true,
                end_live: false,
            }],
            live: true,
            slots,
            scratch,
        }
    }
    /// Place carried values, discard intervening operands and emit a taken label edge.
    fn branch(&mut self, e: &mut Emitter, depth: u32, height: u32) -> Result<()> {
        let index = self
            .frames
            .len()
            .checked_sub(depth as usize + 1)
            .ok_or_else(|| anyhow::anyhow!("invalid branch depth"))?;
        let frame = &mut self.frames[index];
        let n = if frame.kind == Kind::Loop {
            frame.params
        } else {
            frame.results
        };
        ensure!(height >= frame.base + n, "invalid branch stack");
        e.place(height - frame.base, n)?;
        let drop = height - frame.base - n;
        if drop > 0 {
            e.index(2, 7, drop as u64);
        }
        let jump = e.emit(0x10000000);
        if frame.kind == Kind::Loop {
            e.patch_jump(jump, frame.start)?;
        } else {
            frame.exits.push(jump);
            frame.end_live = true;
        }
        Ok(())
    }
    /// Return the root result arity, placing multi-value results across the frame first.
    fn ret(&self, e: &mut Emitter, height: u32) -> Result<()> {
        let n = self.frames[0].results;
        if n <= 1 {
            e.emit(0x16000000 | n);
        } else {
            e.place(self.slots + height, n)?;
            e.index(0x17, 0x2f, n as u64);
        }
        Ok(())
    }
    /// Lower a structured operator using its pre-operation operand height.
    /// Return false for non-control operators; unreachable regions still update labels.
    pub fn lower(
        &mut self,
        e: &mut Emitter,
        op: &Operator<'_>,
        height: u32,
        types: &[Signature],
    ) -> Result<bool> {
        match op {
            Operator::Block { blockty } | Operator::Loop { blockty } | Operator::If { blockty } => {
                let (p, r) = match blockty {
                    BlockType::Empty => (0, 0),
                    BlockType::Type(_) => (0, 1),
                    BlockType::FuncType(i) => (
                        types[*i as usize].params.len() as u32,
                        types[*i as usize].results.len() as u32,
                    ),
                };
                let kind = match op {
                    Operator::Loop { .. } => Kind::Loop,
                    Operator::If { .. } => Kind::If,
                    _ => Kind::Block,
                };
                let false_jump = if kind == Kind::If && self.live {
                    Some(e.emit(0x11000000))
                } else {
                    None
                };
                self.frames.push(Frame {
                    kind,
                    base: height.saturating_sub(p + u32::from(kind == Kind::If)),
                    params: p,
                    results: r,
                    start: e.image.words.len(),
                    exits: vec![],
                    false_jump,
                    entry_live: self.live,
                    end_live: false,
                });
            }
            Operator::Else => {
                let frame = self.frames.last_mut().unwrap();
                if self.live {
                    frame.exits.push(e.emit(0x10000000));
                    frame.end_live = true;
                }
                if let Some(jump) = frame.false_jump.take() {
                    e.patch_jump(jump, e.image.words.len())?;
                }
                self.live = frame.entry_live;
            }
            Operator::End => {
                let mut frame = self.frames.pop().unwrap();
                if let Some(jump) = frame.false_jump.take() {
                    e.patch_jump(jump, e.image.words.len())?;
                    frame.end_live |= frame.entry_live;
                }
                for jump in frame.exits {
                    e.patch_jump(jump, e.image.words.len())?;
                }
                self.live |= frame.end_live;
                if frame.kind == Kind::Root && self.live {
                    if frame.results <= 1 {
                        e.emit(0x16000000 | frame.results);
                    } else {
                        e.place(self.slots + frame.results, frame.results)?;
                        e.index(0x17, 0x2f, frame.results as u64);
                    }
                }
            }
            Operator::Br { relative_depth } => {
                if self.live {
                    self.branch(e, *relative_depth, height)?;
                }
                self.live = false;
            }
            Operator::BrIf { relative_depth } => {
                if self.live {
                    let skip = e.emit(0x11000000);
                    self.branch(e, *relative_depth, height - 1)?;
                    e.patch_jump(skip, e.image.words.len())?;
                }
            }
            Operator::BrTable { targets } => {
                if self.live {
                    ensure!(targets.len() <= 100_000, "br_table exceeds label limit");
                    e.index(0x21, 0x31, self.scratch as u64);
                    for (i, depth) in targets.targets().enumerate() {
                        ensure!(
                            e.image.words.len() <= 4_000_000,
                            "native code limit exceeded"
                        );
                        e.index(0x20, 0x30, self.scratch as u64);
                        e.constant(i as u64, true);
                        e.emit(0x08460000);
                        let skip = e.emit(0x11000000);
                        self.branch(e, depth?, height - 1)?;
                        e.patch_jump(skip, e.image.words.len())?;
                    }
                    self.branch(e, targets.default(), height - 1)?;
                    self.live = false;
                }
            }
            Operator::Return => {
                if self.live {
                    self.ret(e, height)?;
                }
                self.live = false;
            }
            Operator::ReturnCall { function_index } => {
                if self.live {
                    let n = e.image.functions[*function_index as usize].sig.params.len() as u32;
                    e.index(0x57, 0x58, *function_index as u64);
                    e.place(self.slots + height, n)?;
                    e.index(0x5a, 0x5b, *function_index as u64);
                }
                self.live = false;
            }
            Operator::Unreachable => {
                if self.live {
                    e.emit(0x1e000000);
                }
                self.live = false;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

impl Emitter {
    /// Resolve a zero-displacement jump using word indices, rejecting offsets outside S24.
    pub(super) fn patch_jump(&mut self, at: usize, target: usize) -> Result<()> {
        let d = target as i64 - at as i64;
        ensure!((-8388608..8388608).contains(&d), "branch exceeds S24");
        self.image.words[at] |= d as u32 & 0xffffff;
        Ok(())
    }
    /// Copy top count slots down without changing SP; low chunks go first.
    pub(super) fn place(&mut self, destination: u32, count: u32) -> Result<()> {
        ensure!(destination >= count, "placement outside live frame");
        if destination == count {
            return Ok(());
        }
        for moved in (0..count).step_by(32) {
            let n = (count - moved).min(32);
            let d = destination - moved;
            let s = count - moved;
            if d <= 1023 && s <= 511 {
                self.emit(0x2d000000 | d << 14 | s << 5 | (n - 1));
            } else {
                self.record(0x2e, &[d as u64 | ((n - 1) as u64) << 34, s as u64]);
            }
        }
        Ok(())
    }
}
