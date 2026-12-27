//! Trusted backing installation; no guest instruction can set stack limits.
use super::*;

impl Cpu<'_> {
    /// Return published operand and control capacities, both measured in bytes.
    pub fn stack_limits(&self) -> (usize, usize) {
        (self.operand_limit * 8, self.control_limit)
    }

    /// Recompute an entry deficit from immutable code and protected call state.
    /// A TRAP carrying an overflow cause is not an entry-capacity check.
    pub fn entry_stack_deficit(&self) -> Option<(u64, u64)> {
        if self.result.is_some() || self.physical_stop.is_some() || self.depth != self.frames.len()
        {
            return None;
        }
        let word = *self.image.words.get(usize::try_from(self.pc / 4).ok()?)?;
        if !self.pc.is_multiple_of(4)
            || !c1_isa::validate_encoding(word, self.pc, self.config.features, &self.image.records)
        {
            return None;
        }
        let op = word >> 24;
        let ordinary = matches!(op, 0x18 | 0x1a | 0x1c);
        if !ordinary && !matches!(op, 0x57..=0x59) {
            return None;
        }
        let pair = usize::from(matches!(op, 0x1a | 0x59)) * 2;
        let target = if pair != 0 {
            self.stack_target().ok()?
        } else if matches!(op, 0x1c | 0x58) {
            let address = (self.pc & !7) as i128 + (((word << 8) as i32 >> 8) as i128) * 8;
            let raw = *self.image.records.get(&u64::try_from(address).ok()?)?;
            usize::try_from(raw).ok()?
        } else {
            (word & 0xffffff) as usize
        };
        let function = self.image.functions.get(target)?;
        let params = function.sig.params.len();
        self.need(params.checked_add(pair)?).ok()?;
        let base = if ordinary {
            self.stack.len().checked_sub(params + pair)?
        } else {
            self.fp
        };
        let fault = self.preflight(target, base, ordinary).err()?;
        (fault.cause == 0x30).then_some((fault.info0, fault.info1))
    }

    /// Reserve append-only backing before publishing either architectural limit.
    /// Existing slot/frame indexes, values and pending call identity remain intact.
    pub fn extend_stack_backing(
        &mut self,
        operand_bytes: usize,
        control_bytes: usize,
    ) -> Result<(), &'static str> {
        let (old_operand, old_control) = self.stack_limits();
        if !operand_bytes.is_multiple_of(8)
            || !control_bytes.is_multiple_of(8)
            || operand_bytes < old_operand
            || control_bytes < old_control
            || operand_bytes > 8 * 1024 * 1024
            || control_bytes > 8 * 1024 * 1024
        {
            return Err("invalid stack extent");
        }
        let (operand, control) = self.entry_stack_deficit().ok_or("not an entry deficit")?;
        if u64::try_from(operand_bytes - old_operand).map_err(|_| "extent overflow")? < operand
            || u64::try_from(control_bytes - old_control).map_err(|_| "extent overflow")? < control
        {
            return Err("insufficient backing");
        }
        self.stack
            .try_reserve((operand_bytes / 8).saturating_sub(self.stack.len()))
            .map_err(|_| "operand allocation failed")?;
        self.frames
            .try_reserve((control_bytes / 24).saturating_sub(self.frames.len()))
            .map_err(|_| "control allocation failed")?;
        self.operand_limit = operand_bytes / 8;
        self.control_limit = control_bytes;
        self.config.operand_bytes = operand_bytes;
        self.config.control_bytes = control_bytes;
        Ok(())
    }
}

/// Entry-fault recovery must preserve arguments and the checked tail-call identity.
#[cfg(test)]
mod tests {
    use super::*;
    use c1_isa::{Function, Signature, Ty};

    /// All entry forms retry after sufficient backing without consuming their call operands.
    #[test]
    fn local_extended_and_stack_entries_preserve_operands_and_tail_identity() {
        for (word, pair, tail) in [
            (0x18000001, false, false),
            (0x1c000002, false, false),
            (0x1a000000, true, false),
            (0x57000001, false, true),
            (0x58000002, false, true),
            (0x59000000, true, true),
        ] {
            let mut image = Image {
                words: vec![0x23000000, word, 0x16000001],
                ..Default::default()
            };
            image.records.insert(16, 1);
            image.functions = vec![
                Function {
                    sig: Signature {
                        params: vec![Ty::I64],
                        results: vec![Ty::I64],
                    },
                    peak: 2,
                    ..Default::default()
                },
                Function {
                    entry: 8,
                    sig: Signature {
                        params: vec![Ty::I64],
                        results: vec![Ty::I64],
                    },
                    peak: 4,
                    ..Default::default()
                },
            ];
            image.exports.insert("run".into(), 0);
            let mut cpu = Cpu::with_config(
                &image,
                "run",
                &[42],
                Config {
                    operand_bytes: 24,
                    control_bytes: 0,
                    bindings: vec![1],
                    ..Default::default()
                },
            )
            .unwrap();
            if pair {
                cpu.step().unwrap();
            } else {
                cpu.pc = 4;
            }
            let before = cpu.stack.clone();
            let fault = cpu.step().unwrap_err();
            assert_eq!(fault.cause, 0x30);
            assert_eq!(
                cpu.entry_stack_deficit(),
                Some((16, if tail { 0 } else { 24 }))
            );
            assert!(cpu.extend_stack_backing(32, 24).is_err());
            assert_eq!(cpu.stack_limits(), (24, 0));
            cpu.extend_stack_backing(40, 24).unwrap();
            assert_eq!(cpu.stack, before);
            assert_eq!((cpu.pc, cpu.fp, cpu.depth), (4, 0, 0));
            cpu.step().unwrap();
            if tail {
                assert_eq!(cpu.stack, before);
                assert_eq!(
                    cpu.tail_target,
                    Some((1, if pair { Some((1, 1)) } else { None }))
                );
            } else {
                assert_eq!(cpu.stack, [42]);
                assert_eq!(cpu.frames, [(8, 0, 0)]);
            }
        }
    }
}
