//! Protected, one-use native context creation plans. Guest operands are identities,
//! never pointers to mutable descriptors, images, argument bundles or stacks.
use super::*;

/// Exact private worker initialization retained behind a one-use owner approval.
struct Plan<'a> {
    /// Context service approval consumed at publication.
    approval: ApprovalId,
    /// Owner lifetime captured from the approving resident.
    owner: DomainId,
    /// Approved entry, argument, stack tokens, role, and feature manifest.
    spec: ContextSpec,
    /// Preflighted CPU that becomes the new resident without reconstruction.
    cpu: Cpu<'a>,
    /// Admitted native image borrowed for the new resident's lifetime.
    image: &'a Image,
    /// Operand capacity in eight-byte slots.
    capacity: usize,
    /// Enabled CPU instruction features.
    features: u64,
}
/// Pending creations indexed by the context service's raw approval identity.
#[derive(Default)]
pub(super) struct Plans<'a> {
    /// Initialized plans retained on refusal and removed on successful creation.
    pending: BTreeMap<u64, Plan<'a>>,
}

impl<'a> Machine<'a> {
    /// Trusted admission invoked on behalf of the currently running owner. This
    /// captures the exact executable, typed arguments and independently validated
    /// CPU stack capacities before minting its one-shot owner approval. Only
    /// ordinary workers with private instance storage are supported here.
    pub fn approve_creation(
        &mut self,
        spec: ContextSpec,
        image: &'a Image,
        export: &str,
        args: &[u64],
        config: Config,
    ) -> Result<ApprovalId, String> {
        let current = self.contexts.current(0).ok_or("no running owner")?;
        let owner = self
            .residents
            .get(&current)
            .ok_or("no owner resident")?
            .domain;
        if spec.role != Role::Worker
            || config.control_bytes == 0
            || config.operand_bytes == 0
            || image.required & !spec.features != 0
            || spec.features & !config.features != 0
        {
            return Err("unsupported role or feature manifest".into());
        }
        let capacity = config.operand_bytes / 8;
        let features = config.features;
        let cpu = Cpu::with_config(image, export, args, config)?;
        let approval = self
            .contexts
            .approve_context(0, spec.clone())
            .map_err(|s| format!("{s:?}"))?;
        self.creation.pending.insert(
            approval.raw(),
            Plan {
                approval,
                owner,
                spec,
                cpu,
                image,
                capacity,
                features,
            },
        );
        Ok(approval)
    }

    /// Match every operand to the approved plan. A terminated resident still owns its stack token
    /// until release.
    pub(super) fn create_request(&mut self, args: &[u64]) -> Result<ContextId, Status> {
        let [domain, entry, arguments, stacks, approval] = args else {
            return Err(Status::Unavailable);
        };
        let plan = self
            .creation
            .pending
            .get(approval)
            .ok_or(Status::Unavailable)?;
        if (*domain, *entry, *arguments, *stacks)
            != (
                plan.owner.raw(),
                plan.spec.entry,
                plan.spec.arguments,
                plan.spec.stacks,
            )
            || self
                .residents
                .keys()
                .any(|id| self.contexts.stack_identity(*id) == Some(*stacks))
        {
            return Err(Status::Unavailable);
        }
        let next = self
            .next_instance
            .checked_sub(1)
            .ok_or(Status::Unavailable)?;
        // Contexts checks current authority, owner lifetime, fresh approval and
        // exclusive stacks. No fallible validation remains after publication.
        let id = self.contexts.create_context(0, plan.approval)?;
        let plan = self.creation.pending.remove(approval).unwrap();
        let instance = InstanceId(self.next_instance);
        self.next_instance = next;
        self.residents.insert(
            id,
            Resident {
                memory: None,
                cpu: plan.cpu,
                instance,
                image: plan.image,
                domain: plan.owner,
                capacity: plan.capacity,
                features: plan.features,
                role: plan.spec.role,
            },
        );
        Ok(id)
    }
}
