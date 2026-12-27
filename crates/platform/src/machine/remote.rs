//! Run a worker on another core to test scheduling and migration.
//!
//! [`Machine::step_remote`] advances one core at a time. Only core zero handles
//! interrupts and devices. Unsupported operations fail before execution.

use super::*;

impl Machine<'_> {
    /// Execute one instruction on a retained nonzero-core Worker resident.
    ///
    /// This is a trusted host test adapter, not a general multicore platform:
    /// only i32.const, drop, i32.add, SWITCH and YIELD are admitted. Other
    /// instructions, roles, mapped memory, wait tickets and failed fetches return
    /// a host error *before issue*. It does not claim IRQs, touch Devices or
    /// reconstruct a Cpu. Contexts serializes activation and feature eligibility.
    pub fn step_remote(&mut self, core: usize) -> Result<Step, String> {
        if core == 0 {
            return Err("use step for the controller core".into());
        }
        if self.contexts.fatal_reason(core).is_some() {
            return Ok(Step::Stopped);
        }
        let id = self
            .contexts
            .current(core)
            .ok_or("no remote running context")?;
        let r = self.residents.get(&id).ok_or("no remote resident")?;
        if r.role != Role::Worker
            || self.contexts.state(id) != Some(State::Running)
            || r.memory.is_some()
            || self.waits.contains_key(&id)
        {
            return Err("unsupported remote resident".into());
        }
        let pc = r.cpu.pc;
        if !pc.is_multiple_of(4) || self.fetch_failures.contains(&(id, pc)) {
            return Err("remote fetch unavailable".into());
        }
        let word = usize::try_from(pc / 4)
            .ok()
            .and_then(|n| r.image.words.get(n))
            .copied()
            .ok_or("remote fetch outside admitted image")?;
        if !c1_isa::validate_word(word, r.features) {
            return Err("remote instruction feature/encoding unavailable".into());
        }
        let ordinary = word >> 24 == 4 || word >> 24 == 2 || word == 0x086a0000;
        if ordinary {
            return match self.residents.get_mut(&id).unwrap().cpu.step_word(word) {
                Ok(()) => Ok(Step::Instruction { context: id, pc }),
                Err(fault) => {
                    let instance = self.residents[&id].instance;
                    let transition = self.contexts.raise_fault(
                        core,
                        Fault::implementation(
                            fault.cause,
                            fault.info0,
                            fault.info1,
                            Some(instance.0),
                            false,
                        ),
                    );
                    Ok(Step::Fault {
                        context: id,
                        fault,
                        transition,
                    })
                }
            };
        }
        if !matches!(word, 0xe0030000 | 0xe0310000) {
            return Err("unsupported remote instruction".into());
        }
        let inputs = usize::from(word == 0xe0030000);
        if r.cpu.stack.len().saturating_sub(r.cpu.fp) < inputs
            || r.cpu.stack.len() - inputs + 1 > r.capacity
            || pc.checked_add(4).is_none()
        {
            return Err("remote transition operand capacity unavailable".into());
        }
        let transition = if inputs == 1 {
            let target = self.resident_id(*r.cpu.stack.last().unwrap());
            target.map_or(Transition::Stayed(Status::Unavailable), |target| {
                self.contexts.switch(core, target)
            })
        } else {
            self.contexts.yield_now(core)
        };
        let status = match transition {
            Transition::Stayed(status) => status,
            Transition::Transferred { .. } => Status::Success,
            Transition::Fatal(_) => return Ok(Step::Transition(transition)),
        };
        self.commit(id, inputs, &[status as u64]);
        Ok(Step::Transition(transition))
    }
}
