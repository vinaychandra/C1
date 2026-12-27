//! Connect a CPU's local memory indices to the owner's pages for one instruction.
//!
//! A scalar access checks the current binding every time. A copy can take several
//! steps, so the CPU keeps a ticket to the saved source bytes between steps.

use crate::ownership::{BindingId, DomainId, Ownership, Width};
use crate::ownership::{CopyError, CopyId, CopySide, CopyStart, CopyStep};
use c1_cpu::{MemoryAccess, MemoryRequest};
use c1_isa::Fault;

/// Ownership copy episode retained inside the CPU's opaque progressive state.
struct CopyContinuation {
    /// Authoritative copy identity holding the staged source and backing references.
    id: CopyId,
    /// Destination bytes already reported during writing chunks.
    written: u64,
    /// Sticky failure prevents a resumed copy from starting a new source snapshot.
    failed: Option<Fault>,
}

/// Borrow the authoritative service for one native instruction. No permissions,
/// translations or backing bytes survive this call in a CPU-local cache.
pub(super) struct Port<'a> {
    /// Exclusively borrowed service serializing access and publication.
    pub ownership: &'a mut Ownership,
    /// Resident's immutable ownership-domain identity.
    pub actor: DomainId,
    /// Local image memory index to admitted binding identity.
    pub bindings: &'a [BindingId],
}
impl MemoryAccess for Port<'_> {
    /// Release retained copy references when a CPU continuation is explicitly discarded.
    fn abandon_bulk(&mut self, state: Box<dyn std::any::Any + Send>) {
        if let Ok(c) = state.downcast::<CopyContinuation>() {
            let _ = self.ownership.abandon_copy(self.actor, c.id);
        }
    }

    /// Stage or advance an authoritative copy, reporting byte deltas while writing.
    /// Completion returns the full length; a sticky failure prevents overlapping-copy restaging.
    fn bulk_copy(
        &mut self,
        r: c1_cpu::BulkCopyRequest,
        state: &mut Option<Box<dyn std::any::Any + Send>>,
    ) -> Result<(u64, bool), Fault> {
        let error = |e| match e {
            CopyError::Access { side, fault: f, .. } => Fault {
                pc: r.pc,
                cause: f.cause,
                info0: f.address,
                info1: f.info1(if side == CopySide::Source {
                    r.src
                } else {
                    r.dst
                } as u32),
            },
            CopyError::Unavailable => Fault {
                pc: r.pc,
                cause: 0,
                info0: 0,
                info1: 0,
            },
        };
        if state.is_none() {
            let binding = |i| {
                self.bindings.get(i).copied().ok_or(Fault {
                    pc: r.pc,
                    cause: 0x60,
                    info0: 0,
                    info1: 0x10c59,
                })
            };
            match self
                .ownership
                .begin_copy(
                    self.actor,
                    binding(r.dst)?,
                    r.destination,
                    binding(r.src)?,
                    r.source,
                    r.len,
                )
                .map_err(error)?
            {
                CopyStart::Complete => return Ok((0, true)),
                CopyStart::Pending(id) => {
                    *state = Some(Box::new(CopyContinuation {
                        id,
                        written: 0,
                        failed: None,
                    }))
                }
            }
        }
        let c = state
            .as_mut()
            .unwrap()
            .downcast_mut::<CopyContinuation>()
            .expect("trusted copy continuation");
        if let Some(f) = &c.failed {
            return Err(f.clone());
        }
        match self.ownership.step_copy(self.actor, c.id) {
            Ok(CopyStep::Staging) => Ok((0, false)),
            Ok(CopyStep::Writing { committed }) => {
                let n = committed - c.written;
                c.written = committed;
                Ok((n, false))
            }
            Ok(CopyStep::Complete) => {
                *state = None;
                Ok((r.len, true))
            }
            Err(e) => {
                let f = error(e);
                c.failed = Some(f.clone());
                Err(f)
            }
        }
    }

    /// Write a native bulk chunk through current binding checks and preserve fault diagnostics.
    fn bulk_write(
        &mut self,
        pc: u64,
        index: usize,
        address: u64,
        bytes: &[u8],
    ) -> Result<(), Fault> {
        let binding = self.bindings.get(index).ok_or(Fault {
            pc,
            cause: 0x60,
            info0: 0,
            info1: 0x10c59,
        })?;
        self.ownership
            .write_bulk(self.actor, *binding, address, bytes)
            .map_err(|f| Fault {
                pc,
                cause: f.cause,
                info0: f.address,
                info1: f.info1(index as u32),
            })
    }

    /// Read current ordinary extent or window capacity in pages, not cached CPU size.
    fn size_pages(&self, index: usize) -> Option<u64> {
        self.ownership
            .size(self.actor, *self.bindings.get(index)?)
            .ok()
    }

    /// Translate one scalar load, store, or RMW into authoritative checks without caching rights.
    fn access(&mut self, r: MemoryRequest) -> Result<u64, Fault> {
        let binding = self.bindings.get(r.index).ok_or(Fault {
            pc: r.pc,
            cause: 0x60,
            info0: 0,
            info1: 0x10c59,
        })?;
        let width = match r.width {
            1 => Width::B1,
            2 => Width::B2,
            4 => Width::B4,
            8 => Width::B8,
            _ => unreachable!("CPU scalar width"),
        };
        let result = if let Some(operation) = r.rmw {
            use crate::ownership::Rmw as O;
            use c1_cpu::MemoryRmw as C;
            let operation = match operation {
                C::Add(v) => O::Add(v),
                C::Sub(v) => O::Sub(v),
                C::And(v) => O::And(v),
                C::Or(v) => O::Or(v),
                C::Xor(v) => O::Xor(v),
                C::Exchange(v) => O::Exchange(v),
                C::CompareExchange {
                    expected,
                    replacement,
                } => O::CompareExchange {
                    expected,
                    replacement,
                },
            };
            self.ownership
                .atomic_rmw(self.actor, *binding, r.address, r.offset, width, operation)
        } else if let Some(value) = r.store {
            self.ownership
                .store(
                    self.actor, *binding, r.address, r.offset, width, r.atomic, value,
                )
                .map(|()| 0)
        } else {
            self.ownership
                .load(self.actor, *binding, r.address, r.offset, width, r.atomic)
        };
        result.map_err(|f| Fault {
            pc: r.pc,
            cause: f.cause,
            info0: f.address,
            info1: f.info1(r.index as u32),
        })
    }
}

