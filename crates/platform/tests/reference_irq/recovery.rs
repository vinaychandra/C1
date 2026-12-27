//! Reference transitions for recovering from a handler fetch fault.
//!
//! The native adapter supplies the opaque event identity, not the expected
//! outcomes. The recovery program first tries to resolve and return without
//! repair; after external repair evidence arrives it repeats both requests.
/// Recovery context state with separate repair, resolution and return milestones.
#[derive(Debug)]
pub struct Recovery {
    pub pc: u64,
    pub stack: Vec<u64>,
    pub repaired: bool,
    pub resolved: bool,
    pub returned: bool,
    pub event: u64,
}
impl Recovery {
    /// Starts at the recovery entry with an unresolved occurrence and no repair evidence.
    pub fn new(event: u64) -> Self {
        Self {
            pc: 0,
            stack: vec![],
            repaired: false,
            resolved: false,
            returned: false,
            event,
        }
    }
    /// Executes one recovery instruction: resolution needs repair, and return needs resolution.
    pub fn step(&mut self) {
        assert!(!self.returned);
        match self.pc {
            0 | 28 => {
                assert!(!self.resolved);
                self.stack.extend([self.event, 0]);
            }
            4 | 16 | 24 | 32 | 44 => {
                self.stack.pop().unwrap();
            }
            8 | 36 => self.stack.push(1),
            12 | 40 => {
                assert_eq!(self.stack.pop(), Some(1));
                assert_eq!(self.stack.pop(), Some(self.event));
                let success = self.repaired && !self.resolved;
                self.resolved |= success;
                self.stack.push(u64::from(!success));
            }
            20 | 48 => {
                self.returned = self.resolved;
                self.stack.push(u64::from(!self.returned));
            }
            _ => panic!("unmodeled recovery PC {}", self.pc),
        }
        self.pc += 4;
    }
}
