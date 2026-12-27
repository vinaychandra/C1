use crate::ownership::{BindingId, DomainId, Ownership, Width};
use c1_cpu::{MemoryAccess, MemoryRequest};
use c1_isa::Fault;

/// Borrow the authoritative service for one native instruction. No permissions,
/// translations or backing bytes survive this call in a CPU-local cache.
pub(super) struct Port<'a> {
    pub ownership: &'a mut Ownership,
    pub actor: DomainId,
    pub bindings: &'a [BindingId],
}
impl MemoryAccess for Port<'_> {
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
