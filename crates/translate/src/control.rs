//! Structured labels become native jumps; cleanup belongs only to taken edges.
use super::*;
use wasmparser::BlockType;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Root,
    Block,
    Loop,
    If,
}
struct Frame {
    kind: Kind,
    base: u32,
    params: u32,
    results: u32,
    start: usize,
    exits: Vec<usize>,
    false_jump: Option<usize>,
    entry_live: bool,
    end_live: bool,
}
pub(super) struct Control {
    frames: Vec<Frame>,
    pub live: bool,
    slots: u32,
    scratch: u32,
}
impl Control {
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
    pub(super) fn patch_jump(&mut self, at: usize, target: usize) -> Result<()> {
        let d = target as i64 - at as i64;
        ensure!((-8388608..8388608).contains(&d), "branch exceeds S24");
        self.image.words[at] |= d as u32 & 0xffffff;
        Ok(())
    }
    /// Copy top count slots down without changing SP; low chunks go first.
    fn place(&mut self, destination: u32, count: u32) -> Result<()> {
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
