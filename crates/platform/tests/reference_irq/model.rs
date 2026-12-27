//! Spec-level transitions for the fixed worker and persistent IRQ handler.
//!
//! The step table uses byte PCs and Rust primitives, not native instruction
//! words. A claim wins before instruction execution, consuming a pending bit
//! and capturing its source without moving the worker's PC.
/// Modeled CPU state, including private continuations not visible on the operand stack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cpu {
    pub pc: u64,
    pub stack: Vec<u64>,
    pub fp: usize,
    pub function: usize,
    /// Saved return byte PC, frame base in bytes and function index.
    pub frames: Vec<(u64, usize, usize)>,
}
/// Worker and handler state plus two coalescing, equal-priority IRQ sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub cpus: [Cpu; 2],
    pub active: usize,
    pub ie: bool,
    pub source: Option<usize>,
    pub pending: [bool; 2],
    pub servicing: [bool; 2],
    pub enabled: [bool; 2],
    /// First source to consider on the next round-robin claim.
    pub next: usize,
}
/// Boundary result shared by the reference table and the native adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Instruction,
    Interrupt(usize),
    Return,
    Refused,
}
impl Default for Model {
    /// Starts the worker at entry with IE clear and both sources enabled but idle.
    fn default() -> Self {
        Self {
            cpus: Default::default(),
            active: 0,
            ie: false,
            source: None,
            pending: [false; 2],
            servicing: [false; 2],
            enabled: [true; 2],
            next: 0,
        }
    }
}
impl Model {
    /// Sets one pending bit; repeated pends coalesce, even during service.
    pub fn pend(&mut self, source: usize) {
        self.pending[source] = true;
    }
    /// Claims an eligible source without executing an instruction, or steps the active context.
    pub fn step(&mut self) -> Outcome {
        if self.ie && self.source.is_none() {
            for offset in 0..2 {
                let s = (self.next + offset) % 2;
                if self.enabled[s] && self.pending[s] && !self.servicing[s] {
                    self.pending[s] = false;
                    self.servicing[s] = true;
                    self.next = (s + 1) % 2;
                    self.source = Some(s);
                    self.active = 1;
                    return Outcome::Interrupt(s);
                }
            }
        }
        let c = &mut self.cpus[self.active];
        let mut outcome = Outcome::Instruction;
        if self.active == 1 {
            match c.pc {
                0 => c.stack.push(1), // admitted controller token
                4 => c.stack.push(8), // completion register
                8 => c.stack.extend([self.source.unwrap() as u64, 0]),
                12 | 20 | 28 => {
                    c.stack.pop().unwrap();
                }
                16 => {
                    let source = c.stack.pop().unwrap() as usize;
                    assert_eq!(c.stack.pop(), Some(8));
                    assert_eq!(c.stack.pop(), Some(1));
                    assert!(self.servicing[source]);
                    self.servicing[source] = false;
                    c.stack.push(0);
                }
                24 => {
                    c.stack.push(0);
                    self.active = 0;
                    self.source = None;
                    self.ie = true;
                    outcome = Outcome::Return;
                }
                32 => {
                    c.pc = 0;
                    return outcome;
                }
                _ => panic!("unmodeled handler PC {}", c.pc),
            }
        } else {
            match c.pc {
                0 | 56 | 76 => c.stack.push(1),
                4 | 36 | 60 => {
                    let requested = c.stack.pop().unwrap() != 0;
                    c.stack.push(u64::from(self.ie));
                    self.ie = requested;
                }
                8 | 24 | 28 | 40 | 52 | 64 => {
                    c.stack.pop().unwrap();
                }
                12 => c.stack.push(99),
                16 => c.stack.push(41),
                20 => {
                    c.frames.push((24, 0, 0));
                    c.fp = 1;
                    c.function = 1;
                    c.pc = 72;
                    return outcome;
                }
                32 | 44 => c.stack.push(0),
                48 => {
                    assert_eq!(c.stack.pop(), Some(0));
                    c.stack.push(1);
                    outcome = Outcome::Refused;
                }
                68 => {
                    c.pc = 12;
                    return outcome;
                }
                72 => c.stack.push(c.stack[c.fp]),
                80 => {
                    let b = c.stack.pop().unwrap();
                    let a = c.stack.pop().unwrap();
                    c.stack.push(a.wrapping_add(b));
                }
                84 => {
                    let value = c.stack.pop().unwrap();
                    c.stack.truncate(c.fp);
                    c.stack.push(value);
                    let (pc, fp_bytes, function) = c.frames.pop().unwrap();
                    c.pc = pc;
                    c.fp = fp_bytes / 8;
                    c.function = function;
                    return outcome;
                }
                _ => panic!("unmodeled worker PC {}", c.pc),
            }
        }
        c.pc += 4;
        outcome
    }
}
