//! Seal an approved launch and choose the version used by future callers.
//!
//! A resolved launch keeps its image alive until the last user returns. Replacing
//! the binding never rewrites a running CPU's code. Each launch runs in a separate
//! machine with private storage; this path does not link imports or share resources.

use super::*;
use crate::admission::{Admission, Binding, Execution, Launch};
use std::rc::Rc;

/// Approved portable launch awaiting a matching native seal request.
struct Staging {
    /// Domain whose image authority governs sealing.
    owner: DomainId,
    /// Exact one-use approval paired with the staging reference.
    approval: u64,
    /// Captured package, producer, entry, and arguments.
    launch: Launch,
}
/// Sealed launch retained while bindings or resolved executions still refer to it.
struct Sealed {
    /// Domain lifetime controlling image use and retirement.
    owner: DomainId,
    /// Immutable launch selected when a new binding is created.
    launch: Launch,
    /// Outstanding resolutions keep this lease above its registry-only count.
    lease: Rc<()>,
}
/// The version a caller will receive the next time it resolves this binding.
struct Bound {
    /// Domain whose current image authority governs replacement and retirement.
    owner: DomainId,
    /// Sealed image selected by the current binding version.
    image: u64,
    /// Admission service binding carrying version and reset-epoch checks.
    binding: Binding,
    /// Prevents retirement while a resolved proposal or its execution remains live.
    lease: Rc<()>,
}
/// Protected image registry and one-use plans for private whole-launch bindings.
#[derive(Default)]
pub(super) struct Plans {
    /// Trusted producer policy and binding validation service.
    admission: Admission,
    /// Monotonic counter shared by all tagged image references.
    next: u64,
    /// Approved launches awaiting sealing.
    staging: BTreeMap<u64, Staging>,
    /// Sealed image lifetimes available for binding.
    sealed: BTreeMap<u64, Sealed>,
    /// Binding approval mapped to its exact owner and sealed image.
    plans: BTreeMap<u64, (DomainId, u64)>,
    /// Live versioned bindings indexed by guest-visible identity.
    bound: BTreeMap<u64, Bound>,
}
impl Plans {
    /// Allocate a tagged image reference without reusing an exhausted identity space.
    fn id(&mut self) -> Result<u64, Status> {
        let next = self
            .next
            .checked_add(1)
            .filter(|n| *n < (1 << 48))
            .ok_or(Status::Unavailable)?;
        self.next = next;
        Ok(0x4900_0000_0000_0000 | next)
    }
}
/// A trusted resolved proposal retains both the selected version and binding lifetime.
/// Its native execution borrows this lease, including all private return frames.
pub struct ImageResolution {
    /// Launch captured at resolution, unaffected by later binding replacement.
    launch: Launch,
    /// Keeps the selected sealed image alive through borrowed execution.
    _image: Rc<()>,
    /// Keeps the resolved binding lifetime alive through borrowed execution.
    _binding: Rc<()>,
}
impl ImageResolution {
    /// Start a separate native execution borrowing this proposal's retained leases.
    pub fn start(&self) -> Result<Execution<'_>, String> {
        self.launch.start()
    }
}
impl Machine<'_> {
    /// Domain teardown must refuse before withdrawing any other resources.
    pub(super) fn images_in_use(&self, domain: DomainId) -> bool {
        self.images
            .sealed
            .values()
            .any(|s| s.owner == domain && Rc::strong_count(&s.lease) > 1)
            || self
                .images
                .bound
                .values()
                .any(|b| b.owner == domain && Rc::strong_count(&b.lease) > 1)
    }
    /// Called only after successful serialized domain retirement and live-use preflight.
    pub(super) fn images_withdraw(&mut self, domain: DomainId) {
        self.images.staging.retain(|_, s| s.owner != domain);
        self.images.plans.retain(|_, (owner, _)| *owner != domain);
        self.images.bound.retain(|_, b| b.owner != domain);
        self.images.sealed.retain(|_, s| s.owner != domain);
    }
    /// Trusted host producer/policy access, never a guest capability.
    pub fn image_admission_mut(&mut self) -> &mut Admission {
        &mut self.images.admission
    }
    /// Capture an already-authorized exact package, producer, provider, entry and args.
    pub fn approve_image(&mut self, owner: DomainId, launch: Launch) -> Result<(u64, u64), String> {
        if !self.contexts.domain_live(owner) {
            return Err("unavailable image owner".into());
        }
        self.images.admission.bind(launch.clone())?;
        let staging = self.images.id().map_err(|_| "image IDs exhausted")?;
        let approval = self.images.id().map_err(|_| "image IDs exhausted")?;
        self.images.staging.insert(
            staging,
            Staging {
                owner,
                approval,
                launch,
            },
        );
        Ok((staging, approval))
    }
    /// This bounded instance plan permits only the sealed launch's private resources.
    pub fn approve_image_binding(&mut self, owner: DomainId, image: u64) -> Result<u64, String> {
        let sealed = self
            .images
            .sealed
            .get(&image)
            .ok_or("unknown sealed image")?;
        if sealed.owner != owner || !self.contexts.domain_live(owner) {
            return Err("foreign image owner".into());
        }
        self.images.admission.bind(sealed.launch.clone())?;
        let plan = self.images.id().map_err(|_| "image IDs exhausted")?;
        self.images.plans.insert(plan, (owner, image));
        Ok(plan)
    }
    /// Inspect the current binding version only while owner and admission epoch remain valid.
    pub fn image_binding_version(&self, binding: u64) -> Option<u64> {
        let b = self.images.bound.get(&binding)?;
        if !self.contexts.domain_live(b.owner) || b.binding.resolve().is_err() {
            return None;
        }
        Some(b.binding.version())
    }
    /// Host-only resolution; the returned proposal exposes no mutable image or CPU.
    pub fn resolve_image_binding(&self, binding: u64) -> Result<ImageResolution, String> {
        let b = self
            .images
            .bound
            .get(&binding)
            .ok_or("unknown image binding")?;
        if !self.contexts.domain_live(b.owner) {
            return Err("retired image owner".into());
        }
        let s = self.images.sealed.get(&b.image).ok_or("retired image")?;
        Ok(ImageResolution {
            launch: b.binding.resolve()?,
            _image: s.lease.clone(),
            _binding: b.lease.clone(),
        })
    }
    /// Seal, bind, replace, or retire after live authority and outstanding-lease checks.
    pub(super) fn images_request(
        &mut self,
        id: ContextId,
        form: u16,
        args: &[u64],
    ) -> Result<u64, Status> {
        let actor = self.residents.get(&id).ok_or(Status::Unavailable)?.domain;
        match (form, args) {
            (0x10, [staging, approval]) => {
                let p = self
                    .images
                    .staging
                    .get(staging)
                    .ok_or(Status::Unavailable)?;
                if p.approval != *approval
                    || !self
                        .contexts
                        .permits(actor, Power::Images, Scope::Domain(p.owner))
                {
                    return Err(Status::Unavailable);
                }
                self.images
                    .admission
                    .bind(p.launch.clone())
                    .map_err(|_| Status::Unavailable)?;
                let image = self.images.id()?;
                let p = self.images.staging.remove(staging).unwrap();
                self.images.sealed.insert(
                    image,
                    Sealed {
                        owner: p.owner,
                        launch: p.launch,
                        lease: Rc::new(()),
                    },
                );
                Ok(image)
            }
            (0x11, [domain, image, plan]) => {
                let (owner, approved) = *self.images.plans.get(plan).ok_or(Status::Unavailable)?;
                if owner.raw() != *domain
                    || approved != *image
                    || !self
                        .contexts
                        .permits(actor, Power::Images, Scope::Domain(owner))
                {
                    return Err(Status::Unavailable);
                }
                let s = self.images.sealed.get(image).ok_or(Status::Unavailable)?;
                let binding = self
                    .images
                    .admission
                    .bind(s.launch.clone())
                    .map_err(|_| Status::Unavailable)?;
                let handle = self.images.id()?;
                self.images.bound.insert(
                    handle,
                    Bound {
                        owner,
                        image: *image,
                        binding,
                        lease: Rc::new(()),
                    },
                );
                self.images.plans.remove(plan);
                Ok(handle)
            }
            (0x12, [handle, expected, replacement]) => {
                let b = self
                    .images
                    .bound
                    .get_mut(handle)
                    .ok_or(Status::Unavailable)?;
                let s = self
                    .images
                    .sealed
                    .get(replacement)
                    .ok_or(Status::Unavailable)?;
                if b.binding.version() != *expected
                    || b.owner != s.owner
                    || !self
                        .contexts
                        .permits(actor, Power::Images, Scope::Domain(b.owner))
                {
                    return Err(Status::Unavailable);
                }
                self.images
                    .admission
                    .replace(&mut b.binding, s.launch.clone())
                    .map_err(|_| Status::Unavailable)?;
                b.image = *replacement;
                Ok(0)
            }
            (0x13, [object]) => {
                if let Some(b) = self.images.bound.get(object) {
                    if !self
                        .contexts
                        .permits(actor, Power::Images, Scope::Domain(b.owner))
                        || Rc::strong_count(&b.lease) != 1
                        || b.binding.resolve().is_err()
                    {
                        return Err(Status::Unavailable);
                    }
                    self.images.bound.remove(object);
                    return Ok(0);
                }
                let s = self.images.sealed.get(object).ok_or(Status::Unavailable)?;
                if !self
                    .contexts
                    .permits(actor, Power::Images, Scope::Domain(s.owner))
                    || Rc::strong_count(&s.lease) != 1
                    || self.images.bound.values().any(|b| b.image == *object)
                {
                    return Err(Status::Unavailable);
                }
                self.images
                    .admission
                    .bind(s.launch.clone())
                    .map_err(|_| Status::Unavailable)?;
                self.images.sealed.remove(object);
                self.images.plans.retain(|_, (_, image)| image != object);
                Ok(0)
            }
            _ => Err(Status::Unavailable),
        }
    }
}