/// Native bulk edge cases that must preserve ownership lifetimes and segment bounds.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ownership::{AddressWidth, Rights};
    use c1_cpu::{Config, Cpu};
    use c1_isa::{Function, Image, Memory, Ty};

    /// Build a one-word bulk fixture with three operands and a passive data segment.
    fn code(word: u32) -> Image {
        let mut i = Image {
            words: vec![word],
            ..Default::default()
        };
        let mut f = Function {
            peak: 8,
            ..Default::default()
        };
        f.sig.params = vec![Ty::I64; 3];
        i.functions.push(f);
        i.exports.insert("run".into(), 0);
        i.memories.push(Memory {
            min: 1,
            ..Default::default()
        });
        i.data_segments.push(vec![42; 32]);
        i
    }

    /// A dropped segment accepts only the empty source range at offset zero.
    #[test]
    fn dropped_segment_uses_zero_effective_length() {
        let image = code(0xc3000000);
        let mut ownership = Ownership::new(1);
        let actor = ownership.provision_domain().unwrap();
        let mem = ownership
            .create_memory(actor, AddressWidth::I32, 1, 1, false)
            .unwrap();
        let b = ownership.bind_memory(actor, mem, Rights::RW).unwrap();
        for (s, len, ok) in [(0, 0, true), (1, 0, false), (0, 1, false)] {
            let mut cpu =
                Cpu::with_external_memory(&image, "run", &[0, s, len], Config::default()).unwrap();
            cpu.drop_data_segment(0).unwrap();
            let result = cpu.step_word_with_memory(
                image.words[0],
                &mut Port {
                    ownership: &mut ownership,
                    actor,
                    bindings: &[b],
                },
            );
            assert_eq!(result.is_ok(), ok);
            if let Err(f) = result {
                assert_eq!((f.cause, f.info0, f.info1), (0x20, s, 1 << 32 | 7 << 41));
            }
        }
    }

    /// Abandoning a partial native copy releases the references that prevented page surrender.
    #[test]
    fn abandoned_native_copy_releases_page_references() {
        let image = code(0xc2000000);
        let mut ownership = Ownership::new(1);
        let actor = ownership.provision_domain().unwrap();
        let mem = ownership
            .create_memory(actor, AddressWidth::I32, 1, 1, true)
            .unwrap();
        let b = ownership.bind_memory(actor, mem, Rights::RW).unwrap();
        let mut cpu =
            Cpu::with_external_memory(&image, "run", &[1024, 0, 600], Config::default()).unwrap();
        cpu.step_word_with_memory(
            image.words[0],
            &mut Port {
                ownership: &mut ownership,
                actor,
                bindings: &[b],
            },
        )
        .unwrap();
        assert!(ownership.surrender(actor, mem, 0).is_err());
        cpu.abandon_bulk(&mut Port {
            ownership: &mut ownership,
            actor,
            bindings: &[b],
        });
        assert!(ownership.surrender(actor, mem, 0).is_ok());
    }
}
