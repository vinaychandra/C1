//! Serialized teardown across dispatch, ownership, image leases, and resident CPUs.
//! Retirement withdraws access; explicit context release discards retained execution state.
use super::*;

impl Machine<'_> {
    /// Domain retirement cuts off access; explicit context release discards the resident and its
    /// pending work.
    pub(super) fn lifecycle_request(&mut self, form: u16, raw: u64) -> Status {
        match form {
            0x04 => {
                let Some(domain) = self.contexts.retirement_target(0, raw) else {
                    return Status::Unavailable;
                };
                if self.images_in_use(domain) {
                    return Status::Unavailable;
                }
                if let Some(&memory) = self.memory_domains.get(&domain)
                    && self.ownership.withdraw_domain(memory).is_err()
                {
                    return Status::Unavailable;
                }
                // Exclusive &mut Machine holds both services across preflight,
                // withdrawal and commitment; no authority change can interleave.
                let status = self.contexts.retire_domain(0, domain, Withdrawal::Complete);
                if status == Status::Success {
                    self.images_withdraw(domain);
                    self.withdraw_tables(domain);
                    self.withdraw_banks(domain);
                    self.waits
                        .retain(|id, _| self.residents[id].domain != domain);
                    self.grant_routes
                        .retain(|(sender, _), (peer, _)| *sender != domain && *peer != domain);
                }
                status
            }
            0x21 => {
                let Some(target) = self.resident_id(raw) else {
                    return Status::Unavailable;
                };
                let status = self.contexts.release_context(0, target);
                if status == Status::Success {
                    self.release_tables(target);
                    let mut resident = self.residents.remove(&target).unwrap();
                    self.retain_successor_backing(target, &mut resident.cpu);
                    if let Some((actor, bindings)) = resident.memory {
                        if let Some((ticket, _)) = self.waits.remove(&target) {
                            let _ = self.ownership.abandon_wait(actor, ticket);
                        }
                        resident.cpu.abandon_bulk(&mut memory::Port {
                            ownership: &mut self.ownership,
                            actor,
                            bindings: &bindings,
                        });
                    }
                    self.fetch_failures.retain(|(id, _)| *id != target);
                    self.repairs.retain(|_, read| read.id != target);
                }
                status
            }
            _ => Status::Unavailable,
        }
    }
}
