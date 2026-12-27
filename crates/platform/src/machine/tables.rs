//! Host-reserved, one-use table backing; guest requests never name raw storage.
use super::*;
use c1_cpu::{SharedBindings, TableBackingPlan};

#[derive(Clone, Copy)]
struct TableRef {
    context: ContextId,
    instance: InstanceId,
    domain: DomainId,
    index: usize,
}
struct Backing {
    actor: DomainId,
    table: u64,
    expected: u64,
    reserved: TableBackingPlan,
}
#[derive(Default)]
pub(super) struct Plans {
    pub(super) attached: BTreeSet<ContextId>,
    tables: BTreeMap<u64, TableRef>,
    backing: BTreeMap<u64, Backing>,
    next: u64,
}
impl Plans {
    fn key(&mut self) -> Result<u64, String> {
        let next = self
            .next
            .checked_add(1)
            .filter(|n| *n < (1 << 48))
            .ok_or("table handles exhausted")?;
        self.next = next;
        Ok(0x3100_0000_0000_0000 | next)
    }
}
impl Machine<'_> {
    /// Drop uncommitted reservations and release only the dead resident's growth leases.
    pub(super) fn release_tables(&mut self, id: ContextId) {
        if self.tables.attached.remove(&id) {
            if let Some(resident) = self.residents.get_mut(&id) {
                resident.cpu.abandon_table_growth();
            }
            self.tables.tables.retain(|_, table| table.context != id);
            self.tables
                .backing
                .retain(|_, plan| self.tables.tables.contains_key(&plan.table));
        }
    }

    pub(super) fn withdraw_tables(&mut self, owner: DomainId) {
        self.tables.backing.retain(|_, plan| plan.actor != owner);
        let retired: Vec<_> = self
            .tables
            .attached
            .iter()
            .copied()
            .filter(|id| self.residents[id].domain == owner)
            .collect();
        for id in retired {
            self.release_tables(id);
        }
    }

    /// Trusted admission only. Do not replace resources under an outstanding lease.
    pub fn attach_table_resources(
        &mut self,
        context: ContextId,
        resources: SharedBindings,
    ) -> Result<(), String> {
        if self.tables.attached.contains(&context) {
            return Err("resources already attached".into());
        }
        let r = self.residents.get_mut(&context).ok_or("missing resident")?;
        if !self.contexts.domain_live(r.domain)
            || self.contexts.state(context) != Some(State::Suspended)
        {
            return Err("resource attachment requires a live suspended context".into());
        }
        r.cpu.attach_shared_resources(resources)?;
        self.tables.attached.insert(context);
        Ok(())
    }

    /// Trusted grower setup; returned reference is not itself guest authority.
    pub fn begin_table_growth(
        &mut self,
        context: ContextId,
        index: usize,
        delta: u64,
    ) -> Result<u64, String> {
        let key = self.tables.key()?;
        let r = self.residents.get_mut(&context).ok_or("missing resident")?;
        if !self.contexts.domain_live(r.domain)
            || !matches!(
                self.contexts.state(context),
                Some(State::Running | State::Suspended)
            )
        {
            return Err("unavailable grower".into());
        }
        r.cpu.begin_table_growth(index, delta)?;
        self.tables.tables.insert(
            key,
            TableRef {
                context,
                instance: r.instance,
                domain: r.domain,
                index,
            },
        );
        Ok(key)
    }

    /// End the exact published growth episode before a new grower can reserve backing.
    pub fn finish_table_growth(&mut self, table: u64) -> Result<(), String> {
        let t = *self
            .tables
            .tables
            .get(&table)
            .ok_or("unknown table reference")?;
        self.check_table_ref(t).map_err(|_| "unavailable table")?;
        self.residents
            .get_mut(&t.context)
            .unwrap()
            .cpu
            .finish_table_growth(t.index)?;
        self.tables.tables.remove(&table);
        self.tables.backing.retain(|_, plan| plan.table != table);
        Ok(())
    }

    /// Reserve actual owned storage now; commit still rechecks rights and lifetime.
    pub fn reserve_table_backing(
        &mut self,
        actor: DomainId,
        table: u64,
        expected: u64,
        capacity: usize,
    ) -> Result<u64, String> {
        let t = *self
            .tables
            .tables
            .get(&table)
            .ok_or("unknown table reference")?;
        self.check_table_ref(t).map_err(|_| "unavailable table")?;
        if !self
            .contexts
            .permits(actor, Power::Tables, Scope::Domain(t.domain))
        {
            return Err("table authority unavailable".into());
        }
        let reserved = self.residents[&t.context]
            .cpu
            .reserve_table_backing(t.index, expected, capacity)?;
        let key = self.tables.key()?;
        self.tables.backing.insert(
            key,
            Backing {
                actor,
                table,
                expected,
                reserved,
            },
        );
        Ok(key)
    }

    fn check_table_ref(&self, t: TableRef) -> Result<(), Status> {
        let r = self.residents.get(&t.context).ok_or(Status::Unavailable)?;
        if r.instance.0 != t.instance.0
            || r.domain != t.domain
            || !self.contexts.domain_live(t.domain)
            || !matches!(
                self.contexts.state(t.context),
                Some(State::Running | State::Suspended)
            )
        {
            return Err(Status::Unavailable);
        }
        Ok(())
    }

    pub(super) fn tables_request(
        &mut self,
        id: ContextId,
        form: u16,
        args: &[u64],
    ) -> Result<u64, Status> {
        let [table, expected, backing] = args else {
            return Err(Status::Unavailable);
        };
        if form != 0x31 {
            return Err(Status::Unavailable);
        }
        let actor = self.residents.get(&id).ok_or(Status::Unavailable)?.domain;
        let t = *self.tables.tables.get(table).ok_or(Status::Unavailable)?;
        self.check_table_ref(t)?;
        if !self
            .contexts
            .permits(actor, Power::Tables, Scope::Domain(t.domain))
        {
            return Err(Status::Unavailable);
        }
        let plan = self
            .tables
            .backing
            .get_mut(backing)
            .ok_or(Status::Unavailable)?;
        if plan.actor != actor || plan.table != *table || plan.expected != *expected {
            return Err(Status::Unavailable);
        }
        self.residents[&t.context]
            .cpu
            .commit_table_backing(t.index, &mut plan.reserved)
            .map_err(|_| Status::Unavailable)?;
        self.tables.backing.remove(backing);
        Ok(0)
    }
}
