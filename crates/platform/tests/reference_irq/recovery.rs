//! Small recovery protocol model. Opaque event identity is supplied by the adapter;
//! allocation of capability numbers is not modeled. Outcomes never come from native execution.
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
