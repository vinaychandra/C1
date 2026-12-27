# Wasm CPU — Draft 2 design log

**Resume here:** **§14a — Review closeout candidate C1 as a whole.** See `DRAFT2-ISA.md` §§6.3–6.4, 8.5, 9.3 and 10. Accepted decisions run through §13p; candidate representations are not frozen. No feature expansion or per-field vote sequence. §12a remains historical advice. DMA details deferred.

**How to continue:** Read this log first. Default to `DRAFT1.md` logic wherever `DRAFT2.md` has not superseded it. Do not walk through prior decisions for reapproval. Raise only a concrete simplification, conflict, or material unresolved CPU design issue. Discuss one decision at a time: explain why it matters, compare concrete options, recommend one with trade-offs, then ask the designer. Record proposals, objections, decisions and rationale here as the discussion proceeds. Mark proposals as proposals until accepted. Reconcile affected sections and move the resume pointer. Settle the major architecture before encodings, layouts and tuning. Keep the review focused on CPU architecture. Discuss translator and runtime implementation only when it changes the hardware contract; do not turn software-only choices into architecture questions.

**New-chat handoff:** Read `DRAFT2.md` completely, in chunks through EOF if needed. This is the authoritative decision log. Keep replies brief and opinionated. Ask only the current question; do not infer approval from a recommendation. Prefer a small, consistent CPU contract over standardizing OS policy. Preserve `DRAFT1.md` unchanged.

**Review focus:** Stay on the ISA and observable CPU guarantees. Do not ask for microarchitecture choices. Defer DMA implementation details and peripheral layout unless they block a core guarantee. Prioritize simplicity, consistency, privacy and performance. Use Wasm validation and trusted translation for static guarantees. Keep software policy out of hardware; enforce current authority in hardware. Prefer restrictive defaults when later tightening would break compatibility. Update this file after every discussion and decision, including the resume pointer.

**Fault-handling checkpoint:** New faults without a live handler terminate the faulting context (05n.1). Domain software replaces the handler (05n.2). An interrupted recovery terminates its worker (05o); pending faults not yet accepted survive (05p). 05q rules out resuming Wasm traps. Under 05r hardware enforces safe restart; software chooses whether to retry. 05s excludes retry after revocation. 05t retires the faulting context after a non-retryable fault; replacement uses ordinary creation. 05u leaves the worker suspended and eligible for ordinary scheduling after approval; the handler continues.

**Review discipline:** Before recommending, test the strongest counterexample and the option of adding no guarantee. Explain the decisive cost or objection briefly. Distinguish protection failures from application mistakes. Change a recommendation for a stated reason, not merely because it was questioned.

## Design direction

C1 targets general-purpose computing, including an operating system and applications written for Wasm. References to a first MCU in the decision history describe an implementation option, not the architectural target.

Portable input is standard Wasm. The working starting point from Draft 1 is validated translation to fixed 32-bit instructions, a 64-bit stack machine without general-purpose architectural registers, uniform untagged slots, separate operand and control stacks, in-place parameters, function-entry capacity checks and a module context pointer (MCP). Retain these unless a concrete reason emerges to change them.

**Working principle:** Wasm defines computation. Ownership defines authority. The kernel manages resources. Hardware enforces the boundaries. The device owner chooses which translators to trust; neither the manufacturer nor the running kernel has the final say.

Resolve what can be proven statically during translation. Prefer a few composable operations, but keep common execution paths efficient. Separate core ISA, system architecture, Wasm execution ABI, platform contracts and implementation choices. A software-supported Wasm feature need not have its own instruction.

## Privacy requirement

Others, **including the kernel**, need the owner's authorization to read a domain's private code or memory. Scheduling a program does not confer that authorization. The kernel may force reclamation, but hardware must ensure the old contents are cleared before anyone else can access the reclaimed storage. Reclamation is not a way to obtain a readable snapshot. Revocation, outstanding accesses, caches, DMA, reset and identity reuse must respect that guarantee. Mechanisms remain open.

The goal is confidentiality even against a hostile kernel, not protection against termination or denial of service. Protecting RAM alone is insufficient: a kernel that can inspect stacks, change a saved PC, replace code or substitute bindings could extract the same secrets. We need to define what execution integrity is guaranteed and how trust is established. No claims yet about trusted user I/O, physical attacks, side channels or persistent storage.

## 01 — Unit of ownership (decided)

**Choose an independent hardware protection domain.** A domain is an identity under which code executes and resources can be owned. It can encompass multiple Wasm module instances and multiple execution contexts. It may represent firmware, an application, a library, a driver, a service or the kernel. A bare-metal system can start with one domain. Hardware need not define a process model.

| Concept | Question answered |
| --- | --- |
| Module instance (MCP) | Which Wasm instance's resources are in use? |
| Execution context | Where and with what state does execution resume? |
| Domain | Whose authority is being exercised? |

A module change need not change ownership. Domain identity must not be forgeable by writing an arbitrary identifier. `DID` is shorthand, not a decision about a register or encoding. Domain creation, transitions, destruction and reuse are open.

**Alternatives considered:** One owner per module forces isolation at ordinary library boundaries. A process owner ties the CPU to an OS abstraction. Pure capabilities make possession central rather than ownership and raise propagation and revocation questions. Explicit grants or capabilities remain candidates for sharing.

## 02 — Privilege and trust (open)

### 02a — Can the kernel choose what runs as an existing domain? (decided)

**Choose B. The domain controls what runs; the kernel controls when it runs.** The kernel may schedule, suspend, resume or terminate a context. Scheduling confers no right to inspect or modify its private state.

Example: the kernel cannot load a password manager's private bytes. Can it create a thread in that domain at a PC of its choosing, or edit a suspended thread to copy those bytes to a shared buffer? Either power would defeat confidentiality.

- **Kernel-chosen entry:** simple scheduling and debugging, but the kernel must be trusted with private contents indirectly.
- **Domain-authorized entry (chosen):** the kernel may schedule a protected continuation or request a new execution at an entry authorized by the domain, subject to its caller and argument rules. It cannot invent a PC, stack, module binding or execution state under another domain's identity. A request does not itself confer authority. This costs flexibility for debuggers, thread creation and trap emulation.

This settles policy, not hardware modes. How the first trusted entry is established at creation is a separate question. Protecting later entry alone cannot establish authenticity.

### 02b — Must scheduling and memory reclamation authority always belong to the same domain? (decided in 12b)

- **A — One system role:** a single kernel domain holds both powers. Simple to authorize, but a scheduler can also force destruction of private memory.
- **B — Independent powers (earlier provisional choice):** a system can assign both to one kernel or separate them. A scheduler alone can pause a context but cannot reclaim its pages. This requires separate authorization checks and coordination if the roles are split. Neither power grants access to private contents.

**C — System-defined grouping (chosen, 12b):** enforce authority and safety per operation. Neither combined nor separate permissions are mandatory. Examples of distinct powers below assume a system providing that split.

Design constraint: avoid a proliferation of domains before the first application runs. Separate permissions must not require separate domains. A domain is a trust boundary, not a service registration.

This does not require separate services, transferable capabilities or a particular permission encoding. Draft 1 §08a's reliance on the translator alone to restrict system instructions cannot constrain a hostile kernel already authorized to execute them.

### 02c — Should the first system boot with one firmware/kernel domain holding both powers? (decided)

**Choose A.** Start with a single firmware/kernel domain holding all necessary management privileges. Further separation is optional. Split by trust boundary, not by service. Prefer a few broad authorities over one permission per instruction; execution, memory, devices and domain lifecycle were examples, not a settled list.

- **A — One system domain by default (chosen):** scheduler and memory manager can be ordinary modules in the same domain. No cross-domain calls between them. A compromise of that domain exposes both management powers, but neither bypasses application ownership.
- **B — Split from boot:** isolate the scheduler from the memory manager immediately, at the cost of another domain and a coordination interface before applications run.

This is a first-system default, not a fixed domain count or a decision to trust the kernel to authenticate application code. A separate application needs its own domain for privacy from the kernel.

### 02d — May a domain grant management authority it does not hold? (decided)

- **A — Independent grant power:** a domain manager can assign powers it does not exercise directly. Flexible, but it could create a helper with powers it lacks and ask the helper to act for it.
- **B — No amplification (chosen):** after initial boot provisioning, any grant must be within the grantor's own authority and resource scope. Creating a domain alone confers no power to mint privileges. A scheduler cannot equip a new domain with memory management authority unless it holds that authority itself. A separate authority holder would have to supply that grant.

Under 13b, current possession within scope suffices for delegation; no separate delegation permission. See 02f–02h for timing and revocation. Management grants never substitute for owner consent to read private data.

### 02e — Does creating a domain give the creator lasting control over it? (decided)

- **A — Creator hierarchy:** creation implicitly gives the parent lifecycle control, such as the right to terminate the child. Convenient for group cleanup, but requires rules for descendants when a parent exits.
- **B — Independent domains (chosen):** no hardware parent-child hierarchy. Creation alone grants no continuing control. Lifecycle operations require appropriate management authority. A launcher can exit without affecting a service it started. Software may track groups for cleanup, but must have authority to act on them.

Neither option lets the creator read private contents. Domain lifetime and the lifetime of any delegated grants are distinct questions.

### 02f — Can a running domain gain new management privileges? (decided)

- **A — Set a ceiling before first execution (chosen):** management authority may never exceed the initial set and scope. A scheduler created without reclamation authority cannot acquire it later under that identity. Use a separately authorized service or start a replacement domain. This simplifies review but can require a restart or state handoff.
- **B — Allow later expansion:** an authorized grantor can offer additional powers within 02d, accepted by the recipient. Supports live role changes but requires rules for when running and suspended contexts gain authority.

This concerns administrative powers only, not receiving more RAM or owner-authorized access to a shared buffer. Reducing or revoking authority remains a separate question.

### 02g — Can a domain permanently surrender its own management privileges? (decided)

- **A — No voluntary reduction:** keep the initial powers or start a less privileged replacement. Simpler state, but a domain retains setup-only authority unless replaced.
- **B — Irreversible domain-wide surrender (chosen):** a service that has finished creating worker domains can give up creation authority without restarting. Once effective, the drop applies to every context, including suspended ones. The domain can no longer exercise or grant that power; restoring an old context cannot restore it. This requires a current domain-wide authority check and can strand the system if the last holder drops an essential power.

Together with 02f, this makes the current authority set a possible implementation of the ceiling. No encoding is chosen. See 02h for the consequence for prior grants.

### 02h — Can another domain forcibly remove a management privilege while the target continues running? (decided)

- **A — No forced reduction in place (chosen):** after first execution, only the domain itself may narrow its management powers. Suspension is not an exception. An authorized manager can instead terminate the domain and replace it with a less privileged one. This avoids a separate power to edit another domain's authority and unexpected partial loss of a role, at the cost of interruption and possibly lost private state.
- **B — Authorized external reduction:** allow a designated manager to permanently remove selected powers without replacing the target. Preserves service continuity where the target can handle denial. Requires rules for who may revoke and when in-flight operations and suspended contexts observe the change. Creation alone grants no such right (02e).

This is not about revoking access to shared memory, reclaiming resources, or terminating a domain. Those are distinct from changing a live domain's management powers.

Consequence of 02e–02h: a management power already installed in another running domain is independent. The grantor's surrender or termination cannot strip it. Stopping a compromised grantor therefore does not contain all prior delegates. See 13b for delegation eligibility.

## 03 — Memory ownership (open)

### 03a — Domain-owned memory objects and launch requirements (decided)

The designer asked how a process can know its memory is correctly set up without auditing physical mappings. The original region/block question conflated the application contract with its implementation. Prefer one stable contract across contiguous and paged machines.

**Choose C — domain-owned memory objects.** A domain owns memory objects. Wasm linear memories are their application-facing representation. Reuse Draft 1 §05c's single authoritative descriptor per linear memory. A module-local index is a binding, not an identity. Multiple modules in the same domain can bind the same private object. No new application-visible address space. The translator records required properties from a trusted launch policy, not a kernel promise. Ordinary Wasm validation and the absence of the Wasm `shared` flag do not imply exclusive access.

Example: memory 0 must be private to this domain; memory 1 is an explicitly authorized I/O buffer. A protected launch path checks the actual objects against the intended code's requirements before any application instruction (including start) executes. Reject a substituted or externally accessible object in slot 0. While private, no change of backing, new binding or stale alias may expose its bytes. Reclamation must invalidate access and clear before reuse, never silently substitute memory. See 03b–03i for sharing and revocation.

The guarantee is conditional on authentic code and requirements, protected bindings, and hardware enforcement over *all* physical paths. A translator alone cannot prove absence of aliases or future remapping. Draft 1 §§05h, 22b trusted the platform for alias safety; a hostile kernel cannot be that authority. Stacks and contexts require protection too, not exposure as Wasm linear memories. External attestation is separate from a local execution precondition.

### 03a.1 — Preventing a hostile kernel from aliasing private backing (decided)

The designer identified a gap: the kernel might map A's frame into B's page table. An object descriptor or one-time translation check is insufficient. A mapping must not create authority. The same attack exists with overlapping contiguous descriptors.

- **A — Checked updates (chosen):** the kernel proposes backing but cannot directly edit active mappings. Hardware enforces checks before any mapping is installed, changed or activated, including root replacement. Protect descriptors, mapping structures, roots and physical allocation records against bypass via physical writes or DMA. Bind storage exclusively to an object and offset; reject conflicting backing before publication. Authorized sharing uses the original object, not a second claim.
- **B — Checked use (not chosen):** treat kernel mappings as untrusted hints. Before use, validate the physical backing against protected object and offset records as well as binding permissions. Cache verified translations only with safe invalidation. This permits kernel-managed tables but is more complex on translation misses.

Both need enforcement for raw physical and device accesses. Before reuse, block new accesses, invalidate old translations, drain outstanding accesses and clear the storage. The first core needs page mapping for IPC (03j); contiguous backing is an implementation choice (03k).

### 03b — Whole-page sharing of Wasm linear memory (decided)

- **A — Lifetime privacy (earlier recommendation):** an object satisfying a private requirement may never grant another domain access. A separate object may permit owner-authorized sharing without being shared initially. Write output directly there or copy selected bytes. Costs a copy if data is already in private memory. Reclamation and clearing end the old object's lifetime; reuse creates a new identity.
- **B — Initially private:** the owner may later grant access to the same object. This can avoid copies for existing buffers but every module using it must account for a later change in visibility. An initial privacy check alone gives no lifetime guarantee.

The designer wants IPC without mandatory staging copies, including buffers already in a private heap. Creating another object later does not solve this. Wasm memory indices are static: a predeclared memory or runtime handles can support dedicated buffers; silently rebinding a live memory risks violating its identity.

**Earlier proposal — B with byte-range grants.** A grant is a restricted view of the original object, not another ownership claim. A base and length can protect an exact buffer without per-byte metadata. A runtime handle could avoid new Wasm indices. Lifetime-private requirements still bind; CPU stacks and protected metadata are not exportable.

**Choose B with whole-page grants.** Ordinary linear memory starts owner-only. The owner may dynamically grant access to one or more aligned 64 KiB Wasm pages without transferring ownership or predeclaring a separate memory. No sub-page grants. The designer proposed 64 KiB for predictable permission boundaries and modest page counts (16,384 pages/GiB). Grant an existing run of whole Wasm pages by object, first page and count. Never round a byte request outward. The recipient can access every byte of each granted page within its rights, regardless of message length. Use dedicated pages for large buffers or reusable queues per trust boundary. Copy small or unaligned data when unrelated bytes occupy the same page. Do not expose stale contents. This gives up arbitrary heap-buffer zero-copy. It does not require physical paging or prove faster access than bounded views; compare before making performance claims. Define synchronization, revocation and safe reuse separately.

### 03c — Implicit delegation of page access (decided)

- **A — Implicit delegation (chosen):** any holder of a valid page grant may pass on the same or fewer rights over the same or fewer pages within that grant. No DELEGATE bit or fresh owner approval. Ownership stays with the original domain. Each derived grant remains subject to the original grant's validity.
- **B — Explicit delegation (not chosen):** a separate DELEGATE permission could restrict direct access to live pages, but a compromised intermediary could still proxy reads and writes within its authority. Prefer simplicity over this restriction. Direct-only grants were also considered.

The designer noted that a reader can already forward copies, so forcing copies for IPC may add cost without protecting disclosed bytes. A copy does not itself grant future reads or direct writes to the original. Section 02d's no-amplification principle fits delegation but does not by itself make every permission transferable. Unlike independent management powers, borrowed page access must not outlive the owner's grant.

### 03d — What is the unit of revocation? (decided)

- **A — Original grant only (chosen):** all delegations retain the original grant identity. Only the owner can revoke the grant. If A grants B access and B delegates to C, A revokes the original grant to end both permissions. B cannot unilaterally cut off C. No intermediate ancestry needed for this rule. Use separate original grants for independent lifetimes. Reissuing a grant to B lets B delegate again.
- **B — Branch revocation:** B can revoke C and all grants derived through C while keeping B's own access. Useful for short-lived subcontractors; requires tracking intermediate dependencies or equivalent enforcement.

Revocation affects only access derived from the revoked grant. Independent grants survive that revocation. Permanent owner termination expires all its original grants and their derivatives (12n). Terminating only an intermediary does not revoke earlier delegations to surviving recipients. Forced reclamation of the backing remains a separate operation under 03a.1.

### 03e — When does revocation complete? (decided)

Example: a recipient has a queued write when the owner revokes the grant and wants to reuse the page. A stale write must not land in the next message.

- **A — Synchronous completion (chosen):** on successful return no access or delegation can use the revoked grant, cached permissions are ineffective, and outstanding accesses under it have completed or been safely cancelled. This includes device accesses if authorized through that grant. Reuse needs no second wait for this grant. Completion may stall; pending or failed revocation is not success. This does not require freezing the entire CPU.
- **B — Asynchronous completion:** return a pending result after blocking new uses, then signal safe completion separately. Allows overlap with other work but requires tracking pending grants and waiting before reuse.

Neither model withdraws data already read or cancels independent grants over the same pages. Timing and failure handling remain open.

### 03f — How does a recipient address shared pages? (decided)

Wasm memory indices are static, but grants arrive dynamically. Example: a filesystem receives a read grant and wants to inspect its first byte without copying the page.

- **A — Recipient-bound handle (not chosen for data access):** explicit accessors take an opaque handle and offset. Avoids stale window offsets but requires grant-aware code.
- **B — Predeclared window (chosen):** map received pages into a designated Wasm linear memory using hardware-checked updates under 03a.1. Ordinary Wasm loads and stores target the window subject to the recipient's rights. No parallel family of grant-specific data instructions. This platform extension does not silently replace an ordinary memory. Senders still share existing pages. Grant identifiers may still be used for management.

The first core needs a way to resolve window offsets to borrowed backing even if ordinary memories are contiguous. See 03j for the common mapping model.

### 03g — May hardware reuse a revoked window slot before the recipient releases it? (decided)

Example: a receiver saves an offset, is suspended, and the owner revokes the grant. If another grant automatically occupies the same slot, a resumed store could corrupt an unrelated buffer. Ordinary offsets carry no grant identity.

- **A — Automatic reuse:** simplifies slot recycling but requires software to tolerate unrelated mappings appearing under live offsets.
- **B — Reserve until explicit recipient release (chosen):** on completion, revocation leaves the slot inaccessible and visibly revoked, rather than silently substituting another grant. Access traps. The receiver must retire old offsets before releasing the slot for reuse. This reserves only window address space, not the old physical pages, and never delays owner revocation. After reuse, stale offsets remain a software lifetime issue.

### 03h — Should a revoked window access raise a distinct trap or a generic memory fault? (decided)

The designer wants recipients to be able to tell what happened. Retaining the slot prevents silent substitution, but does not by itself communicate the reason for a fault.

- **A — Distinct revocation cause (chosen):** an access denied because the slot was revoked reports `GRANT_REVOKED` at the fault, distinguishable from a bad offset or permission error. Lets the recipient runtime identify interrupted IPC without a second lookup. Adds a trap cause; delivery and recovery policy are separate.
- **B — Generic memory fault:** fewer causes, but diagnosing revocation requires inspecting slot state, which can change after the fault.

This is synchronous discovery on access, not an interrupt when an idle mapping is revoked. Proactive notification is a separate IPC question.

### 03i — Can the recipient release a live window mapping without waiting for owner revocation? (decided)

Example: a filesystem finishes a write but the sender never revokes. If release requires prior revocation, senders can tie up the receiver's window slots indefinitely.

- **A — Allow local release (chosen):** after retiring references, the recipient can release its own mapped or revoked slot without owner cooperation. Successful release leaves the slot available. This does not revoke the original grant, affect other recipients, or tell the owner that all access has ended.
- **B — Require prior revocation:** only revoked slots can be released. One fewer transition, but the receiver depends on the sender to recover window space.

### 03j — Should IPC windows and future paged linear memories use the same mapping model? (decided)

Even on a contiguous-only first core for ordinary memory, adjacent window pages can come from unrelated owners. A single physical base plus offset cannot represent that window.

- **A — Separate IPC mechanism:** a dedicated table of borrowed ranges, independent of future paging. Attractive for a few grants; creates a separate translation path to maintain.
- **B — Common page mapping model (chosen):** use the same logical page-to-backing lookup for windows and ordinary paged memories. Borrowed mappings additionally depend on grant validity, rights and slot state. A small flat window table suffices initially; no commitment to hierarchical tables, demand paging or a particular cache. Per-page entries can cost more than one range entry for a long grant. This decision does not require scattered backing for ordinary memories on the first core.

### 03k — Is contiguous backing a distinct architectural mode? (decided)

- **A — Explicit contiguous and paged modes:** retain Draft 1 §05d. Software can request a base-plus-offset layout but must handle failure to find a contiguous range or grow it in place.
- **B — One logical page model (chosen):** every linear memory is an ordered sequence of 64 KiB logical pages. Wasm still uses byte offsets. Hardware may encode a contiguous run with a single base and count, using base-plus-offset access without a page-table read. An MCU may require contiguous backing for ordinary memory; growth may still fail. Software cannot infer physical contiguity for DMA. No requirement for transparent migration or fallback to scattered backing.

### 03l — May a designated IPC window contain locally owned pages as well as borrowed pages? (decided)

03f already establishes designated recipient windows. 03j–03k unify translation but do not require identical lifetime rules. Sharing a page out of ordinary memory does not make it borrowed in the sender.

- **A — Borrowed pages only (chosen):** ordinary memory holds owned pages; window slots are available, mapped to a grant, or revoked. A filesystem keeps its own queue state in ordinary memory and accesses client buffers in the window. The memory index tells software where revocation can occur. Code spanning both must use distinct memory indices.
- **B — Mixed window:** allow local pages beside borrowed ones in the designated window. A service can address its queue state and client buffers through one index, but must distinguish slot kinds for allocation, release and fault handling. Ordinary memory still cannot be silently rebound.

### 03m — Should an IPC window have fixed capacity at instantiation or be growable at runtime? (decided)

Window capacity counts addressable slots, not active grants or physical RAM allocated to the receiver. An empty slot has no data backing but may cost mapping metadata. Mapping or releasing a grant changes occupancy, not capacity.

- **A — Fixed per instance (chosen):** agree on capacity at instantiation, not a universal hardware size. `memory.size` reports capacity in pages; positive `memory.grow` fails. Mapping, revocation and release change slot state without resizing. A full window forces the service to release slots or defer requests. Predictable metadata budget and no resize operation.
- **B — Growable:** allow a service to request more empty slots under resource limits without moving existing offsets. Handles bursts but requires resize and failure semantics. Adding inaccessible slots is not ordinary Wasm `memory.grow`, which adds zero-initialized accessible bytes.

### 03n — Can the kernel forcibly reclaim individual pages from a live ordinary memory? (decided)

Clearing protects the former owner's confidentiality, not the integrity of a still-running application. An in-bounds page containing authorization state must not silently become zeroes or unrelated data. IPC windows explicitly permit revoked holes; ordinary Wasm memory does not. §12o permits a separate opt-in owner surrender extension, never forced loss.

- **A — Preserve live contents (chosen):** the kernel can deny growth or force termination before destructive reclamation, but cannot discard a page while the owner continues using that memory. This limits recovery under memory pressure. Voluntary release and content-preserving eviction are separate questions.
- **B — Allow forced page loss:** mark the page inaccessible, fault on access and require explicit recovery before reuse by the application. Finer-grained reclamation, but ordinary programs need a platform-specific failure model for in-bounds data loss.

Both require invalidating affected grants and mappings, draining outstanding accesses and clearing storage before reassignment. This decision does not grant a memory manager scheduling powers; coordination with an authorized lifecycle manager may be necessary.

### 03n.1 — Who enforces the reclamation precondition? (decided)

The designer asks whether this can be software policy alone. Software selects the victim and sequences termination and cleanup. A kernel convention alone cannot protect integrity against the hostile kernel in our threat model: it could suspend the owner, clear a page, then resume the owner. Suspension is not termination.

**Chosen:** software decides and sequences termination and reclamation. Hardware enforces the precondition through 03a.1's protected mapping authority. Without an owner-authorized release, reject destructive changes to live ordinary backing. Enable forced teardown only after protected state makes the old domain identity permanently non-resumable, including saved contexts. This need not be a CPU-managed kill-and-scrub operation or a check on every load. Existing grant invalidation, draining and clearing rules still apply.

### Physical backing alternatives (deferred)

Ownership must apply to physical RAM across all access paths, including aliases and DMA, and cover private stacks and saved state outside Wasm linear memory. A Wasm growth page need not be an ownership unit.

- **A — Contiguous physical regions:** each region has a base, length and owner. A domain can own several. Compact for a few contiguous allocations, including small stacks. Many scattered allocations increase range lookup and splitting costs.
- **B — Fixed-size physical blocks:** use the physical block number to index ownership metadata. Predictable lookup and easy reassignment of scattered blocks, at the cost of per-block metadata and rounding small allocations up to whole blocks.

This does not decide alignment, block size, sharing granularity, or whether Wasm linear memories support paging. Compare Draft 1 §§05d–05f and 22a–22b.

## 04 — Code and launch integrity (open)

### 04a — What must be authenticated before a domain runs as a particular application? (decided)

An authentic Wasm module can still disclose private data if the kernel substitutes a different recipient for a sensitive import with the same signature. Wasm validation checks types, not the intended recipient. This is distinct from 02a's protection of execution after launch.

- **A — Code only:** authenticate the module and leave all compatible bindings to the kernel. Simple, but applications must independently verify sensitive dependencies or trust the kernel for their selection.
- **B — Code plus launch requirements (chosen):** bind the intended code to a trusted policy covering security-sensitive imports, entry and resource requirements, including 03a's privacy conditions. The kernel proposes concrete bindings; the protected launch path rejects mismatches before any start code runs. Pin only what matters; a policy may allow interchangeable providers. Costs policy metadata and checks. Enforce the same constraints on later rebinding. Software interprets policy; hardware protects the approved result against substitution.

### 04b — Who may approve a change to an application's trusted launch requirements? (decided)

Example: an application permits storage providers A or B; the device owner wants B only, or instead wants a local provider C. The kernel is not automatically the device owner's trusted representative.

- **A — Joint constraints (chosen):** the authenticated application package sets minimum requirements. Trusted device-owner policy may narrow the permitted choices or refuse launch, never silently widen them. B is allowed; C requires a revised application contract. The device owner remains free to run modified code or a modified contract under a distinct application identity. Selecting a provider within the original contract does not itself revise that contract. Neither side can grant authority the platform lacks.
- **B — Deployment authority may replace requirements:** an independently trusted device owner or administrator can explicitly approve C without a revised application package. More flexible, but a verifier must distinguish that deployment from the original application contract.

Policy approval is separate from how the approval is authenticated, who translates code, and how the launch path is protected.

### 04c — Should application identity follow the Wasm package or the exact translated image? (decided)

Example: an approved translator update changes native instructions without changing the Wasm or launch contract. Application identity here is distinct from a particular running domain's identity and grants.

- **A — Portable identity (chosen):** identify the authenticated Wasm package and its security contract. Separately verify that the exact native image and metadata came from that package through an approved translation path. A translator update need not rename the application. A cached image or off-device firmware build still needs trustworthy provenance; a kernel-supplied label is insufficient. Application, executable and domain identities are distinct. Running the same package in two domains gives neither access to the other's resources.
- **B — Image-specific identity:** bind the contract to the exact translated image and metadata. Straightforward to pin a firmware build, but recompilation may change application identity. Pinning the image does not prove translation correctness.

### 04d — Must translation run on the target CPU? (decided)

Draft 1 §15 assumes firmware prepared off-device. A target-only rule would require a trusted translator on the MCU or a separate bootstrap exception.

- **A — Permit either location (chosen):** start with pretranslated firmware on the first MCU. The protected launch path checks an approved build's authenticated binding between package identity, exact executable and metadata, target compatibility and applicable translation policy. It still checks actual launch bindings locally. This trusts the approved build process for translation correctness; authentication alone cannot prove it. Per 04h the standalone system also provides local software translation; the CPU need not parse Wasm.
- **B — Require on-device translation:** accept the portable package and translate in a protected local environment. Avoid trusting an external translator, at the cost of device resources and a bootstrap path. A kernel-controlled translator is insufficient.

### 04e — Can the running kernel authorize a new translator on its own? (decided)

If the kernel can approve its own translator, it can produce altered native code under an authentic package identity. Authenticating the package alone cannot detect that substitution.

- **A — Protected owner policy (chosen):** the device owner's policy authorizes translators or build authorities subject to the application contract. The kernel can deliver an update but cannot authorize it by itself. The manufacturer may supply defaults but must not have permanent exclusive control. This needs a trusted provisioning and update path outside ordinary kernel control, not necessarily a permanent extra domain.
- **B — Kernel approval:** simpler toolchain updates, but the kernel is trusted for code integrity on every new launch. Incompatible with the hostile-kernel guarantee unless translation correctness is independently established.

**Owner inspection (04b–04e).** An app may disallow memory inspection. The device owner can still authorize a different translator to produce a version with inspection built in, without the publisher's or manufacturer's approval. Changing the privacy contract gives that version a distinct application identity. The translator update alone grants no access to an existing protected domain. This is an owner choice about what to run, not a kernel privilege or an external production debugger (§12f).

How to implement the protected policy and whether to authorize individual builds or a release authority remain open.

### 04f — When may the first MCU admit new executable images? (decided)

Admission approves an exact executable and its protected metadata. Launch creates an instance and checks its actual bindings and resources. These need not happen at the same time.

- **A — Boot-only admission (rejected):** simpler verifier lifetime, but forces the user to predeclare a closed set of programs or reboot to add one.
- **B — Runtime admission (chosen from the first MCU):** users must be able to run previously unknown programs after boot, without a boot-time allowlist of applications or a reboot. Boot establishes the protected admission path and owner policy, not the full application set. A protected verifier checks and publishes executable bytes and metadata without a substitution window. Per-instance launch checks still apply.

04d still permits an approved external build for each new program. A standalone device accepting raw `.wasm` without external help needs a local translation path. Runtime admission does not permit unchecked native words or require a JIT.

### 04g — May previously unknown, unsigned Wasm run without a trusted publisher? (decided)

Admission for isolated execution is not an endorsement of the publisher. A protected path can bind the exact submitted package and requirements to a fresh launch without proving who authored them.

- **A — Allow isolated execution under owner policy (chosen):** require validation and approved translation, but not a publisher credential for unprivileged execution. No management authority or access to existing private resources by default. Reject unsatisfied launch requirements; never accept self-asserted publisher identity or silently substitute a different package for one requested by the owner.
- **B — Require recognized publisher or explicit per-package owner approval:** not mandatory in hardware. An owner may impose this stricter policy.

### 04h — Must the first MCU accept raw `.wasm` offline without an external translator? (decided)

04f–04g settle runtime admission and publisher policy, not where translation must be available. This revisits 04d's first-MCU default, not the native instruction format.

- **A — Require local translation for the standalone system (chosen):** boot pretranslated firmware including an approved, protected software translator. Validate and translate unfamiliar supported `.wasm` at load time without a host or network. Costs firmware space, working RAM and startup time. No hardware Wasm parser, JIT or permanently resident translator required. Approved pretranslated images remain valid.
- **B — Permit an external-only first MCU:** admit new pretranslated images at runtime, including builds from unsigned Wasm. Smaller firmware, but a raw file alone is insufficient when offline.

### 04i — Where is the local translator isolated from the kernel? (decided)

Example: a hostile kernel modifies the translator's working state or swaps output between validation and publication. Protecting translator code alone is insufficient. Both options require stable input and a protected handoff of the exact resulting code and metadata. Translation does not authorize a launch or grant management privileges to an application.

- **A — Dedicated protected domain (chosen):** run an owner-approved translator as an ordinary Wasm domain, on demand if desired, with narrowly scoped executable-production authority. Reuse protected memory, stacks and contexts; no special translation mode. The kernel schedules it but cannot impersonate it. Costs a domain setup and a cross-domain handoff. This is a concrete trust boundary under 02c, not a requirement to split every service.
- **B — Protected firmware routine:** enter a trusted routine without a separate domain. Avoid domain setup but require another way to isolate scratch memory, entry, interruption and return from the kernel. Read-only firmware alone is not enough.

### 04j — How does translation output become immutable? (decided)

Example: the translator finishes an image and exits. The image must remain usable independently of its working memory. Neither the translator nor the kernel may patch published instructions, operand records or immutable metadata. Mutable per-instance state stays separate. Publication alone does not authorize launch.

- **A — Seal individual code objects in place (chosen):** construct each object in dedicated, non-executable staging storage. Before publishing, exclude writers including DMA, drain pending writes and synchronize instruction visibility. Publish only complete, immutable instructions, operand records and associated immutable metadata. No unsealing or patching, even by the translator. Each object can outlive the translator. Avoids a second full buffer but requires suitable final storage up front and a protected state transition.
- **B — Protected copy:** build in private scratch memory, then copy the verified output from a stable source into protected final storage. Flexible placement, but may require both copies at once. A partial copy must never be executable.

**Runtime replacement (chosen):** seal a code version, not a running domain. Authorized software may publish additional objects through 04f's admission path. A protected binding may redirect future calls after checking approved origin, target identity and calling contract. Existing frames and saved continuations retain old code until no references can reach it. Untrusted runtimes may submit generated Wasm but cannot self-authorize arbitrary native instructions. JIT compatibility does not require an optimizing JIT on the first core. Object granularity and dispatch details remain open.

### 04k — Must every call use a replaceable binding? (decided)

If a sealed caller directly targets a local function, updating a separate binding cannot change that call. Draft 1 §04l already distinguishes direct local calls from instance-aware bindings.

- **A — Universal binding:** all future calls can pick up an approved replacement without rebuilding callers. Uniform semantics, but even fixed local calls depend on mutable target lookup unless optimized safely.
- **B — Selective binding (chosen):** the trusted translator may emit fixed direct calls within a sealed object and use protected bindings where independent replacement is needed. Fixed callers keep their original target. A JIT that needs to redirect them must publish a replacement caller or group. No patching of sealed instructions.

## 05 — Execution contexts (open)

### 05a — Is a context bound to one domain for life? (decided)

Draft 1 §08g.1 allows ordinary module calls into OS services. Changing module within a domain is still an ordinary call. Crossing a domain boundary must not expose the caller's private stacks or grant the callee control over the saved continuation.

- **A — Fixed domain per context (chosen):** every context and its protected operand and call stacks belong to one domain for life. An authorized synchronous cross-domain import suspends the caller and runs a service-owned context. Same-domain calls retain the ordinary call path. A direct handoff can avoid a scheduler round trip. Service contexts can be reused; the transport and scheduling mechanism remain open.
- **B — One context crosses domains:** carry the logical call through a protected domain transition. Switch to isolated stacks and protect the return state at each crossing, including nested calls, traps and cancellation. Natural synchronous nesting, but more transition state to secure.

**Wasm-specific challenge from the designer:** a validated Wasm callee has its own locals and operand stack discipline. A normal call switches to the callee's module bindings; an integer offset is not a pointer into the caller's private memory. Sharing physical stack storage does not by itself expose older frames. This weakens the argument that separate contexts are necessary. Bounds checks alone do not enforce domain authority: an in-bounds operation using the wrong grant authority can disclose data, and system instructions or trap handlers must never expose suspended frames.

**Refinement of B (not chosen):** reuse the physical stack pair behind a protected call gate, isolating live frames and switching authority with the module. Both designs can present the same Wasm import. The lifecycle costs below outweigh the unmeasured potential savings for the first core.

**Failure-case review:** keep the trust boundary explicit at binding time and define service failure; don't expose physical stack layout to applications. A direct protected handoff can switch to a reusable service context without a message queue or a dedicated thread per request. No measured performance advantage yet for either design.

- **Termination:** A calls B, B calls C, C is suspended, then B is destroyed. A shared chain embeds a return into dead B. Keeping old code alive (04j) does not keep B's authority alive (03n.1). Need to abort the chain, unwind to a protected boundary, or defer destruction. Separate contexts can invalidate B's reply path and report failure to A without unwinding C's stack. Both must reject late replies and avoid promising rollback of completed effects.
- **Resource isolation:** a legitimate deep caller can leave too little stack for B; B can consume what remains. Separate stack budgets uncouple the two. Conversely, A → B → A can deadlock if A's only context is waiting. A needs a callback policy (reject, controlled re-entry or another context); queueing alone does not break a cycle.
- **Both designs:** Draft 1 §§08j, 09d, 20a and 22b rely on trusted software for saved state. The descriptor points to stack backing; it does not contain the frames. Protect both, including physical/DMA paths. A structurally valid descriptor is not proof of authority to resume. For a mixed stack, exposing even a service's own fault state must not expose older domains' frames. Tail calls (§§04h, 20m) reuse a return record, so security bookkeeping must not assume a new frame on each crossing.

### 05b — Can an incoming request re-enter a waiting context? (decided)

Example: A calls B while updating a data structure. B calls an authorized export of A before returning. The callback is a new request, not the reply A was waiting for. Queueing it behind A's blocked context can deadlock.

- **A — Separate ready context (chosen):** an incoming request cannot re-enter a context waiting for a reply. A can offer another ready context, or the synchronous callback fails as unavailable if the only possible receiver is blocked waiting for B. No automatic thread creation or general hardware cycle detection. This protects the waiting stack, not shared domain data; A must synchronize if it accepts concurrent requests.
- **B — Controlled re-entry:** A explicitly permits nested callback execution on its own waiting context. Saves an extra stack but requires nesting limits and rules for handling an early reply, cancellation and failure while the callback is active.

### 05c — Is RPC dispatch part of the CPU architecture? (decided)

The designer challenged the premise of choosing between worker and service addressing. Both are RPC implementation choices. A filesystem may use a dedicated receiver, a queue or a worker pool. None needs to be visible to the ISA.

- **Software RPC (chosen):** keep the ordinary import interface of 05a. A local stub can implement the call using grants, an authorized peer and protected suspension/resumption. Service names, routing, worker selection, queues, reply matching and callback policy belong to the runtime/ABI. The runtime must honor 05b. Protect endpoint identity and data against kernel substitution; a wakeup alone is not proof of a reply. Hardware enforces access, valid entry and continuation integrity, not RPC methods. No dedicated RPC instruction required. Efficient notification and handoff remain open.
- **Hardware dispatch (earlier framing, parked):** targeting a specific context simplifies direct handoff but couples callers to workers; targeting a service abstracts workers but requires a dispatch contract. Revisit only if a concrete safety or performance requirement warrants it.

### 05d — How is a suspended context represented to the scheduler? (decided)

02a already rules out kernel-selected register contents. The open choice is where the authoritative saved state lives. A previously valid snapshot must not let the scheduler rewind a context after it has resumed and progressed.

- **A — One protected context object (chosen):** the scheduler uses an opaque reference to select the object, not a register image. It cannot read, edit, duplicate, export or fabricate saved state. Only the current suspended continuation can resume, once per suspension. The object can live in protected RAM; no dedicated CPU register bank per context is required.
- **B — Opaque exported snapshot:** the scheduler may store and resubmit an unreadable, tamper-protected image. Requires independent freshness and single-use checks to prevent replay. Useful if protected storage is scarce.

### 05e — Is the location of suspended state visible to software? (decided)

An interrupt suspends A. The scheduler chooses B rather than returning to A. Draft 1 §§10l–10r required an explicit `CONTEXT.SAVE` before reusing a frozen bank, with a missing-save trap.

- **A — Transparent preservation (chosen):** once A is suspended, scheduling B requires no separate save request. Hardware may retain A in a private register bank or write it to protected RAM, but must preserve A before reusing its storage. No architectural `CONTEXT.SAVE`, software-visible frozen state or missing-save trap. A switch may incur save latency; actual hardware faults still require handling.
- **B — Explicit save:** expose the frozen state and require the scheduler to request a spill before certain switches. Software can choose when to pay that cost but must track an implementation detail without being allowed to inspect the saved state.

### 05f — Is a voluntary context switch an all-or-nothing handoff for ordinary target errors? (decided)

The scheduler is itself running in a context. If it chooses a target that has already terminated, the CPU needs a defined place to report failure.

- **A — Checked handoff (chosen):** `CONTEXT.SWITCH target` checks the caller's scheduling authority and target eligibility before committing the outgoing suspension. On ordinary rejection, the caller retains control. On success, automatically preserve the caller with a continuation after the switch and activate the target. This is one architectural transition, not a single-cycle requirement. Physical save failures remain separate.
- **B — Transfer via a dispatcher:** suspend the outgoing context first and enter a designated dispatcher context to handle selection and failure. Useful for centralizing policy but requires a fallback context and another transition even when the scheduler already selected a valid target.

### 05g — How can an unprivileged context yield without choosing who runs next? (decided)

Example: the scheduler switches to A. A submits an RPC request and wants to yield while awaiting a reply. A has no general scheduling authority. Yielding does not prove the reply is ready; the runtime must recheck its condition.

- **A — Restricted handoff (chosen):** an unprivileged schedulable context may `YIELD` only to a scheduler continuation designated by protected configuration. Reuse 05f's checked transfer; when resumed, A continues after the yield. No arbitrary target, general scheduling privilege or guarantee of blocking. The reason stays in software. This does not require a distinct opcode.
- **B — Scheduling trap:** route a voluntary yield through general trap entry and let trusted dispatch software reach the scheduler. Reuses trap routing but must distinguish a completed yield from a retryable fault and avoid exposing private context state.

### 05h — Can a context end itself irreversibly? (decided)

Example: a worker finishes and returns control to the scheduler. A hostile scheduler tries to resume it. Ending one worker must not destroy the domain or its other contexts.

- **A — Terminal handoff (chosen; clarified by 13e):** an ordinary worker’s unprivileged `EXIT` irreversibly retires the current context without saving a continuation. Use the designated scheduler route with 12e’s mandatory fallback. Hardware rejects later attempts to resume it. The domain and its other contexts are not terminated. Software coordinates cleanup. No separate opcode implied.
- **B — Exit by convention:** report completion and yield. The runtime must keep a safe exit stub and its state available to handle unwanted resumptions until an authorized manager retires the context. No new handoff semantics, but no independent guarantee that the context has ended.

### 05i — Does the CPU distinguish ready from blocked contexts? (decided)

05g settles that yielding alone does not guarantee blocking. If a scheduler resumes a worker before an RPC reply arrives, the runtime must verify the reply rather than treat resumption as success.

- **A — Software wait policy (chosen):** the only architectural execution states are `RUNNING`, `SUSPENDED` and `TERMINATED`. Software distinguishes ready, sleeping and waiting within the suspended set. A premature resume continues at the protected PC; the runtime rechecks its condition. Construction and destruction are resource lifecycle operations. Efficient sleep still needs a race-free notification protocol, not a hardware blocked state.
- **B — Hardware wait state:** allow a context to prevent even an authorized scheduler from resuming it until a specified event. This can avoid premature resumes but adds event, cancellation and wakeup rules. It still cannot authenticate an RPC response.

### 05i.1 — Creation and first execution (decided)

The designer identified a lifecycle gap before fault handling. Distinguish a request for resources, authorization of initial state and scheduling. Under 02a the kernel can supply resources and request creation, but cannot invent a PC, stack contents or module binding. The approved launch contract authorizes the first entry; an existing domain controls additional entries and argument rules. Hardware enforces the resulting protected state. Which actor submits a creation operation is an ABI detail unless it changes authority.

- **A — Create suspended (chosen):** build privately and publish only a fully initialized context with domain, entry, checked arguments, protected stacks and required bindings in place. Failure publishes nothing. `SUSPENDED` holds either an authorized initial entry or a saved continuation. `CONTEXT.SWITCH` activates both; first activation consumes the initial entry once. Preserve Wasm start-function ordering. No fourth execution state or separate start operation.
- **B — Visible `CREATED` state:** incremental preparation is useful in software but need not expose a partially initialized architectural object.
- **C — Create and run immediately:** convenient for immediate launch but couples creation to scheduling authority and requires handling the outgoing context.

### 05i.2 — Who authorizes additional contexts inside a live domain? (decided)

02a already excludes arbitrary kernel entry. The first context follows the approved launch contract. For additional contexts, distinguish authorization from the kernel supplying resources or scheduling a published context. A callable export alone is not permission to spawn a worker.

- **A — Per-context authorization (chosen):** the owning domain explicitly authorizes each additional context. Software may batch requests or prepare suspended workers in advance. A scheduler cannot replay one authorization to create multiple workers. If all workers are busy, an external manager may request another but cannot independently create one.
- **B — Standing authorization:** the domain may explicitly permit an external manager to create workers at a designated entry within defined limits. Supports scaling without a running worker, but requires enforceable limits, argument rules and a way to withdraw the standing permission.

### 05i.3 — How does the creator specify initial execution state? (decided)

Example: start a worker with an `i32` job identifier. Resource allocation and protected stack backing are separate from who constructs the initial frame.

- **A — Function entry (chosen):** the domain supplies an authorized function in that domain and matching arguments. Reuse validated call semantics and entry capacity checks to establish a fresh root activation on protected stacks. No caller-supplied raw PC, return address or arbitrary frame image. A trusted start stub can implement this; no new variable-arity CPU instruction is implied.
- **B — Prepared frame:** an authorized runtime builds the initial stack image. Flexible for custom runtimes, but the protected launch path must establish that the image is valid for the entry and cannot be modified after validation.

Normal root return exits the context (05v); software delivers any results before exit.

### 05i.4 — How are protected stack resources provisioned? (decided)

The domain requests capacity, software supplies backing within its resource policy, and hardware enforces exclusive protected use. The 64 KiB linear-memory sharing unit need not be the allocation unit for CPU stacks.

- **A — Dedicated resident pair (chosen):** reserve protected operand and call stacks before publishing each context, with independently configurable capacities and hardware-enforced bounds. Keep the backing while suspended. If a later call exceeds capacity, trap before modifying either stack. Predictable, but idle workers tie up RAM. Recovery or explicit expansion after overflow is a separate question.
- **B — On-demand backing:** start small and add protected storage from a pool as needed. Saves RAM for shallow stacks, but a normal call may require allocation; exhaustion and safe recovery cannot depend on the very stack that ran out.

**Designer concern:** how can a sub-64 KiB stack grow, and can software handle that entirely? A dedicated stack need not consume a whole page. For example, use disjoint slices of a protected stack-only arena for contexts in one domain. No ordinary linear-memory alias or grant may expose it. A slice can grow in place only into unused adjacent storage. Draft 1 §§04h, 08j store physical frame pointers and bounds, so relocation is not a blind copy. Software cannot inspect or rebase protected frames under 05d.

**Expansion (updated by 08b and 12j):** software chooses initial capacities and allocation policy. Live extension is optional and limited to checked overflow recovery. Without live resizing, increasing capacity requires a new context, not resuming the old call chain. Compiler-managed stacks in linear memory are separate.

### 05j — Who handles synchronous faults involving private state first? (decided)

Example: a filesystem accesses a revoked IPC slot. `GRANT_REVOKED` identifies the fault (03h), but the scheduler has no need to see the faulting PC, offset or operands. Draft 1 §20a's saved-state inspection cannot simply carry over under 02a and 05d.

- **A — Domain first (chosen):** deliver synchronous application faults directly to an authorized handler in the faulting domain. No scheduler handoff or disclosure of private execution state is required. The handler may request OS help explicitly. This does not authorize arbitrary edits to the interrupted context.
- **B — Scheduler first:** suspend and notify the scheduler using an opaque context reference and minimal event information. Keep private details protected for the domain. Reuses the scheduler path but adds a handoff for faults the domain can resolve alone.

Scope: synchronous application faults, not device interrupts, fatal hardware failures or the mechanism for returning from a handler. Handler resources and fallback are separate from the routing decision.

### 05k — Where does a domain fault handler execute? (decided)

Stack overflow delivery cannot assume spare space on the exhausted stack. Fault entry must not depend on allocating memory or on an ordinary worker being idle.

- **A — Separate pre-provisioned context (chosen):** a domain opting into recovery provides a protected handler context with its own stack pair. Suspend the faulting context and activate the handler through a restricted same-domain handoff. Reuses 05d–05i.4; the handler gains no general scheduling authority. Costs an additional context and needs a fallback if the handler is unavailable or faults.
- **B — Reserved stack space in the faulting context:** keep emergency capacity out of reach of ordinary calls. No separate context, but every participating stack pair needs a reserve and hardware must enforce special entry and return bounds.

This does not require a handler per worker. A busy handler, a fault in the handler and recovery authority remain separate questions.

### 05l — What happens when no local handler is registered? (decided)

Example: a worker faults halfway through updating a shared queue. Terminating it does not undo its writes or release software locks.

- **A — Terminate only the faulting context (chosen):** reuse 05h's terminal handoff without exposing private fault details. Siblings remain eligible to run and domain resources remain intact. A runtime requiring coordinated shutdown must register a handler or isolate the work in a separate domain.
- **B — Terminate the domain:** prevents siblings from continuing on potentially inconsistent private state, but any unhandled worker fault can take down unrelated work. Requires coordinated retirement of all contexts and still cannot undo external effects.

### 05m — What if the registered handler is already busy? (decided)

Even on one core, H may be preempted while handling A's fault. B then faults with the same registered handler H. This is not a fault in H itself.

- **A — Preserve B's fault for later delivery (chosen):** keep B suspended with a protected pending fault. B cannot resume past or retry the fault before disposition. When H is available, the fault can be delivered without re-entering H. A pending record per faulting context avoids a hardware queue; selection and fairness can remain software policy. Requires storage and rules for handler loss.
- **B — Treat busy as unhandled:** terminate B under 05l. Less state, but scheduler timing can turn a normally recoverable fault into termination. A runtime needing guaranteed availability must provision independent handlers or serialize execution.

**05i clarification:** Unlike a yielded worker, B cannot generally recheck a software condition on resume. Retrying a `GRANT_REVOKED` load after slot release and reuse could read a different sender's data. Keep B `SUSPENDED` but reject ordinary activation under 05f while its fault is unresolved, whether H is busy or already handling B. This is a protected eligibility rule, not a general wait state. Domain software could scan its known contexts for pending faults when H finishes; no hardware ordering, queue or progress guarantee.

### 05n — What if the active handler itself faults? (decided)

H overflows its own stack while handling A. Pending delivery to H cannot help: H would have to recover itself before it could accept another fault. Assume no independent fallback handler.

- **A — Terminate only H (chosen):** treat H's own fault as unhandled under 05l. No recursive entry or special domain-wide shutdown. Unrelated workers remain eligible even if H left shared recovery data inconsistent. A and other unresolved contexts remain protected against ordinary resume under 05m; their eventual disposition after handler loss is separate.
- **B — Terminate the domain:** stop siblings from using potentially inconsistent state after handler failure, at the cost of losing unrelated work and requiring coordinated shutdown. Does not undo prior effects.

### 05n.1 — What happens to a new fault after handler loss? (decided)

The designer accepts 05n A in principle but asks what happens if another worker faults afterward. A terminated handler cannot become available again. A stale registration must not activate a reused context.

- **A — Treat a dead target as absent (chosen):** if B faults after H terminates and no valid handler is registered, terminate only B under 05l. A valid replacement handles subsequent new faults normally. No waiting for replacement. Repeated faults can cost multiple workers. Only domain software installs a replacement (05n.2).
- **B — Wait for replacement:** preserve new faults for a future handler. Avoid losing workers during replacement, but unlike 05m there may be nobody left to install a handler. Requires distinguishing handler loss from no registration.

### 05n.2 — Who restarts a failed handler? (decided)

Example: H dies and B faults before a supervisor runs. Under A, B terminates. Under B, an already registered spare can handle B. Neither option resumes H or decides what to do with H's interrupted recovery.

The designer asks whether handlers should be idempotent so the CPU can restart them. Distinguish invoking the same function for a new fault from replaying interrupted recovery. Fresh Wasm locals and stacks do not undo a sent message or a held lock. Neither option implies replay. Draft 1 §§09p–09q route nested faults, not automatic restart.

- **A — Domain software replaces the handler (chosen):** keep termination irreversible (05d, 05h). Reuse the same Wasm entry in a fresh domain-authorized context (05i.2–05i.4), optionally prepared in advance. No special hardware restart policy. Requires surviving software to install the replacement; a spare costs resident stacks.
- **B — Automatic replacement for a later fault:** the domain could designate a one-shot, pre-created spare for hardware activation. Works without a surviving supervisor and respects per-context authorization, but adds protected fallback selection and exhaustion rules. Unlimited recreation from registration alone would reopen 05i.2. Never revive a retired identity.

### 05o — What if H dies before resolving A’s fault? (decided)

H sends a cancellation for A’s IPC request, then faults before recording success. A’s protected fault record cannot show whether the peer acted. Neither option undoes the cancellation or allows ordinary resume while unresolved. This concerns only the fault H accepted, not other pending faults.

- **A — Treat interrupted recovery as unhandled (chosen):** terminate A under 05l if H dies before committing a resolution. No transfer of active recovery to a replacement. Loses A even if H had made no changes. A resolution already committed stands.
- **B — Allow explicit software takeover:** preserve A suspended for a replacement handler. Software can reconcile partial effects before deciding what to do. Requires transferring recovery authority and may tie up A’s stacks indefinitely if no replacement arrives.

### 05p — What happens to faults H had not yet accepted when it died? (decided)

H dies handling A while B and C have pending faults under 05m. Unlike A, neither has begun recovery. New faults still follow 05n.1.

- **A — Treat pending faults as unhandled:** B and C become terminal when H dies. Consistent with new faults and avoids stranding workers, but couples their lifetime to H. Enforcement must invalidate outstanding recovery rights without assuming hardware can scan every context; cleanup can be deferred.
- **B — Preserve pending faults (chosen):** leave B and C suspended with their existing protected records. Domain software can register a replacement to handle them or arrange termination. No interrupted recovery to replay and no need to identify every pending worker at handler death. Without cleanup or replacement, their stacks remain reserved.

### 05q — May a handler resume a Wasm invocation after a language-defined trap? (decided)

`i32.div_s` with divisor zero traps; it produces no result. Wasm validation checks operand types, not whether the divisor is zero. A typed substitute would still change program semantics.

- **A — Preserve Wasm trap semantics (chosen):** the trapping invocation ends. Domain software can diagnose the fault or start fresh work. Code wanting a fallback checks before dividing. No result injection or PC editing for Wasm traps. This does not decide whether the containing context can be reused.
- **B — Optional nonstandard resumable traps:** let an authorized handler supply a typed result and continue at a validated successor. Supports custom recovery without an explicit branch in the program, but changes Wasm semantics and requires protected continuation rules.

Separate from retrying an implementation fault before a Wasm trap has occurred (Draft 1 §§10, 20b), or handling platform-specific `GRANT_REVOKED`.

**Designer question:** Can Wasm exceptions provide continuation? Standard `try_table` catches thrown exceptions, not traps, even with `catch_all`. A catch transfers control to a declared target; it does not resume the throw site. To continue after a failed calculation under A, guard the operation and branch to a fallback, call a helper returning a value, or explicitly throw and catch before the trap. An enclosing runtime can also handle a failed invocation without resuming it. Only B changes what happens to an already-trapping instruction in unmodified Wasm. Draft 1 §03j deferred exception support on the first core; that scope is separate. See [Wasm overview](https://webassembly.github.io/spec/core/intro/overview.html) and [exception handling rationale](https://github.com/WebAssembly/exception-handling/blob/main/proposals/exception-handling/Exceptions.md#traps).

### 05r — May software request retry of a restartable implementation fault? (decided)

Example: a valid in-bounds load encounters temporarily unavailable backing before reading any data. If the platform can restore the same backing and contents, restarting the load need not change Wasm semantics. This does not require paging or make an out-of-bounds trap retryable.

- **A — Permit checked retry (chosen):** an authorized handler may request retry only where hardware guarantees safe restart from the protected native continuation. Recheck access normally. Earlier instructions stay committed; no arbitrary PC or operand edits. Never repeat an uncertain device write. Software chooses whether to repair and retry; hardware enforces eligibility. Requires a checked recovery path, but not a retryable case on every core.
- **B — No software-requested retry:** handle transient failures internally or end the invocation. Simpler handler contract, but software cannot preserve the call chain when a repair needs its help.

See Draft 1 §§09m, 20b. No decision here on stack expansion, device recovery or `GRANT_REVOKED`.

### 05s — Is `GRANT_REVOKED` eligible for checked retry? (decided; extended to all IPC window data access faults by 12g)

A store faults on a revoked IPC slot. While reserved, the slot is inaccessible (03g). After explicit release (03i), the offset could refer to another client. Even a valid write permission on that new mapping does not establish that the old store belongs there. Software should not retire a slot while live offsets remain.

- **A — Non-retryable (chosen):** end the faulting invocation. Preserve the distinct cause for domain cleanup and reporting. Software can restart the request with a fresh grant if safe. No hardware matching of replacement grants. Loses local progress in that invocation.
- **B — Explicit replacement and retry:** let the domain authorize a new mapping for the suspended operation. Could preserve progress for a renewed buffer, but software must establish that it is the intended data and the retry must be bound to that mapping despite concurrent changes. Ordinary permission checks alone are insufficient.

### 05t — After a non-retryable fault ends an invocation, may the same worker context start fresh? (decided)

A filesystem worker traps deep inside a request. A handler reports failure. Wasm rules out continuing the invocation (05q), but does not prescribe the hardware context lifetime. This question concerns handled faults; 05l and 05o already require termination in their cases.

- **A — Retire the faulting context (chosen):** reuse terminal disposition and ordinary creation (05h, 05i.2–05i.4). A replacement can reuse safely released stack storage, not the old identity. No reset operation. Frequent faults could make replacement costly.
- **B — Reset the live context to a fresh authorized root:** retain its identity and stack allocation, discard the failed call chain and initialize a new entry. May reduce setup work, but stale scheduler references still name the worker and old fault resolutions must not affect the new invocation. Neither option rolls back shared memory.

### 05u — Does approving retry also transfer execution to the worker? (decided)

H resolves A’s restartable fault while B’s fault is pending. Both options consume the resolution once and retain A’s protected retry point. Eligibility is not a promise of successful execution: recheck access when the instruction runs.

- **A — Approve retry without switching (chosen):** clear A’s unresolved-fault restriction, leave A suspended and let H continue. H can handle B; ordinary scheduling activates A. Matches 02a and lets H finish cleanup before resolving. May add a scheduler handoff for a single fault. Once approved, A may run immediately on another core; H must finish required repairs first.
- **B — Direct return to A:** commit the resolution and hand off to A together, suspending H. Avoids a scheduler round trip on the isolated path. Requires a restricted return to the specific worker and can delay processing B. Not general scheduling authority.

### 05v — What happens when a context’s root function returns normally? (decided)

A worker computes a private result and returns. Unlike an ordinary Wasm call there is no caller frame to receive it. Distinguish the program function from the actual context root (05i.3).

- **A — Exit on root return (chosen):** use 05h’s terminal handoff. Domain software can supply a validated wrapper that calls the worker, delivers results to an authorized destination and exits. A persistent worker can loop in the wrapper. No implicit result delivery to the scheduler, special result buffer or new context state. The runtime must arrange result delivery before exit.
- **B — Retain results for collection:** protect returned values after execution ends for an authorized recipient to collect. Convenient for joining a worker but requires result lifetime, access and cleanup rules if nobody collects. No scheduler access by default.

### 05w — Should a debugger ever read protected context state directly? (decided)

A worker faults in production. The developer wants a backtrace and locals, but a live operand may hold a secret the application never intended to log. Scheduler authority alone never permits inspection (02a, 05d). Draft 1 §20a assumed trusted inspection of saved stacks; 05e no longer requires those stacks to be materialized on suspension.

- **A — Software diagnostics only (chosen for the first core):** no external debugger access to protected frames. An approved debug build can instrument calls and record selected values for authorized export. Costs execution time and storage when enabled; an uninstrumented failure may leave too little evidence. This does not limit ordinary domain-local fault reporting.
- **B — Opt-in read-only inspection:** permit a domain to authorize a specific debugger to inspect current live state of a suspended context. Useful for uninstrumented code, but requires protected consent, a consistent view and safe exclusion of stale slots. Read-only still exposes secrets. No editing or resumption authority implied.

### 05x — Is a suspended context tied to its original core? (decided)

On a future multicore machine, core 0 suspends a worker and core 1 is idle. The scheduler chooses placement; the architecture determines whether the original core is a permanent constraint. This is not migration between machines or export of private state.

- **A — Allow resumption on a compatible core (chosen):** reuse the same protected context and checked activation. Within one shared protection and coherence system, the destination must see the latest continuation, stacks, bindings and authority. Concurrent activation attempts cannot both succeed (05d). May require transferring private state retained on the old core (05e). Software may pin workers. No multicore hardware required on the first MCU.
- **B — Bind each context to one core for life:** simpler local state ownership, but an idle core cannot take over a suspended worker. Software must move work at a higher level or wait for the original core.

## 06 — Communication (open)

### 06a — Must every IPC notification be counted? (decided)

A filesystem publishes two requests in a shared queue before the receiver runs. Can one wakeup cover both? Scope: runtime IPC hints, not Wasm `memory.atomic.notify` (whose waiter count and return value the runtime must preserve), interrupt delivery or a new opcode.

- **A — Coalescible hints (chosen):** publish work before signaling. The receiver checks the queue even on a premature wake. One wake may cover both requests. Software keeps counts and must coordinate checking, registration and sleep so the last notification cannot be lost. No trusted message count in the scheduler.
- **B — Counted notifications:** retain a separate credit for each signal until consumed. Useful for semaphore-like protocols, but requires overflow and consumption rules and still does not authenticate queue entries. Software can build this over A using a synchronized counter.

Reuse 05c, 05g and 05i. Draft 1 §§13ad–13af place Wasm wait queues in software; §§11l–11n concern idle cores. Neither alone settles cross-domain signaling or its authorization.

### 06b — Does race-free IPC waiting require a dedicated CPU operation? (decided)

A receiver checks an empty queue. A sender publishes and signals before the receiver yields. If the scheduler drops the signal because the receiver is still running, work can sit indefinitely. Coalescing does not permit losing the last wakeup.

- **A — Software protocol over atomics and YIELD (chosen):** the receiver registers its intent to sleep, rechecks the queue, then yields only if still empty. A cooperating scheduler serializes signals with the decision to park: an early signal cancels parking, a later one makes the worker runnable. Recheck after resumption. Use synchronized control metadata; no scheduler access to private payloads. More software coordination, no new context state. A hostile scheduler can still deny service (02a).
- **B — Dedicated checked park and signal:** hardware atomically tests a pending indication and commits suspension relative to signaling. Could reduce software coordination but needs protected signal targeting and cancellation rules. It cannot authenticate the work or guarantee scheduling.

This concerns parking a context, not waking an idle physical core. Concrete synchronization and notification transport remain open.

### 06c — May peers use Wasm atomics directly across IPC window mappings? (decided)

06b assumes a synchronization path. A sender publishes a queue entry and atomically updates its tail in an owned page. The receiver reads that same word through a different memory and offset. Wasm validation alone cannot establish that the two bindings alias through a platform grant.

- **A — One atomic location across authorized mappings (chosen):** for memory bindings supporting shared atomic access, ordinary aligned Wasm atomic loads, stores and read-modify-write operations on the same granted bytes must obey the same atomicity and ordering as on one shared memory. Require read for loads, write for stores and both for read-modify-write. Constrains mapping and cache implementations. No new IPC atomic instructions.
- **B — Data-only windows:** disallow atomics through borrowed mappings. Use a separate synchronization service or control channel with its own ordering guarantees. Simpler window support but prevents direct atomic queue coordination through the grant.

This is about atomic data access, not software wait-queue keys or who receives a notification. A grant alone does not change a Wasm memory declaration or make unsynchronized access safe.

### 06d — Does a page grant also connect Wasm waiters across memories? (decided)

A client waits on a word in its own shared memory. A service notifies the same bytes through a distinct IPC window. 06c settles the data access, not which waiters are eligible. Wasm notify returns the number woken, unlike 06a’s coalescible IPC hint.

- **A — Keep Wasm waits scoped to the memory instance and offset (earlier recommendation):** retain Draft 1 §13ae. Different bindings to the same memory still match. A distinct window does not implicitly join the owner’s wait queue. Avoid exposing owner wait activity or consuming its wakeups through a data grant. Cross-memory peers coordinate explicitly through 06a–06b; unmodified wait/notify pairs cannot synchronize through distinct windows alone.
- **B — Extend matching across granted aliases (chosen):** match on original object and byte offset while authorized. Direct cross-window wait/notify becomes convenient, but grant holders could wake unrelated waiters and learn wake counts. Requires rules for authorization, revocation and pending waits.

Both use software queues. Neither allows slot reuse to redirect an old wait to an unrelated grant.

**Designer challenge:** the producer, consumer or both may be borrowing the page. Why require a second notification interface for the same shared data? Ownership should not decide which peer can wait for an update. Under B, a producer writes the payload, atomically publishes a changed sequence word and notifies on that word. A consumer waits only while the old value matches, then rechecks before consuming. A publication before wait registration is detected by the value check; notification alone is not durable. Use the existing Wasm interface with software coordination under 06b, not a new hardware signal. Cross-memory matching is a platform extension, not guaranteed by standard Wasm. Only participants authorized for that word should match; count disclosure and wake interference remain real. Exact rights, revocation handling and private runtime coordination are not decided here.

### 06e — May a read-only borrower notify waiters? (decided)

A reader finishes consuming a buffer. It can notify without writing, but if the owner starts waiting afterward, the notification is gone. Reliable completion needs durable state, such as a writable acknowledgement word or another software channel. A wait’s expected-value check already requires read access.

- **A — Require write access to notify (chosen):** readers can wait for updates but cannot wake other waiters or probe wake counts via notify. Reuses existing rights. A borrower needing to signal without permission to alter payload bytes needs another writable location or channel; avoid granting write to an entire payload page just for signaling.
- **B — Allow read-only notification:** useful for advisory nudges without writable storage. Also lets any reader wake other waiters and observe how many woke, even without changing the word. No guarantee of delivery to future waiters.

This is a platform authorization rule for grants, not a claim that Wasm notify stores data. Neither choice prevents spurious scheduling or makes a wake proof of completion.

### 06f — What happens to an outstanding wait when its grant is revoked? (decided)

A borrower waits indefinitely on a granted word. The owner revokes without notifying. 03h faults on access, but a sleeping waiter may never access the page again. In either option a wait still pending at revocation must not consume or be counted by later notifications. A notification or timeout that already won stands. Track the authorizing grant separately from 06d’s shared matching key.

- **A — Cancel and report `GRANT_REVOKED` (chosen):** make the waiter eligible for software scheduling and deliver the existing non-retryable fault instead of returning a normal wait result when the worker next runs. No new Wasm result code or requirement that the worker run before revocation completes. Avoids stranded waits but costs runtime coordination and ends the affected worker under 05t.
- **B — Invalidate without waking:** leave the waiter to time out or be terminated externally. Less wakeup coordination, but an indefinite wait may retain its context forever and even a finite timeout hides the cause.

This concerns pending waits only, not unsolicited interrupts for idle mappings or a hardware wait queue. Enforcement of cancellation against concurrent notification remains a separate question.

### 06g — Must revocation visit every waiter before completing? (decided)

One grant backs many waits. Logical cancellation must take effect at revocation (06f), but marking each worker runnable need not happen at that instant. Both options must order registration, notification, timeout and revocation so only one outcome wins. A stale check followed by an independent wake is insufficient.

- **A — Immediate invalidation, deferred software wakeups (chosen):** invalidate the grant once, record cancellation work reliably and let runtime software process affected waiters in batches. Even before cleanup, later notifications skip those waits without consuming their wake budget. A cooperating runtime must service cancellations without another notification or timeout. Retain enough identity to distinguish reused slots. Limits waiter-dependent work on the revocation path, but requires reliable follow-up.
- **B — Finish software wakeup bookkeeping before returning:** invalidate first, then visit all affected waits and make their workers runnable before reporting completion. Easier completion contract, but a borrower can increase the caller’s latency by registering many waits. Neither option waits for the workers to execute or moves queues into hardware.

Memory access must stop independently of scheduler cooperation. Concrete race arbitration and who is trusted to report notify counts remain open.

### 06h — Who decides which waits a notification actually satisfies? (decided)

Two borrowers wait on one word. The first grant is revoked before `notify(1)` begins, but cleanup is pending. With no other races, the second waiter must win and the result is 1. A scheduler saying it made one worker runnable is not proof: it could have picked the wrong worker or invented the count.

- **A — Trusted software decides, scheduler only schedules (chosen):** a runtime trusted by the participating domains commits wait outcomes and counts successful matches. The scheduler receives runnable hints, not authority to manufacture a successful wait or notify result. No need to grant it payload access. Requires protected coordination across domains and with revocation; no assumption of a single system-wide service.
- **B — Trust the scheduler for wait semantics too:** let its queue operations choose winners and supply counts. Potentially fewer coordination steps, but a dishonest scheduler can change application-visible results, not just delay execution. This expands trust beyond availability.

Neither choice puts queues in hardware. Ordering matches with revocation is addressed in 06i.

### 06i — Which outcome wins when notification overlaps revocation? (decided)

The runtime selects B, then the grant is revoked before B runs. Selecting a candidate is not committing a match. Consistent with 06f–06h, a pending wait loses to revocation, a completed match stands, and a later memory access still requires current authority. The open issue is when a match becomes final.

- **A — Commit before scheduling (chosen):** the trusted runtime orders the match against revocation and timeout while handling notify. Count only committed matches. If revocation wins, skip B without spending the wake budget. A match committed first remains a notification even if B runs much later. No scheduler acknowledgement or permission to access revoked bytes.
- **B — Require receiver acknowledgement:** leave the proposed match pending until B runs and accepts it. Can avoid reporting a wake that the receiver never observes, but accurate counts may block the notifier on a suspended peer and give the scheduler control over completion. Poor fit for Wasm notify.

This defines observable ordering only. A separate grant check followed by an unprotected update is not sufficient; the implementation must coordinate with the actual revocation point without letting a descheduled borrower block withdrawal.

### 06j — Should an idle core have a wait-for-interrupt operation? (decided)

After the scheduler finds no runnable work, yielding to it again does not save power. This is a physical core idle operation, not Wasm `memory.atomic.wait` or a new context state. An interrupt becoming pending between the last check and the wait must not strand work.

- **A — Authorized idle hint with a wake guarantee (chosen):** retain Draft 1 §§11l–11n in principle. An already eligible interrupt prevents sleeping; one becoming eligible during entry or sleep wakes the core. Early returns are allowed, so software rechecks. A minimal core can implement the hint as a no-op. Power policy remains implementation-defined.
- **B — Poll only in the base architecture:** the scheduler repeatedly checks for work. No idle instruction contract, but portable software cannot request low-power idle; efficient boards need a platform-specific path.

Ordinary shared-memory stores need not wake an idle core. Cross-core signaling (06k) and exact interrupt eligibility remain open, as does the implementation of 06i’s ordering guarantee.

**Designer challenge:** if an interrupt enters a kernel handler, why add `WAIT`? Interrupt delivery answers who runs when an event arrives, not when the scheduler stops executing. Under 05g–05i the last worker yields to a running scheduler; hardware cannot infer an empty software run queue. A needs only an idle request, not another wake mechanism or necessarily its own opcode. My earlier check-then-wait sketch was incomplete: a handler could run, enqueue work, clear the interrupt and return to a stale wait. Draft 1 §§11l–11n defer delivery across the final check and idle entry while eligible pending sources still prevent sleep. If the eventual interrupt-return path already supports an equivalent race-free return to idle, reuse it instead. 05e settles preservation, not external routing. Revisit encoding with §09.

### 06k — How does one core wake an idle peer? (decided)

Core 0 publishes work to core 1’s run queue just as core 1 enters idle. A shared store alone need not wake it. A periodic timer may be disabled. This concerns the platform’s multicore contract, not a new Wasm notification API.

- **A — Reuse interrupt delivery (chosen):** provide authorized software a way to pend an interrupt on the target core. Publish work before signaling; retain the pending indication across idle entry. Signals may coalesce. The target rechecks its queue. No payload or context selection in hardware. A platform interrupt controller may suffice without a dedicated CPU instruction. No peer interrupt needed on single-core systems.
- **B — Require no peer wake mechanism:** rely on polling or an unrelated interrupt. Simpler platform, but prompt scheduling then requires periodic wakeups or keeping a core running. Without either, queued work can remain stranded.

Queue synchronization and interrupt acknowledgement must prevent clearing a concurrent request without rechecking work. Detailed ordering and authorization belong with interrupt review.

## 07 — Hardware/software boundary (open)

### 07a — Should hardware recheck global indices and mutability? (decided)

Unlike a linear-memory address, the index in `global.get` or `global.set` is fixed in the instruction. Wasm validation rejects an invalid index or a write to an immutable global. Imported bindings and actual storage still need instantiation checks. Draft 1 §§07d–07e rely on this distinction.

- **A — Validate once (chosen):** trusted translation validates global uses. Trusted instantiation checks import types and mutability, sufficient storage and non-overflowing addressing. Sealed code must stay paired with a compatible instance and protected bindings. No per-access global-count or mutability check. Ordinary protection still applies.
- **B — Recheck on every access:** hardware checks the index against protected instance metadata and mutability on writes. Can catch some bad translations or binding mismatches, but requires extra metadata and does not by itself prevent use of the wrong compatible instance.

This does not settle global storage, dedicated opcodes or optimization of immutable values.

### 07b — Must every immutable numeric global occupy a slot? (decided)

Draft 1 §§07b–07c allocate a slot per global. A private immutable `i32` initialized to `42` is identical across instances. An immutable import, or a local initialized from one, can differ between instances. Immutability alone does not make a value a translation-time constant.

- **A — Permit constant substitution (chosen):** where the exact numeric value is known and identical for every instance sharing the code, the translator may replace `global.get` with a constant. Omit storage only if no binding, export or other use needs it. Avoids data loads; repeated large literals can increase code size. No mandatory optimization or change to hardware.
- **B — Require one slot per global:** keep the original index-to-slot mapping even for constants. Simpler layout and potentially smaller code, but reserves instance storage even when no runtime access is needed.

Reference identity, mutable sharing and physical layout remain separate. Do not bake instance-private values into shared code.

### 07c — Must translated global accesses preserve original Wasm indices? (decided)

If global 0 is inlined and global 1 still needs storage, keeping global 1 at slot 1 can leave a hole. Wasm indices identify declarations, not physical storage. Draft 1 §§07b, 07f fixed the two together.

- **A — Allow translator-assigned slots (chosen):** emit the chosen slot directly in translated accesses and provide the matching layout to the trusted instantiator. All instances sharing that code use the same layout, not necessarily the same values. Preserve import, export and mutable alias identity. No runtime lookup from Wasm index to slot. A simple translator may retain the original numbering.
- **B — Require original indices:** easier to derive bindings and correlate diagnostics, but interior holes can erase the RAM savings from 07b. Eliminating loads remains possible.

This concerns slot numbering only, not slot width, addressing modes or the lifetime of shared mutable storage.

### 07d — Must every stored numeric global use an 8-byte slot? (decided)

Draft 1 §07b uses uniform slots. Unlike a dynamic operand stack, a global has a fixed type and location known when translating its accesses. Two stored `i32` values can occupy 8 bytes rather than 16.

- **A — Allow naturally aligned, type-sized storage (chosen):** permit 4-byte `i32`/`f32` and 8-byte `i64`/`f64` values. Encode the location and access width statically; no runtime type tags. Saves per-instance RAM, but needs width-aware accesses and may affect instruction density. The translator can still pad for alignment. Never overwrite an adjacent value.
- **B — Require uniform 8-byte slots:** one access width and simple scaled indexing. May simplify a core with a fixed-width stack path but wastes half of each slot holding a 32-bit value.

Scope: numeric value storage, not reference or binding-pointer size, stack layout or exact instruction encoding.

### 07e — Should local and imported mutable globals use the same access path? (decided)

Within a domain, A defines a mutable counter and B imports it. A write through either instance must be visible through both. Copying the initial value is not sufficient. The translator knows which binding is imported even when the target is chosen at instantiation.

- **A — Direct locals, indirect imports (chosen):** retain Draft 1 §§07a, 07g for this case. A accesses its own storage at a fixed offset. B follows a protected binding to that same storage. Resolve re-exports at instantiation, never by following a chain at each use. Keeps local accesses cheap but requires two access patterns.
- **B — Indirect for every mutable global:** use one binding pattern even for private locals. Simplifies uniform handling but adds binding storage and a dependent lookup to ordinary local accesses unless optimized away.

Both require a live authoritative value while bound. This is not a grant of cross-domain access and does not decide pointer encoding or require dedicated global instructions.

### 07f — Must an exported mutable global keep its defining instance alive? (decided)

B still uses A’s counter after A stops executing. Closing A must not invalidate B’s binding or let it point into reused storage. Stopping execution alone is not proof that A can be reclaimed.

- **A — Require live storage, not a live instance (chosen):** retain Draft 1 §07h. The trusted runtime keeps the bound storage and necessary dependencies valid until the last binding is released. It may retain A wholesale or keep only its globals block if independent. No per-global allocation, hardware reference counting or relocation required.
- **B — Always retain A:** easier lifetime bookkeeping when the instance is one allocation, but a single counter can pin unrelated memory and dependencies. This simple implementation remains legal under A.

Scope: same-domain bindings. No implicit lifetime extension across domain destruction.

### 07g — Dedicated global instructions or reusable protected instance accesses? (decided; confirmed in 07aa)

07a–07f leave a fixed-width access at a translator-selected offset, optionally through a protected binding. Ordinary Wasm linear-memory accesses are not a safe substitute: a computed store must never overwrite a binding or reach private runtime storage. Neither option exposes native pointers to Wasm.

- **A — Dedicated global accesses (chosen):** keep Draft 1’s narrow direct and bound `GLOBAL.GET`/`GLOBAL.SET` semantics with 07c–07d layout flexibility. Reuse load/store circuitry internally. No dynamic global lookup. May duplicate functionality if other instance data needs the same operations.
- **B — General protected instance loads/stores:** use a common fixed-offset mechanism for globals and other permitted instance fields. Potentially fewer distinct operations, but the trusted translator must constrain writable fields and permitted indirections. A generic write must never become a way to rewrite a binding or control data.

07aa confirms the dedicated access boundary after reviewing tables. This concerns semantics, not opcode allocation or separate execution hardware.

### 07h — Must the first core implement table.get, table.set and table.size in hardware? (decided)

The table number is fixed, but the element index can come from input and the table can grow. Validation alone cannot remove general bounds checks. Both options protect opaque references from arbitrary linear-memory writes and check dynamic accesses against a consistent current table before committing. An indirect call may require a table lookup even without an explicit table.get in the source.

- **A — Trusted software first (not chosen):** translate to protected runtime helpers. Keeps the descriptor layout out of the ISA and can share access logic with software growth and bulk operations. Requires a safe path to protected storage; ordinary application loads are insufficient. Helper overhead may matter on indirect calls.
- **B — Dedicated checked table operations (chosen, Draft 1 §04z):** use the shared load/store unit for lookup, bounds and access. Avoid helper calls but commit hardware to a descriptor contract and coordinate it with growth. Does not itself validate call signatures.

Implement `TABLE.GET`, `TABLE.SET` and `TABLE.SIZE` in hardware on the first core. Keep `table.grow`, `table.copy`, `table.fill`, `table.init` and `elem.drop` in software. Revisit 07g if remaining helpers need general protected accesses. This does not decide call dispatch, reference encoding or growth policy.

**Designer question — what would lowering look like?** For Table32 of `funcref`, illustrative A: `LOCAL.GET $index; CALL trusted_get_table0`. The sealed call target specializes the table number, not a particular instance’s address. It consumes the index and returns one opaque `funcref`, including null, or raises the original table-bounds trap. Resolve table 0 in the caller’s instance, keep its backing and length consistent and live through the read, compare the unsigned index with the length, then load the reference with overflow-safe addressing. B: `LOCAL.GET $index; TABLE.GET 0`. Both sequences hide work; neither instruction count nor helper specialization is settled. A helper name alone does not establish a protected access path. Do not assume an ordinary Wasm load can read a descriptor or that a trusted call grants unrestricted memory access.

### 07i — How should software copy and fill table entries? (decided)

If only two destination slots remain and a copy requests three, Wasm requires a bounds trap before any destination change. Checking one element at a time is insufficient. Both choices must validate complete ranges without overflow, including zero-length boundary cases, and copy overlapping ranges as if through a temporary buffer, even when different bindings alias one table.

- **A — Reuse checked table operations (chosen):** preflight with `TABLE.SIZE`, then loop using `TABLE.GET` and `TABLE.SET` (only `SET` for fill). Copy backward when the destination starts inside the source at a higher index. Repeats element checks but grants the helper no direct access to backing storage.
- **B — Trusted direct backing access:** after preflight, let software operate on protected storage directly. May reduce repeated lookup and checks for long ranges, but needs additional authority and coordination to keep backing valid during growth or preemption.

Both are software implementations. Growth and element-segment access remain separate.

### 07j — Where should software read passive element segments for table.init? (decided)

Unlike table.copy, the source is an instance’s passive element segment, not a Wasm table. The segment number is static but the source offset and count may be dynamic. Preserve the references evaluated at instantiation. Check both complete ranges before the first write. After elem.drop the source length is zero, not an unconditional trap.

- **A — Private table representation (chosen software default):** the runtime can expose the initialized references to translated helpers as a hidden, source-only table binding, never as a guest-visible table. Reuse TABLE.GET and TABLE.SET. Software tracks the effective length after drop. Simple indexed access, but needs protected storage and binding metadata.
- **B — Generated reference selection:** generate code selecting the saved references by index, e.g. a branch per entry. Can avoid a separate table descriptor for small segments, but increases code size for large segments and still needs instance bindings for values not known at translation.

This is a default lowering choice, not a new ISA requirement. No hardware segment type, guest access to hidden indices or dedicated drop instruction. Storage reclamation is separate from logical drop.

### 07k — Should all bindings of a table share one protected descriptor? (decided)

**A — Shared descriptor (chosen):** all aliases resolve to one protected backing identity and published element count. A dependent lookup may cost more than inline copies (B), but copies would require synchronizing the visible length across every binding. Under 07o.1, growth publishes a new length, not replacement storage for existing entries. No fixed descriptor layout or mandatory paging.

### 07l — Exclusive relocation (superseded by 07o.1)

Previously chose excluding all access during relocation over copying while writers run. A concurrent store to an already copied entry could be lost. Ordinary growth now leaves existing entries in place and accessible. Serialize growers, not readers and writers of existing entries.

### 07m — Hardware close and drain (superseded by 07o.1)

Previously chose a hardware gate because software checkpoints could be blocked by a preempted worker and sealed code alone cannot stop a resumed store. Stable growth removes the need for either global quiescence or a per-table access gate.

### 07n — Closed-table suspension (superseded by 07o.1)

Previously chose suspension at the current PC rather than a fault or a core stall. There is no closed state during growth and no growth-specific suspension or retry. Ordinary accesses use the published bounds.

### 07o — Maintenance access to a closed table (withdrawn by 07o.1)

Neither special read authority nor raw access to the old backing is needed to copy existing entries. Initializing new entries is separate (07p).

### 07o.1 — Avoid moving live table entries during growth? (decided)

The designer challenges the need for relocation, suggesting copy/swap with software reference counts or stable paged backing. A count can protect old storage lifetime only with safe acquisition and release. It does not preserve a TABLE.SET to an already copied entry before or after the swap. Draining old readers and writers after publication does not merge divergent values. Still needs writer exclusion or reconciliation.

- **A — Stable existing entries (chosen):** grow by adding storage for the suffix, initialize all new references to the supplied value, then publish the larger count atomically with release/acquire visibility (or equivalent). Serialize growers. Existing entries retain the same authoritative storage and remain accessible. A reserved contiguous region can suffice on small cores; protected paged or segmented backing can extend it on larger ones. A page directory may change safely only if existing entries still resolve correctly and directory lifetime is protected. No table storage exposed as Wasm linear memory. IPC/linear memory page support alone does not provide protected table translation (03j). Growth can fail for limits or insufficient resources without changing the visible table.
- **B — Retain live relocation under 07l–07n:** supports moving contiguous storage when adjacent capacity is exhausted, at the cost of exclusion, maintenance access and recovery. Rejected for ordinary growth.

This supersedes relocation-based growth in Draft 1 §22g and 07l–07n above. No special relocation ISA, software reference counts for old copies or compulsory page translation. A failed or interrupted grow must not publish a partially initialized range.

### 07p — Protecting unpublished entries (revised by 07t.1)

Retain checked TABLE.SET, not the original temporary reservation. Ordinary code is bounded by published SIZE. Only approved sealed growth sequences can use the restricted capacity mode on the same table descriptor (07u). Instruction selection alone is not protection: admission must exclude guest access and preserve the sequence across preemption and restart. No dedicated initialization loop or cursor in hardware.

### 07q — What authority does management software have over protected descriptors? (decided)

02d–02h bound domain authority; 03 already requires checked updates to active mappings. The open question is whether to generalize that boundary to other CPU-consumed state. A domain may be allowed to grow a table without being allowed to point it at another domain’s storage. Wasm validation alone cannot prove runtime backing ownership.

- **A — Checked resource operations (original proposal):** software proposes a change to an identified resource using its existing authority. The CPU checks current authority, scope and the protection invariants of the change before it takes effect. No management privilege alone allows raw writes to live protected fields. Software can prepare untrusted proposals and manage private bookkeeping. Costs validation logic; avoid encoding software policy. This does not imply an opcode per resource or hardware loops for complex operations.
- **B — Scoped direct descriptor writes:** give a separately trusted manager write access to selected live descriptor fields and rely on it for their consistency. Flexible but increases trusted software and requires a protected access path. Fields that select backing or expand authority still need enforcement; this cannot override checked mapping updates or expose private contents under §02–03.

This is about the trust boundary, not how instructions are encoded, who may call a helper, or whether management is generic or resource-specific. Keep ordinary data and software-only metadata outside this decision.

**Designer challenge — exploit the already trusted translator (04c–04k).** Approved translation does not make arbitrary input Wasm trusted. It can instead emit sealed code sequences inaccessible to guest control flow except through validated entry points. Distinguish fixed access structure from facts that change after translation.

- **C — Translator-constrained operations with checked dynamic authority (chosen):** allow approved translation templates to select fixed resource bindings, fields, widths and allowed control flow. The protected launch path verifies actual binding compatibility. Sealed code can perform range checks, loops and ordering that remain valid despite preemption. The CPU still enforces isolation, current authority and safe publication where software cannot prevent races. No generic raw address or writable descriptor pointer for guest code. May reduce dedicated operations at the cost of trusting the templates and preserving their control-flow and data invariants across interruption and restart.

**Application to 07p:** the translator constrains access paths and initialization order. Hardware enforces actual backing bounds and protection. A software lock cannot authorize a stale mapping or protect against forced reassignment of backing; §03 still applies.

### 07r — Reservation ownership (superseded by 07t.1)

Previously context-bound to prevent unauthorized takeover. No architectural growth reservation or transfer mechanism. Software owns lock recovery.

### 07s — One reservation per context (superseded by 07t.1)

No growth reservation state or limit per context. Serialize competing growers of the same table in software.

### 07t — Combined growth commit (withdrawn by 07t.1)

There is no temporary authority to consume. Publish the initialized length atomically; no special growth commit operation. Software releases the lock separately.

### 07t.1 — Can a trusted software lock replace architectural growth reservations? (decided)

**Designer challenge:** serialize all growers through one protected software lock per shared table. Unlike 07m’s old relocation problem, existing entries stay put (07o.1). Ordinary readers/writers need not take the lock. A lock solves contention, not access beyond visible SIZE.

- **A — Trusted locked growth (chosen):** use the restricted capacity mode (07u) on the shared descriptor, reachable only by sealed growth code. Its bound is actually backed capacity, never the declared maximum alone. Ordinary TABLE.SET stays bounded by SIZE; capacity mode permits checked writes up to capacity. Trusted code under the shared lock restricts writes to the new suffix, then publishes SIZE with a release store (or equivalent); readers observing it must see initialized entries. No per-grow hardware reservation, transfer rules, cursor or combined commit. Protect lock, capacity access and size publication from guest writes and forged control flow. Backing must remain valid or hardware must enforce changes. On interruption retain exclusion; never steal from a suspended grower. After confirmed termination, trusted recovery discards unpublished work or preserves published SIZE before unlocking. No unbounded spinning on a preempted peer.
- **B — Keep 07p/07r/07s reservations:** narrower hardware-enforced per-operation bounds and invalidation, more protected state. Rejected.

07q remains in force. Software manages growth, not ownership enforcement. Capacity mode does not grant raw backing access.

### 07u — Does TABLE.SET need a capacity mode? (decided)

- **A — Ordinary checked access through a second protected binding (rejected):** the application binding selects published SIZE; a sealed growth-only binding selects backed capacity. Both refer to the same protected backing and authoritative metadata (07k), not independently updated copies. Reuse the ordinary bounds check. Needs an extra binding and protected setup, but no growth-specific operation.
- **B — Explicit capacity mode (chosen):** a restricted TABLE.SET variant selects the capacity bound on the same binding. Avoids a second binding but makes growth-specific bound selection part of the instruction contract.

**Rationale:** tables are already first-class CPU resources (07h). Avoid disambiguating two bindings for one table across setup, access and growth. One protected descriptor carries backing identity, SIZE and CAPACITY in entries. TABLE.GET and ordinary TABLE.SET check SIZE; TABLE.SIZE reports SIZE. Only sealed growth code can select the capacity bound for writes. No second binding, guest capacity access or hardware growth lock. TABLE.SET.CAP is illustrative, not an encoding decision.

### 07v — Does hardware also need the Wasm maximum table size? (decided)

CAPACITY describes actual backing. A declared maximum is a semantic limit on growth, not permission to access storage. A page allocation can cover more entries than the module is allowed to publish.

- **A — Enforce the declared maximum in trusted software (chosen):** preserve the defining table’s limit across all imports and check it on every grow before publication. Hardware enforces SIZE ≤ CAPACITY and backing protection. No extra maximum field required. All publication paths must obey the same software check.
- **B — Store and enforce MAX in hardware:** add a protected ceiling checked on size publication, not every element access. Defense against faulty growth code, at the cost of another architectural field and rules for tables without a declared maximum.

Neither choice treats an importer’s declared limit as a replacement for the actual table’s limit. Independent resource quotas and authority checks remain in force.
### 07w — Does the CPU need to understand indirect-call signatures? (decided)

A `funcref` table can contain functions with different signatures. Wasm validation knows the expected type at a `call_indirect` site but not necessarily the actual target. An in-bounds non-null entry can still be incompatible. A mismatch must trap before entering the callee.

- **A — Trusted software checks compatibility (chosen; Draft 1 §04m):** sealed code checks the resolved target at runtime unless compatibility is proven. The ISA need not define Wasm signature metadata or comparison rules. Costs instructions on dynamic calls. Use the exact checked function and instance for the call, keeping them valid across preemption. Never reload a mutable table entry to select the target after checking it.
- **B — Hardware checks compatibility:** supply the expected type and protected target type information to the call operation. May shorten the hot path but creates a hardware-visible type contract. Module-local type numbers alone cannot be compared across modules.

Neither option permits arbitrary control transfer. Reference resolution, target authorization and frame checks are separate from signature compatibility.

### 07x — Where does the checked indirect-call target survive until entry? (decided)

Multiple instances can share executable code but have different globals and memories. Preserve the checked function and its instance, not just an entry PC. A table change after resolution cannot redirect the call. The binding must stay live and unchanged through preemption, migration and retry.

- **A — Protected operand stack (chosen; Draft 1 §04o):** sealed code keeps the resolved pair in temporary slots above the arguments. The call consumes that pair; include the extra slots in peak stack depth. Reuse 05e preservation. Guest code must never forge or inspect internal targets; protected storage alone is not sufficient.
- **B — Dedicated target registers:** keep the same pair in protected context-local registers. Avoid temporary stack slots but add architectural state to preserve and rules for clobbering or nesting.

This selects architectural storage, not raw pointer encoding. Either design may cache operands in physical registers.

### 07y — Must hardware understand the representation of a stored funcref? (decided)

07x covers the resolved target just before a call. A table entry may instead hold a compact reference. TABLE.GET, TABLE.SET and ordinary stack moves need to preserve it, not invoke it.

- **A — Opaque reference (chosen; Draft 1 §04n):** reserve zero for null and leave non-null encoding to the runtime. Trusted code resolves a live reference to the protected pair before the call. No CPU-defined pointer format for table entries. May cost an extra lookup. Sealed code must prevent integer forgery and the runtime must prevent stale references from silently designating new targets.
- **B — Hardware-defined function binding reference:** each non-null funcref identifies a protected function/instance binding in a CPU-defined format. Can simplify target extraction but couples the ISA to binding representation and lifetime rules. Does not remove 07w’s software signature check.

Neither permits calling a guest-supplied raw PC. This concerns representation, not slot width or the authorization of a resolved call.

### 07z — Must hardware tag references separately from integers? (decided)

An integer and a reference can share the same bit pattern. 07y leaves reference meaning opaque; this question is whether hardware must also track which slots contain references. An integer must not become a callable reference just because its bits match.

- **A — Untagged slots (chosen; Draft 1 §§03k, 04n):** rely on validated Wasm types, sealed translation, type-correct host boundaries and protected storage. No extra reference-kind bits to propagate on stack moves, spills and context switches. A trusted code path that confuses an integer with a reference would not be caught by a hardware tag.
- **B — Hardware type tags:** attach protected kind metadata to values and check it at typed uses. Can detect some faulty translations, but tags must survive every transfer and do not prove liveness, authority or signature compatibility.

Neither choice permits guest linear-memory stores to create references. Slot width and future tracing support are separate.

### 07aa — Revisit 07g: should global accesses remain dedicated? (decided)

07q allows sealed code to select fixed fields, but does not make all instance data interchangeable. A global store updates a value of fixed width. A table SIZE update must publish initialized data with ordering and stay within backed capacity (07t.1–07v). A plain store does not express those conditions.

- **A — Confirm 07g (chosen):** keep direct and bound global accesses limited to global values. Reuse load/store circuitry internally. Simpler protection boundary; other protected fields may require separate access semantics.
- **B — Replace with general protected instance-relative loads/stores:** reuse one fixed-offset mechanism across globals and other approved fields with the same access rules. May reduce the operation set, but requires proof that no generated store can corrupt bindings or bypass special publication requirements.

**Rationale:** No second use with identical protection and ordering rules emerged. This settles global access semantics only, not the opcode encoding or how SIZE is published.

### 07ab — How does trusted growth code publish the new table length? (decided)

07t.1 removed reservation commits, not the need for atomic publication. With general descriptor stores rejected, sealed growth code still needs a restricted way to increase SIZE. The grower lock serializes writers; ordinary readers do not take it. If a reader observes the larger count it must also observe initialized entries.

- **A — Restricted `TABLE.SET.SIZE` (chosen):** provide a restricted table operation accepting the new count for the bound table. Enforce current SIZE ≤ new SIZE ≤ backed CAPACITY and publish atomically with release ordering, paired with equivalent visibility on table access. No backing or capacity edits, no loop, no MAX check or hardware lock. Could share an encoding with another table operation.
- **B — Checked descriptor-management request:** route each size increase through the same protected resource-management path used to install backing. Avoid a distinct table publication operation if such a path already exists, but even growth within existing capacity needs that path and its authorization. Preserve the same bounds and ordering.

**Decision:** `TABLE.SIZE` reads the published count. `TABLE.SET.SIZE` can increase it within existing capacity without backing-management authority. It neither allocates storage nor changes CAPACITY (07ab.1). The capacity-bounded entry store of 07u is distinct.

### 07ab.1 — Who sets CAPACITY? (decided)

The designer identified a gap: 07u’s `TABLE.SET.CAP` stores one entry, not the capacity field. 07u did not establish how CAPACITY changes. The name is misleading beside `TABLE.SET.SIZE`; consider `TABLE.STORE.CAP` for the entry store when revisiting names.

- **A — Couple capacity to checked backing installation (chosen):** establish initial usable entry count at creation. When additional backing is needed, software obtains storage; the protected installation path verifies ownership, extent and continuity, preserves existing entries, and publishes the new backed limit only after the storage is usable. No independent capacity setter. Failure cannot expose unbacked entries. A fixed-capacity core may reject extension. No backing change when growing within capacity.
- **B — Separate checked capacity setter:** first install backing, then allow authorized software to set a usable bound no greater than verified backing and no smaller than SIZE. Useful to withhold some backed space, but requires tracking two limits or revalidating coverage; a numeric setter alone cannot create backing.

Extending backing alone does not publish new Wasm-visible entries. No independent CAPACITY setter. `TABLE.CAPACITY` and `TABLE.STORE.CAP` remain naming proposals, not decisions. Exact physical allocation and encoding remain deferred.

## 08 — Calls and stacks (open)

### 08a — Should the operand and call stacks share a memory budget? (decided)

Keep the stacks logically separate: operand operations must never reach saved return state. Draft 1 §§04b, 04d, 04g also assign independent bounds. On a small MCU a worker can run out of call frames while much of its reserved operand storage sits unused.

- **A — Independent regions (chosen; Draft 1):** simple per-stack bounds and independent limits on call depth and operand usage. Unused capacity cannot be borrowed by the other stack.
- **B — Opposite ends of one protected region (rejected):** operands grow up, call frames down. Keep distinct pointers and enforce underflow and frame isolation. Before a call, check that both proposed extents fit without overlap, including any operand capacity promised to active frames. Better use of reserved RAM, but checks couple the two stacks and must account for alignment and overflow.

**Designer objection:** once the gap is exhausted, adding space at either outer end does not enlarge it without moving live data or remapping addresses. Independent growth outweighs sharing spare capacity. Keep distinct protected regions and bounds. Separate regions do not guarantee in-place expansion: contiguous backing still needs adjacent space or a suitable mapping. No decision here on relocation, paging or physical allocation strategy.

### 08b — Is stack capacity exhaustion retryable? (decided)

A call needs more call-stack space but its operand stack has room. This is an implementation capacity limit, not a language-defined Wasm trap. Draft 1 §§08x, 20c.1 checked both stacks before changing either.

- **A — Precise retryable overflow (chosen):** if the call cannot fit, leave both stacks and the call inputs intact. Report the deficient stack and required space. Authorized software may supply backing and extend the protected bound, then request checked retry under 05r and 05u. No automatic allocation, mandatory expansion or retry of arbitrary physical access failures.
- **B — Terminal overflow:** report the failure and retire the worker. Avoid a recovery path for extending a suspended context’s bounds, but lose the call chain even when spare RAM is available.

**Designer rationale:** Wasm validation makes the maximum operand depth for each activation computable before execution. Trusted translation accounts for locals and any additional temporary slots. Total call depth can still depend on input and recursion. Known per-frame requirements allow a precise preflight; unchanged state makes retry safe. Backing strategy and check frequency are separate.

### 08c — Is one capacity check at function entry sufficient? (decided)

- **A — Preflight each activation (chosen; Draft 1 §04f.2):** check the entire translated frame’s peak operand extent and any new control frame before changing either stack. Include translator temporaries, count existing arguments once, and check a tail call’s replacement destination before moving arguments. Each nested call checks its own needs. No further capacity checks on ordinary pushes within that verified activation. Keep the checked range valid while the frame is live or revalidate before resumption. May reject a call whose high-stack branch would never execute.
- **B — Check smaller regions as needed:** check locals and control space at entry, then guard additional temporary growth before the relevant blocks. May fit more activations on shallow paths but adds checks and retry points within functions.

This concerns capacity, not how much RAM is touched or initialized. Both preserve precise failure before the guarded operation changes state.

### 08d — Should ordinary calls reuse argument slots as parameter locals? (decided)

A Wasm call consumes its arguments. The callee receives their values as its first locals, so the caller does not need the consumed slots preserved. Values below the argument range remain live.

- **A — Reuse in place (chosen; Draft 1 §04c):** after 08c succeeds, set the callee’s frame base to the first argument (next free operand slot for zero arguments, excluding any resolved-target temporaries). Parameter writes change only the consumed slots. Place additional locals and temporaries above them. No argument copy, duplicate capacity or partially copied state. Requires compatible argument and local representations.
- **B — Copy into a separate parameter area:** allows a different local layout, but requires moves, extra peak space if both copies coexist and handling interruption during large copies.

This concerns ordinary calls. Replacement tail calls may need overlapping moves; result placement remains separate.

### 08e — Where do ordinary call results go? (decided)

Wasm replaces the consumed arguments with the results in order. The callee’s frame base (08d) already marks the first result destination, even for a call with zero parameters. Result count need not match parameter count.

- **A — Return at the frame base (chosen; Draft 1 §04c):** place results starting at the callee’s frame base, preserve the caller’s values below it and set the caller’s operand top just past the results. No separate result buffer or saved destination. The caller’s verified peak must cover all results. Moving results down from the callee’s top can require overlap-safe moves.
- **B — Reserve a separate result area before arguments:** gives the callee a distinct destination for direct result production, but arguments and result space may coexist and a later move can still be necessary. Requires additional frame layout rules.

As revised by 11g, multiple results use RETURN.PLACED after any necessary bounded STACK.MOVE instructions. Retain Draft 1 §§20c.2–20i interruption and placement rules.

### 08f — Should result count remain a mandatory CPU descriptor field? (decided)

Draft 1 §§04l, 04s duplicate the result count in the function descriptor and return instruction. The return path uses the instruction. Under 07w signature validation is software-managed; 08c already accounts for caller result space. No new return mechanism is proposed.

- **A — Remove the mandatory CPU field (chosen):** leave result arity in sealed return instructions and software signature metadata where needed. No descriptor read at return; no need for a second architectural source. This does not by itself shrink an aligned descriptor or save a runtime load.
- **B — Keep Draft 1’s field:** gives runtime tools a uniform location independent of signature metadata, but fixes a duplicate value in the CPU-facing layout.

## 09 — Interrupts and traps (open)

### 09a — Should external interrupt routing depend on the running worker’s fault handler? (decided)

Draft 1 §§09r, 10s require a nonzero trap context pointer (TCP) for maskable interrupt delivery. 05l allows a worker without a domain fault handler. Simply reusing that registration as TCP could leave a CPU-bound worker immune to timer preemption. Draft 1 already restricts IE.EXCHANGE; denying that instruction alone does not solve a missing destination.

- **A — Independent protected interrupt route (chosen):** select the current core’s authorized interrupt entry independently of the worker’s optional fault handler. Use 05e preservation without exposing worker state. A handlerless worker remains preemptible; migration uses the destination core’s route. No per-worker external target to maintain. Platform software must establish a valid route before relying on preemption.
- **B — Mandatory separate interrupt target per context:** keep a protected external target distinct from the optional synchronous fault handler in every schedulable context. Allows different routes per worker but adds binding validation, lifetime and migration obligations.

Both keep ordinary workers from disabling scheduler preemption through fault-handler registration. Interrupt masking, nesting, dispatch and handler failure remain separate.

### 09b — Does interrupt-active state belong in every saved context? (decided)

Draft 1 §§10s–10t save STATUS.IA per context, propagate it on synchronous faults and validate explicit transitions partly to protect a frozen thread. 05e removes the software-visible frozen bank, 05x permits migration and 09a makes external entry per-core. Keep non-nested delivery for this comparison.

- **A — Track active interrupt entry on the core (chosen):** do not save or restore IA as a worker property. Only interrupt acceptance opens the core’s active episode; a protected exit ends it before normal execution resumes. A synchronous fault must not accidentally reopen external entry. Active handling stays local; software may hand off deferred work to migratable workers. A blocked or failed handler requires a defined exit path so preemption is not lost.
- **B — Retain per-context IA:** preserve Draft 1’s handler-chain distinction across suspensions. Requires validating restoration and associating active handlers with the originating core so migration cannot suppress interrupts on the wrong core.

This is about preventing re-entry, not the interrupt-enable mask or acknowledging an individual device. Controller completion and exit from interrupt execution need not coincide.

### 09c — What ends an interrupt episode when scheduling a worker? (decided)

After a timer interrupt, the scheduler may resume the interrupted worker or select another. Clearing core IA before the switch risks re-entry on the handler’s stack; clearing it on every context switch would mistake a synchronous fault handoff for an exit.

- **A — Fold exit into the checked dispatch to ordinary execution (chosen):** once the authorized return path successfully activates an ordinary context, clear IA in that same architectural transition. Failed activation leaves IA unchanged. No separate clear operation or compulsory return to the interrupted worker. The CPU must distinguish final dispatch from internal handler handoffs.
- **B — Explicit interrupt-return operation:** a dedicated return-and-activate operation identifies the boundary, reusing the same activation checks. More explicit, but introduces another way to dispatch a context. A standalone early IA clear is unsafe in either design.

Both options keep source acknowledgement separate and re-evaluate eligibility under normal interrupt rules after exit. Failure of the interrupt handler itself remains open.

**Designer question — higher priority arrival during dispatch:** A confirmed. Retain Draft 1 §§09u, 10i, 10l by default. Priority chooses among eligible pending sources, not preemption of an active handler. A higher-priority maskable request stays pending while IA is set. Dispatch commits as a unit. If recognized and eligible at the exit boundary, the highest-priority pending source is taken before the selected worker executes any instruction. Preserve that worker’s initial continuation, not the old handler’s. A failed dispatch leaves IA set. Requests recognized later follow the next eligible boundary. No promise on external signal detection latency. The trade-off is latency through the remaining handler and dispatch, so keep the non-preemptible path short. Nesting would need more than a single IA bit and a reentrant entry plan; neither 09c option requires it.

### 09d — May a synchronous fault in the active interrupt handler wait for a busy fault handler? (displaced by 09d.1)

A shared busy recovery handler could depend on a timer masked by IA. Instead of choosing between parking the interrupt episode and failing ordinary contention, 09d.1 removes this contention in the default configuration. No change to 05m for ordinary workers. A missing or failed recovery context is a failure case, not normal contention.

### 09d.1 — Should each core have an isolated interrupt domain and reserved fault handler? (decided)

**Designer challenge:** make interrupt handling its own domain. Under 05j the fault belongs to the code that faulted: after 09a entry this is the IRQ handler’s domain, never the interrupted worker’s merely because it was running. A separate domain alone does not guarantee an idle handler if multiple cores or ordinary workers share it.

- **A — Dedicated IRQ domain per core with an exclusive recovery context (chosen default configuration):** bind the core’s external entry to an ordinary domain containing the IRQ context and a ready fault-handler context with its own resident stacks. No unrelated users. With 09b non-nesting and recovery concluded before the next episode, no competing first-level fault can occupy it. Reuse domain routing; no new CPU privilege class. Costs resident state per core. A separate scheduler domain needs an authorized handoff; 02c does not automatically confer scheduler powers on an IRQ domain.
- **B — Share a system domain:** reserve an independent recovery context per core if routing supports it, or retain 09d’s busy-handler case. Can simplify scheduler integration, but shares a trust boundary and may require additional handler-selection rules.

A removes the ordinary contention scenario by construction, not all failure modes. Recovery must not depend on interrupts blocked by IA. A fault in recovery, failed entry or loss of the IRQ context still needs a defined escape that does not leave the core stuck.

### 09e — Who resumes the IRQ context after a successful repair? (decided)

05u approves retry without switching; 09c clears core IA on dispatch to ordinary execution. An IRQ handler with an approved retry is not an ordinary worker. Waiting for the next timer to schedule it cannot work while IA blocks timer delivery.

- **A — Explicit local handoff after approval (chosen):** keep 05u. Let the dedicated recovery context use checked activation restricted to the original suspended IRQ context on this core. Retain IA and the in-service state; retry at the protected continuation. No general scheduling authority, arbitrary target or new return instruction. The existing handoff must support that restricted target.
- **B — Fused approval and return:** successful retry approval in this case immediately restores the IRQ handler with IA set. Avoids a separate handoff but changes 05u for interrupt recovery and requires all cleanup before approval.

Both keep 09c’s final dispatch distinct. This covers successful recovery only. Retain Draft 1 §09e for unsafe entry failure; failure after successful entry is a separate question.

### 09f — What if the active IRQ episode loses its last safe continuation? (decided)

The IRQ handler faults after a device write, then its recovery context faults before resolving it. Under 05n and 05o both contexts terminate. Ordinary dispatch (09c) and local retry (09e) are now unavailable. The interrupted worker may be intact, but clearing IA does not repair the interrupt route or settle the device transaction. This is not the first handler fault or a recoverable dispatch error.

- **A — Reuse the architectural fatal state on the affected core (chosen):** stop that core and signal the platform without inventing successful device completion or replaying the handler. Reuse Draft 1 §09e’s containment path for a new condition. No automatic whole-system reset required; the platform must handle the lost core and affected interrupt sources. A failed device handler can cost a core.
- **B — Protected emergency handoff:** provide an independent preconfigured recovery destination to contain the source and rebuild the route. May preserve service but requires additional trusted state and failure handling; ordinary scheduling alone is not a safe fallback. If emergency entry fails, fall back to fatal state.

Neither alternative grants access to the interrupted worker’s private state or changes ordinary domain-fault policy.

**Designer direction:** the interrupt path should not need fault recovery in normal operation. Keep the critical path short, resident and nonblocking; defer work that can depend on allocation or revocable resources. This is not permission to suppress traps. Wasm validation cannot exclude all dynamic traps or device failures. 09d.1 and 09e remain safeguards.

### 09g — Whole-path IRQ stack sizing (out of CPU scope)

The designer leaves whole-call-chain analysis and provisioning policy to the translation layer. No additional CPU admission rule, state or instruction. Normal 08c checks and existing protection requirements stand. A fault-free normal path is a design goal, not an ISA guarantee.

### 09h — Should interrupt enable (IE) still be saved in each context? (decided)

Draft 1 §§09r–09s save IE in STATUS and restrict IE.EXCHANGE. 09a–09c moved routing and IA to the core, not IE. If the scheduler masks delivery for a final run-queue check and dispatches a worker instead of idling, the worker must not inherit that mask. Ordinary resumption is explicitly unmasked; software must not depend on restoring a prior mask.

- **A — Retain per-context IE (earlier recommendation):** restore the selected context’s enable state on activation. Ordinary workers start enabled and cannot disable preemption. Preserves an authorized context’s masked region across suspension, but retains saved state and requires care with migration of core-local critical sections.
- **B — Core-only IE with enabled ordinary dispatch (chosen):** remove saved IE and atomically enable on ordinary dispatch. No mask leakage to workers, but authorized code cannot depend on its mask surviving handoff. Requires explicit restrictions or handling for suspension, faults and migration inside masked regions.

Supersedes Draft 1 §09r for saved IE. Neither IE nor IA travels with a context. Failed activation does not commit the enable transition.

**Designer challenge — what does saved IE add if context switches are atomic?** Atomic dispatch prevents observing a half-switched context; it does not specify the mask after dispatch. Saved IE only restores a prior local delivery preference before the first resumed instruction. For example, a synchronous fault can interrupt authorized code with IE clear. If that code must resume masked, enabling at dispatch permits a pending IRQ before it can mask again. But saved IE cannot prevent an IRQ running while the context was away, on another core, or after migration. It does not preserve an uninterrupted critical section. No established requirement yet needs masked ordinary resumption. Decision: ordinary dispatch enables delivery atomically, IRQ-internal handoffs retain IA, and code needing continuous exclusion must not rely on a mask surviving a handoff. Keep 06j’s race-free idle protocol. Verify synchronous fault/retry paths never rely on implicit masked re-entry.

### 09i — How does an interrupt episode end when there is no runnable worker? (decided)

A timer IRQ wakes an idle core. The handler finishes and the run queue is still empty. 09c clears IA on ordinary dispatch; 06j’s idle hint alone is not such a dispatch. Waiting with IA set could wake the core without permitting delivery of the next IRQ.

- **A — Dispatch an ordinary idle context (chosen):** select a protected per-core idle continuation using 09c and 09h. IA clears and IE enables atomically. Pending work may interrupt before the first idle instruction. Recheck work using the race-free 06j protocol before sleeping; never resume at an unconditional wait based on a stale empty check. Reuse the interrupted idle context when eligible. Requires an available idle continuation and its stack resources, not necessarily a new domain.
- **B — Direct interrupt exit to idle:** provide an architectural transition that closes the episode and enables delivery without selecting an ordinary context. Avoids an idle context but needs defined wake, pending-interrupt, and no-current-context semantics, including on cores that implement the idle hint as a no-op.

Neither option completes a device request implicitly. This addresses the missing exit case, not scheduler policy. The same protected per-core idle continuation also serves as the mandatory worker retirement fallback (12e).

### 09j — Must the CPU support trap-based floating-point emulation? (decided)

Draft 1 §§18a–18b allow a valid FP instruction to trap so privileged software can read operands, inject a result and edit saved SP and PC. This violates the protected-context boundary in 05d–05e. Preserve Wasm FP behavior, including trapping versus saturating conversions. No option authorizes kernel access to private operands.

- **A — Require compatible code at admission (chosen):** emit native FP only where support is guaranteed on every eligible execution core; otherwise use ordinary calls to approved in-domain software. No emulation trap ABI or saved-state editing. Can use a common feature baseline for migration. May increase code size or leave optional accelerators unused.
- **B — Protected domain-local emulation trap:** allow native operations to trap on cores lacking them. Define a restricted operand and result path that completes only the faulting operation. Better reuse of a single native image on heterogeneous cores, but frequent traps on small cores and a new protected completion mechanism.

This is an ISA compatibility and privacy decision, not a choice of floating-point library. Unexpected unsupported native instructions need not become resumable Wasm traps.

### 09k — Are resumable bulk-memory instructions needed in the base ISA? (decided)

Draft 1 §03d starts with the same unimplemented-instruction trap rejected for FP, then adds progressive hardware copy/fill. §§13p–13q already avoid a progress register, but still specify partially executed native instructions and restart semantics. Both alternatives below avoid privileged emulation and support Wasm bulk memory from the outset.

- **A — Ordinary in-domain code on the base core (chosen):** no mandatory native bulk opcodes or bulk-specific restart protocol. Use existing protected execution state between instructions. Optional acceleration may be selected under 09j. Costs loop overhead and code space.
- **B — Require progressive native bulk operations:** retain Draft 1’s in-instruction progress rules and bounded interrupt opportunities without a fallback trap. Can improve throughput and density, but requires hardware to track and expose precise progress within a long operation.

Preserve complete logical range checks before writes, overlap-safe copy, interruptibility, grant and MMIO restrictions, and no replay of committed writes on retry. A logical bounds failure is distinct from revocation or a physical failure mid-transfer. No DMA decision here.

## 10 — Devices and DMA (base contract settled; details deferred)

### 10a — Should ordinary Wasm linear-memory accesses reach device registers? (decided)

Draft 1 §13a permits driver MMIO through ordinary linear memory; §13m forbids bulk operations from touching device registers. After 09k a software copy loop can execute the same load as a driver. A read that consumes a FIFO entry is irreversible. Instruction width or opcode alone cannot distinguish intent.

- **A — Explicit, authorized device accesses only (chosen):** exclude all device registers from Wasm linear-memory mappings, including IPC aliases. Drivers use a checked device path restricted to assigned registers, not unrestricted physical addresses. The bus may still use MMIO. Simplifies bulk operations and prevents ordinary memory accesses from triggering device effects; drivers need explicit device operations.
- **B — Retain linear MMIO for drivers:** convenient for pointer-based drivers and reuses memory instructions. Requires distinguishing device-capable bindings, preserving exact device access semantics and excluding MMIO from bulk operations even under remapping. No bypass of ownership via physical access.

**Rationale:** B need not mix RAM and registers. With a protected device-only memory index, sealed translation can distinguish Wasm bulk operations and atomics from scalar loads before lowering, preserving required checks and traps without scanning pages. But a hand-written scalar copy loop can still consume a FIFO. Under A, an explicit driver import can lower directly to a checked register access using the existing load/store unit. Neither a new opcode nor a service call is implied. Hardware must enforce current authority in both designs. Prefer A because it keeps register effects out of all ordinary Wasm accesses, not because B requires per-load bulk detection.

Supersedes Draft 1 §13a’s linear path. §§13k–13m exclusions follow from checked mapping installation (03a.1); no special MMIO tests in Wasm bulk loops. No physical access bypass, including for the kernel. Retain device width, alignment and ordering rules on the authorized path. Ordinary DMA buffer RAM remains eligible for linear mapping; a page grant conveys no register authority. Encoding remains open.

### 10b — May multiple domains directly access the same device register bank concurrently? (decided)

Under 09d.1 a core’s IRQ domain may be separate from a UART driver. Reading the receive register removes a byte. Translator-approved reads by both domains can still compete. Receiving an interrupt need not confer access to its device.

- **A — One authorized domain per bank at a time (chosen):** hardware rejects overlapping assignments to different domains. The driver alone drains the UART; the IRQ domain can mask the source at the controller and notify the driver. If immediate device servicing is essential, place that work in the assigned domain on the IRQ path. Simpler authority and no cross-domain race over the FIFO, but deferred service can increase latency. Independent hardware banks may have different assignments.
- **B — Permit overlapping assignments:** both domains can service the UART directly, avoiding a handoff for urgent reads. Hardware checks each domain’s authority; software must coordinate competing effects. Even read-only access can consume data. No hardware arbitration of driver policy.

**Designer rationale:** start restrictive. A future extension can opt into sharing while preserving exclusive assignments; tightening a shared-access contract could break existing drivers. Exclusivity neither prevents races within a domain nor grants DMA access.

### 10c — May a bank change domains without a system reset? (decided)

A driver domain dies with unread bytes in a UART FIFO. Simply replacing its identity exposes those bytes to the next driver. A delayed register write could also start DMA after ownership changes. Restarting a worker in the same domain is not reassignment.

- **A — Lock the first assignment until a safe system reset:** no live transfer mechanism. Losing a domain can strand its device until reboot. Reset must actually isolate old activity and clear sensitive state; a core reset alone is insufficient.
- **B — Permit reassignment only after verified isolation and cleanup (chosen):** block old access, resolve outstanding register transactions and DMA, and prevent residual device state from crossing owners before enabling the new assignment. Reuse Draft 1 §§25n–25o principles. Software coordinates; protected platform hardware establishes completion, not a kernel assertion. No CPU knowledge of individual FIFOs. If the platform cannot guarantee safe reuse, leave the bank unavailable as in A.

This concerns eligibility for reuse, not who can force withdrawal or how a device implements cleanup. Reassignment never carries over the old owner’s DMA authority.

### 10d — Once enabled, which memory may a device access through DMA? (decided)

10b’s register assignment gives no DMA rights by itself. The remaining question is the scope once DMA is enabled. A network device fetching a bad transmit address could send private driver data even without crossing a domain boundary. Sealed translation does not govern autonomous bus transactions. Draft 1 §§13g, 22b software policy alone cannot enforce isolation against a hostile kernel.

- **A — Explicit buffers only (chosen):** deny DMA by default. Hardware confines each device to separately authorized buffers and directions, including descriptor fetches. Reuse a grant across transfers. More setup, but no per-packet authorization required; a fixed protected window can suffice. No mandatory IOMMU.
- **B — Domain-wide DMA:** enabling DMA permits access to all ordinary linear RAM owned by the assigning domain, not borrowed mappings or protected state. Fewer grants, but broader exposure and ownership changes must be tracked. Still requires hardware enforcement.

Supersedes reliance on trusted software alone in Draft 1 §§13g, 22b for DMA protection. The kernel cannot independently grant access to another domain’s private data. Preserve cacheability, ordering and completion rules. No mandatory DMA controller.

### 10e — May a driver authorize DMA using a borrowed page grant? (decided)

An application grants a network driver read access to a page of outgoing data. 03c allows onward delegation to another domain; 03e already covers device accesses conditionally. A page grant alone never enables DMA (10d).

- **A — Driver-owned buffers only:** the driver copies borrowed data into its own authorized transmit buffer. Simpler revocation for borrowed pages; extra memory traffic. A driver-owned pool shared with applications can avoid some copies.
- **B — Allow explicit derived DMA authorization (chosen):** the driver can authorize its assigned device within the borrowed grant’s range and rights. Retain the original grant identity (03d). Successful revocation must block further uses and drain or safely cancel outstanding DMA under that grant (03e). Avoids a mandatory copy for existing application buffers, but revocation may stall. If hardware cannot enforce this, decline the derived authorization; never widen it.

Revocation cannot withdraw bytes already read. No new DMA permission bit on ordinary IPC grants. Defer further DMA design at the designer’s request.

## 11 — Base ISA (11a–11j decided; consolidation pending)

### 11a — Should the base ISA combine integer comparison and conditional branch? (decided)

For a loop back edge with no stack cleanup, `i32.lt_u; br_if loop` can become `I32.LT_U; JNZ loop`. The branch consumes the comparison’s only result. Draft 1 §§04w–04x, 16e, 17a use explicit booleans, no condition flags.

- **A — Keep separate (chosen):** reuse the existing operations. The translator already can lower `i32.eqz; br_if` directly to `JZ` because i32 slots have zero upper bits. For two-input comparisons a core may forward the result internally without writing it to stack RAM, preserving precise architectural state. Still fetch two instructions.
- **B — Add compare-and-branch:** the translator can emit one instruction consuming both operands for eligible pairs. Saves a fetch and an intermediate boolean, but needs encoding space for condition, width and target, and standalone comparisons remain necessary. No flags required.

**Designer rationale:** future ISA extensions can be transparent to Wasm users. The trusted translator may select a fused instruction for compatible targets without changing application Wasm. Already sealed images still require compatible cores or fresh translation. Measure translated loops before adding a mandatory operation. Branch cleanup rules unchanged.

### 11b — Must the base ISA provide native integer division and remainder? (decided)

Draft 1 §17a preserves Wasm integer behavior. As in 09j, distinguish the mandatory behavior from the native instructions required on every core. Consider variable divisors; unsigned division by a known power of two can already use a shift.

- **A — Require native i32/i64 division and remainder:** compact call sites, no software helper frames. An iterative implementation can reuse the ALU but must handle multi-cycle execution and precise interruption (§17b).
- **B — Optional native support (chosen):** use native operations on compatible targets, otherwise approved in-domain software, without privileged emulation. Reduces minimum hardware, but variable division may be slower and helpers cost code and stack space. A first core may still include a divider.

Wasm i32/i64 division and remainder remain mandatory, not their native instructions. Both trap on zero divisors. Signed minimum divided by −1 traps; the corresponding signed remainder is zero. Retain Draft 1 §17b for native execution. No change to multiplication or other integer operations.

### 11c — Should CPU.INFO distinguish ISA support from hardware acceleration? (decided)

Draft 1 §§24f–24h separate ISA_FEATURES from HW_ACCEL because firmware could emulate missing operations after a trap. Under 09j, 09k and 11b a missing native operation instead requires compatible translation before execution. A software fallback does not make the native instruction available.

- **A — One native feature set (chosen):** the ISA revision implies the base; optional features describe what instructions or facilities software can rely on. An iterative divider and a fast divider implementing the same contract report the same support. Simpler compatibility checks across eligible cores; no speed information.
- **B — Retain separate acceleration reporting:** support determines legality; a second report could guide optimization for slow versus fast implementations. Requires a meaningful performance definition; hardware implementation alone does not guarantee a speed advantage.

Supersedes Draft 1 §§24a, 24f–24h on acceleration reporting and firmware fallback. Remove HW_ACCEL; report optional native support through ISA_FEATURES only. Retain CPU.INFO revision, architectural limits and unknown-selector behavior. A software routine cannot justify advertising a native feature. Defer bit assignments.

### 11d — Should unsupported native instructions use ILLEGAL_INSTRUCTION? (decided)

Draft 1 §08r distinguishes invalid encodings from recognized instructions missing hardware support so firmware can emulate the latter. With compatible translation, a core without division should never see a native divide in correctly admitted code. If it does, neither option permits privileged emulation, operand access or saved-PC editing.

- **A — One fault (chosen):** treat encodings outside the executing core’s supported ISA as ILLEGAL_INSTRUCTION, including absent extensions. A small core need not validate encodings for operations it cannot execute. Diagnostics can compare the image requirements with CPU.INFO.
- **B — Separate faults:** retain UNIMPLEMENTED_INSTRUCTION for valid encodings of known but absent extensions. More direct diagnostics, but hardware must distinguish valid forms from reserved ones even when the extension is absent. Older cores cannot classify unknown future extensions this way.

Use ILLEGAL_INSTRUCTION (0x0000) before resolving operand records, consuming operands or committing effects. Retire UNIMPLEMENTED_INSTRUCTION (0x0001) without renumbering other faults. Supersedes Draft 1 §§08r, 16b, 16e, 18a–18b, 24 and 25a and related emulation/debug examples. No firmware completion path. Wasm arithmetic traps and authorization failures remain distinct.

### 11e — Should full-width constants live in separate operand records or immediately after the opcode? (decided)

Draft 1 §§16a–16e encode small integers inline. A constant such as `i32.const 0x12345678` instead uses one instruction plus a separate PC-relative 64-bit record. Sealed translation can keep branch targets out of literal data in either layout.

- **A — Retain records (chosen):** fixed 32-bit instruction stepping, shared constants and the same machinery as other extended operands. Costs a separate read and a full record even for a unique wide i32.
- **B — Put literal words after the opcode:** fetch one extra word for i32 or two for i64, sequentially. More compact for a unique wide i32. Hardware must skip literal words and handle interrupted or faulting multiword fetches. Other extended operands still need records.

Keep the common inline path unchanged. Retain Draft 1 §§16a–16e’s separate PC-relative records for extended operands. No literal words in the instruction stream.

### 11f — Must hardware recheck unused padding in sealed operand records? (decided)

Draft 1 §16e requires hardware to reject nonzero reserved fields even after validation before publication. For a 32-bit index stored in a 64-bit word, the high half can be pure padding. Under §04 the record cannot change after sealing.

- **A — Recheck on every use:** trap on nonzero padding. Detects some malformed records and protects against silently ignoring future uses of those bits, at the cost of redundant checks.
- **B — Validate once before sealing (chosen):** trusted translation requires zero padding; hardware reads only defined fields and need not check padding. Future meanings require explicit ISA compatibility gating, never silent reinterpretation by older cores.

Supersedes Draft 1 §§16e, 25a only for inert operand-record padding. Retain 11d for unsupported instructions, reject unsupported record variants and preserve address, protection, physical read and dynamic access checks.

### 11g — Should RETURN itself move at most one result? (decided)

08e–08f fix result placement and arity, not which instruction moves results. Draft 1 §§20e–20i already require STACK.MOVE and RETURN.PLACED for large returns. Could use them for every multi-result return, separating block movement from caller restoration.

- **A — Retain RETURN n for zero through 32 results:** compact multi-result returns. Can reuse the stack mover, but return control must coordinate a variable-length move before restoring the caller.
- **B — RETURN moves zero or one result (chosen):** keep single-instruction void and scalar returns. For two or more results, emit bounded STACK.MOVE operations only if needed, then RETURN.PLACED n. Simpler return sequencing; extra instruction when a small tuple needs moving. Existing interruption rules apply between instructions.

Example: two results on top of a four-slot live operand frame become `STACK.MOVE 4,2,2; RETURN.PLACED 2` instead of `RETURN 2`. Supersedes ordinary RETURN counts above one in Draft 1 §§04s, 16e, 20e, 20h–20i. No change to Wasm arity, frame layout, or the general stack move limit.

### 11h — Replace UNWIND with counted DROP plus STACK.MOVE? (decided)

Draft 1 §04t combines relocation and stack shrinkage for branch cleanup. `UNWIND 2,1` turns `[a,b,c]` into `[c]` (top at right). No call frame is restored.

- **A — Keep UNWIND d,p:** one instruction when preserving up to 32 values. Can reuse the mover but needs a combined move-and-shrink operation alongside DROP.
- **B — Generalize DROP to discard n slots and remove UNWIND (chosen):** `STACK.MOVE 3,1,1; DROP 2` produces the same result. With nothing to preserve, only `DROP n` is needed. Wasm drop becomes `DROP 1`. Simpler operations; costs an extra instruction when preserving a small number of values. Retain large drop counts and bounded overlap-safe moves under §§20d–20g. Names illustrative.

Supersedes Draft 1 §§04t, 16d–16e, 20d–20e and 20j on UNWIND, UNWIND.X and single-slot-only DROP. The translator knows both counts. Cleanup runs only on taken branches. Branches needing no cleanup remain unchanged. Interrupts between moves and DROP resume at the next instruction without repeating completed work.

### 11i — May trusted translation skip zeroing locals proven written before use? (decided)

Draft 1 §20k requires LOCALS.ZERO to both initialize and allocate all additional local slots on every call. Wasm requires the default value to be observable if read before assignment, not a physical write when no such read is possible.

- **A — Always zero:** one entry mechanism, no stale slots in allocated locals. May write slots immediately overwritten by the body.
- **B — Permit proven skips (chosen):** keep LOCALS.ZERO for locals needing defaults. Permit a reserve-only SP advance within the prechecked frame for slots proven fully written before any observation on every reachable path. The translator can group them together. No hardware initialization bitmap. Adds a reserve operation and proof obligation; when uncertain, zero.

Supersedes Draft 1 §20k’s unconditional zeroing and initialized-prefix assumption for ordinary and tail-call entry. Keep 08c capacity checks and protected suspension. Reservation does not make old bits live: no exposure through reads, moves, diagnostics or reference handling, including after interruption. No change to clearing on ownership transfer. A simple translator may still zero all additional locals.

### 11j — Use one tail-call sequence for all argument counts? (decided)

Draft 1 §§20m–20n have two paths. Both reuse the current frame and preserve the caller’s return record. Under 08c the replacement frame must fit before any destructive argument relocation.

- **A — Retain combined TAIL_CALL for up to 32 arguments:** one instruction checks capacity, moves arguments and transfers control. Compact for tight tail-recursive loops, but duplicates the sequencing already required for larger calls.
- **B — Use TAIL_CHECK, optional STACK.MOVE instructions, then TAIL_CALL.PLACED for all counts (chosen):** remove the combined form. One path, no variable-length move inside the transfer. Costs an extra check instruction even when arguments are already placed, plus any moves. No additional control frame.

Supersedes combined TAIL_CALL in Draft 1 §§04, 16e and 20m. Apply §§20m–20n’s expanded sequence even for zero arguments. Preserve the checked target and capacity across interruptions. The translator prevents entry mid-sequence except for valid resumption. Never repeat an indirect lookup after moving arguments. Preserve 08c preflight and 11i callee initialization.

## 12 — ISA completeness and verification (open)

### 12a — Is the ISA ready to freeze? (analysis completed; not frozen)

The designer identified the proposed two-entry operand cache as an implementation detail. Proposal withdrawn; no cache depth selected. Retain transparent caching under Draft 1 §04a and protected preservation under 05e.

The complete review embedded below maps Draft 1 §16e’s primary and SYSTEM rows to accepted changes through 11j. Base execution is ready for consolidation, not binary freeze. The largest gap is replacing trusted firmware’s raw state edits with precise protected transitions. Distinguish open policy from derived corrections, missing interface definitions and conformance cases. Do not treat the report as a new source of decisions. No implementation choices or new opcodes approved.

**Handoff:** This log now contains the entire gap analysis. No separate report or chat history is needed. The embedded review is a snapshot through 11j, not a list of decisions to reapprove. Later accepted decisions in this log take precedence. Address only unresolved issues that affect the CPU contract. Once those close, consolidate the inventory and verification cases into a standalone specification before freezing the ISA.

### Wasm CPU · ISA gap analysis

**Status: review, not a specification or a vote.** Snapshot through DRAFT2 §11j. DRAFT2 wins; DRAFT1 supplies everything not superseded. References without a prefix mean DRAFT2. Old numbers below identify source rows, not proposed allocations. No microarchitecture assumed.

**Verdict:** the base arithmetic, stack and branch design is stable enough to consolidate. The system ISA is not ready to freeze. Draft 1 let trusted firmware construct and mutate machine state; Draft 2 permits an untrusted manager to request transitions, not fabricate their results. The missing piece is a precise contract for those transitions, not a bigger set of Wasm opcodes.

Read this as three kinds of work: **decide** a new observable guarantee; **specify** an already required effect, which need not be a new opcode; **reconcile** dead text or tests without a vote. The traces below are paper checks, not executed conformance tests.

#### 1 · Decisions in dependency order

| Area | Smallest case exposing the gap | Recommendation and cost (not approved) |
|---|---|---|
| Authority split · 02a–h, 03n.1 | A scheduler pauses a worker. A manager wants its pages. Suspension cannot establish permanent death. Even killing the last worker is not defined as terminating its domain. | Finalize 02b as independent scheduling and reclamation checks; allow one holder. Neither check alone should be evidence of irreversible domain termination. Extra coordination only when split. Separately define who can force domain termination; do not infer it from creation or the right to end one context. |
| Boot and delegation · 02c–h, 04a–j, 09d.1 | A manager creates a helper before surrendering a power. The helper survives. Could it approve a translator, change an IRQ route, or recreate the original authority? | Specify the initial trust root, delegable scopes, and which management powers may be installed before first use. Keep image approval outside ordinary kernel management. Deny unspecified delegation; this limits dynamic reconfiguration. No signature algorithm or policy language in the CPU. |
| Normal physical RAM access · 03a.1, 07q, 10a; Draft 1 §§13a–c, 15e, 22 | Startup copies firmware before linear memories are ready. Later, privileged code reuses that same path against a stack, sealed image or free-but-not-cleared RAM. | Prefer a constrained startup path and no general post-boot physical RAM access unless a real consumer needs it. Alternatively require protected range and lifetime checks. Neither can bypass ownership. Losing the general path requires accounting for boot data and clearing explicitly. |
| Failed handoff · 05f–p, 05v, 09c–f | A scheduler continuation is dead or busy. An ordinary switch can fail back to the caller, but an unhandled fault or completed root cannot safely continue. | Define a guaranteed destination or fail-closed outcome for involuntary retirement. Keep ordinary rejection, successful retirement and fatal preservation failure distinct. A reserved fallback costs resident resources. |
| Live release · 03i, 03n–n.1 | An owner releases a live ordinary page and then performs an in-bounds load. Revoked holes are only defined for windows. | Unless needed, defer destructive release of a live ordinary subrange. Allow resource retirement only when no live use can survive it. This limits memory recovery; do not convert ordinary Wasm memory into a sparse window. |
| External observation · 05w; Draft 1 §§23a–ac | A watchpoint reveals HIT_PC and HIT_ADDRESS without reading a protected frame. Halt/step also reveals control flow. | Define whether external debug exists in the production profile and who may observe it. Prefer no external observation of protected workloads by default. Software instrumentation is already permitted; losing external visibility complicates bring-up. |

#### 2 · Required effects without complete interfaces

For each row specify the acting authority, target identity and lifetime, arguments, success point, exposed outputs, ordinary refusal, and behavior on interruption or physical failure. A protected entry or sealed sequence is sufficient **if it can actually enforce these properties**. Do not add an instruction per row by default.

| Contract | Gap and test to close it |
|---|---|
| Launch, seal, bind · 04a–k, 07q | Trace unknown unsigned Wasm offline through isolated local translation, non-executable staging, exclusion of writers, sealing, binding and first execution. Swap a compatible import after approval; reject before start. Repeat for a cached image and a replacement while an old return PC survives. CODE.SYNC gives visibility, not authorization. |
| Domain and object lifetime · 02, 03a.1, 03n.1 | Specify creation, ceiling, surrender, retirement and protected completion evidence. Resume a context saved before surrender; it cannot recover the power. Race teardown against fresh activation and reuse of the same numeric identifier. Reject stale references. Resolve old transactions and clear retained RAM before reassignment, including across reset (Draft 1 §§14a, 25j–o). |
| Memory backing and growth · 03a–k, 07q; Draft 1 §§05g.1–2, 06, 22f | A kernel proposal cannot directly write PAGE_COUNT, roots or live descriptors. Provide a checked way to install verified backing, zero the suffix, then publish the count to all aliases. Competing growers must not both win from the same old size. Failure keeps old bytes and size. No dedicated Wasm grow instruction implied. |
| Grants and windows · 03b–m, 05s | Specify issue, narrowing, mapping, local release, revocation completion and failure. Test two independent grants to one page, revoked versus empty slots, and explicit reuse. Place GRANT_REVOKED in Draft 1 §08w priority including split scalar stores, misalignment and mixed bad pages. No partial issue on a known permission failure. A non-revocation fault later retried must not redirect an old write to newly bound storage. |
| Software wait arbitration · 06c–i | Expose enough trusted identity and synchronization to match on original object plus offset, while validating the **particular** grant lifetime. Revoke waiter A before notify(1); B must still win. Reverse ordering: A’s committed result stands, later loads do not. A validity query followed by queue mutation races. Demonstrate one ordering protocol covering timeout, interrupted registration and forced teardown; a suspended borrower cannot veto revocation. No hardware wait queue implied. |
| Contexts · 05a–i.4, 05x | Describe authorized creation, protected references, switch, yield, exit and retirement. Reject replayed creation, simultaneous activation and incompatible migration. Use a designated destination for yield/exit, not arbitrary restore. Cross-domain service imports require separate contexts, not Draft 1 §08g.1 shared stacks. Authenticate peer and reply independently of scheduling. |
| Faults · 05j–v, 08b–c | Define registration, acceptance, protected diagnostics, retry approval and termination. Kill a handler before and after acceptance: pending records survive, interrupted recovery retires its worker. A failed call preflight changes neither stack. Retry eligibility is not guaranteed expansion. A lone raw BOUNDS.SET is not evidence of additional owned backing. Never resume Wasm traps, revoked accesses or uncertain side effects. |
| IRQ and idle · 06j–k, 09a–i | Provide protected per-core route installation and a restricted path back to the original IRQ context. Failed dispatch preserves IA; final ordinary dispatch clears IA and enables IE together. Test an immediate higher priority arrival. Fault after a masked queue check and retry at WAIT: if a handler consumed the wake meanwhile, require a fresh check or a proven nonfaulting interval. Do not restore per-worker masks. |
| Device access · 10a–e | Define how an authorized operation identifies the current bank, direction, width and offset. A stale device reference after reassignment must fail before side effects. Interrupt receipt does not grant register access. Check that the chosen controller owner can acknowledge and complete requests. Defer DMA mechanisms; isolation and completion remain mandatory where supported. |
| Tables, references and globals · 07a–ab.1 | Define width-aware direct/bound access and restricted table initialization/publication. Test adjacent i32 cells, import re-export, and a grower lost before versus after publication. Confirm a protected route from opaque funcref to the checked function/instance pair, not a guest pointer. Switching a binding after resolution must not redirect a pending tail call. |
| Software fallbacks · 09j–k, 11b; Draft 1 §§03, 13aa–ab | Demonstrate in-domain access to passive data, logical drop and full range checks, analogous to §07j for elements. Test memory.copy across windows mapping the same pages in opposite order. Logical offsets alone cannot choose a safe direction; show a safe software path, including scratch exhaustion, or constrain allowed mappings explicitly. Check zero-length endpoints, overlap, partial faults and no replay. Arithmetic helpers must produce language traps, not restartable TRAP loops. |

#### 3 · Conflicts already resolved by precedence

- **Stack growth:** §05i.4 defers live expansion; later §08b permits safe retry after authorized repair, not mandatory expansion. Keep precise preflight even on a fixed-capacity core. No automatic rebasing of saved frames.
- **Root return:** §05v beats Draft 1 §§25z–aa for a legitimate root. A trusted wrapper can call the body and exit. An ordinary malformed pop still fails. Remove tests for combined tail calls. Test a root that tail-calls before completion.
- **Interrupts and traps:** retire Draft 1 §§08j–o, 09–10, 20a, 25p–y assumptions about readable interrupted context pointers, frozen banks, per-context IA/IE, missing SAVE and handler-supplied resume addresses. Retain precise outcomes and failure containment where applicable. A boot descriptor is not an application restore interface.
- **Windows:** §03j requires borrowed mappings even if ordinary backing is contiguous. Draft 1 §24g’s paging bit cannot be the sole test for IPC window availability. §06d replaces §13ae’s distinct-memory wait keys for authorized aliases. §06e requires write permission to notify. No MMIO classification in ordinary memory loops (§10a).
- **Native features:** remove emulation-dependent cases in Draft 1 §§03, 08r, 16, 18, 23, 24, 25a. A missing extension is illegal before record access, not a call to firmware. Keep recognized arithmetic faults distinct. Only inert record padding escapes runtime validation; not variants, addresses or permissions.
- **Protected state:** do not carry forward raw descriptor writes, editable saved PCs, a mandatory descriptor result count, universal 8-byte global cells, or original global numbering. No hardware table reservations, signature engine, scheduler ready queue or dedicated RPC dispatch are required.

#### 4 · Instruction reconciliation ledger

Every row of Draft 1 §16e’s primary and SYSTEM tables is mapped below. This is not a new binary allocation. Freeze only after assigning changed forms, payload limits, feature groups and fault results. Check short and extended forms together, including invalid variants, reserved fields, and operand-record faults before effects.

| Old primary (hex) | Draft 1 family | Disposition |
|---|---|---|
| `01`, `02`, `03` | NOP, DROP, SELECT | Keep NOP and SELECT. Change DROP to a count; cover large counts without UNWIND.X (11h). |
| `04`, `05` | I32.CONST, I64.CONST | Keep signed inline values and slot normalization (11e). |
| `06` | CONST.X | Keep raw slot record; seal producer invariants (11e–f). |
| `08`, `09`, `0A` | INT, FP, FP.SAT | Separate optional div/rem selectors from base INT. Gate FP and FP.SAT; retain scalar bit transfers. No firmware emulation (09j, 11b–d). |
| `10`, `11`, `12` | JMP, JZ, JNZ | Keep explicit conditions; no required fusion (11a). |
| `13` | JMP.X | Keep; checked target and fetch faults remain distinct. |
| `14`, `15` | UNWIND, UNWIND.X | Remove both forms and the UNWIND.X record (11h). |
| `16` | RETURN | Narrow ordinary return to zero or one. Root completion needs 05v, not an underflow (11g). |
| `17`, `2F` | RETURN.PLACED, RETURN.PLACED.X | Keep both placed forms for prepositioned results (08e–f, 11g). |
| `18`, `19`, `1C`, `1D` | CALL LOCAL, TAIL_CALL LOCAL, CALL LOCAL.X, TAIL_CALL LOCAL.X | Keep CALL LOCAL and LOCAL.X; remove combined tail variants 19 and 1D (11j). |
| `1A`, `1B` | CALL STACK, TAIL_CALL STACK | Keep CALL STACK with protected checked pair. Remove 1B. No cross-domain stack transfer (05a, 07x). |
| `1E`, `1F`, `2C` | UNREACHABLE, TRAP, BREAKPOINT | Keep language traps distinct. Rewrite TRAP delivery without saved-state editing; review BREAKPOINT visibility (05j–w). |
| `20`, `21`, `22`, `23` | LOCAL.GET, LOCAL.SET, LOCAL.TEE, BINDING.GET | Keep locals. BINDING.GET must obtain a protected live pair consistent with approved bindings (04k, 07x). |
| `24`–`27` | GLOBAL.GET direct, GLOBAL.SET direct, GLOBAL.GET indirect, GLOBAL.SET indirect, in that order | Revise global addressing: translated layout, static widths, shared mutable cell, not mandatory original indices or 8-byte stores (07a–g, 07aa). |
| `28`–`2B` | TABLE.GET, TABLE.SET, TABLE.SIZE, MEMORY.SIZE, in that order | Keep published bounds. Add restricted capacity-bounded entry store and SIZE publication. MEMORY.SIZE reports capacity for windows (03m, 07u–ab.1). |
| `2D`, `2E` | STACK.MOVE, STACK.MOVE.X | Keep bounded overlap-safe movement; preserve target temporaries and never read reserved stale slots (11g–j). |
| `30`–`3B` | Extended forms of `20`–`2B`, with primary opcode increased by `0x10` | Mirror revised short forms; recheck records and bound widths. Do not assume arithmetic opcode pairing for new operations. |
| `3C` | LOCALS.ZERO | Keep bounded zeroing. Add reserve-only effect under proof (11i). |
| `40`–`56`, `60`–`76` | Scalar linear loads and stores | Keep; apply window rights and revocation. No linear MMIO (03, 10a). |
| `57`, `58`, `59` | TAIL_CHECK LOCAL, LOCAL.X, STACK | Keep all check modes; apply regardless of arity (08c, 11j). |
| `5A`, `5B`, `5C` | TAIL_CALL.PLACED LOCAL, LOCAL.X, STACK | Keep all placed modes. Preserve checked pair, capacity and return record across interrupts (11j). |
| `80`–`BE`, `BF` | Atomic accesses | Keep including extended variant validation. Order aliases as one location; rights depend on operation (06c). |
| `C0` | ATOMIC.FENCE | Keep ordering across authorized aliases (06c; Draft 1 §19). |
| `C1`–`C6` | MEMORY.FILL, MEMORY.COPY, MEMORY.INIT, then their three extended forms in the same order | Optional only. Software base must preserve range, alias and restart guarantees (09k). Do not require progress checkpoints in base. |
| `E0` | SYSTEM | Revise protected operations and current-authority checks; see selector rows below (02, 07q). |

| Old SYSTEM selector (hex) | Draft 1 operation | Disposition |
|---|---|---|
| `00`, `01` | WAIT, IE.EXCHANGE | Retain idle and mask behavior; core-local IE, no saved IE. Close masked fault-to-idle race (06j, 09h–i). |
| `02`–`04` | CONTEXT.RESTORE, CONTEXT.SWITCH, CONTEXT.SAVE | Remove SAVE. Replace pointer RESTORE semantics and rewrite SWITCH around protected activation; no frozen bank. Define restricted exits (05d–i, 09c). |
| `08`–`0B`, `0C`–`0F` | Physical load, physical store, each in 8-, 16-, 32-, 64-bit order | No unrestricted physical access. Separate startup RAM needs from assigned device access (03a.1, 10a; Draft 1 §15e). |
| `10`–`12` | TLB.FLUSH, TLB.FLUSH.SPACE, TLB.FLUSH.PAGE | Reconcile optional maintenance with mandatory window coherence. Software flush cannot be the isolation boundary (03a.1, 03e–k). |
| `13` | CODE.SYNC | Local visibility may remain useful. Not sufficient to seal code or publish it to other eligible cores (04j, 05x). |
| `14` | CPU.INFO | Keep revision and ISA_FEATURES; remove HW_ACCEL. Retain limits and safe unknown queries (11c). |
| `20`, `21` | BOUNDS.GET, BOUNDS.SET | No arbitrary edits to protected bounds. Define safe scope of observation and checked extension if supported (05i.4, 08a–c). |

**Not yet encoded by those tables:** counted discard including large counts, reserve-only locals, typed global locations, capacity-bounded table entry stores, restricted size publication, the revocation cause and protected transitions in §2. Choose exact feature groupings and numeric assignments only after the contracts close. Keep unknown CPU.INFO queries safe and test feature compatibility on every eligible core. A capability bit describes executable semantics, not speed.

#### 5 · Stop line and acceptance

Leave cache depth, register banks, pipeline, divider design, memory ownership metadata layout, spill strategy, physical clearing mechanism, IOMMU design and placement of literal pools unspecified. Keep scheduler policy, wait queue representation, signature algorithms, compiler optimizations and debug instrumentation in software. The standalone system must still admit previously unknown supported Wasm offline; that is not a hardware Wasm decoder requirement.

Before freeze, translate a baseline program and an extension-enabled version; compare results and traps. Trace a call with reserved locals, interrupt between overlapping moves, change the indirect binding, resume and return multiple values. Trace boot, hostile management, IPC, device faults and teardown using §2. For each observable transition record the precise state on rejection, success and interrupted execution. These are future acceptance tests, not claims of a working CPU.

### 12b — Finalize 02b: must scheduling and reclamation be independently assignable? (decided)

03n.1 requires irreversible domain termination before forced destructive reclamation; 05d and 05h distinguish suspension and even worker retirement from domain death. Neither scheduling a worker nor ending the last current worker is proof that the domain can never run again. This resolves the safety prerequisite, not who may request each operation.

- **A — Bundle the powers:** simpler provisioning, but every scheduler necessarily has reclamation authority. Still check irreversible termination before forced reuse.
- **B — Independently assignable (superseded provisional 02b choice):** check scheduling and reclamation separately. Under 02c the initial firmware domain holds both, so no extra service or handoff is required. Split deployments pay coordination costs but may deny either power independently.

This vote does not assign forced domain-termination authority. Do not infer it from the right to retire one worker. Distinguish voluntary owner release from forced teardown.

**Discriminating case (02g):** another authorized manager retains reclamation authority. Can the boot kernel permanently surrender reclamation and continue scheduling? A forbids it; B permits it. Under B even a resumed kernel context must be denied reclamation of an already terminated domain’s eligible backing after surrender. This limits who can initiate cleanup, not who can read private bytes. No reclamation check is needed on a context switch.

**Designer challenge:** assigning system roles is system policy, not a translation or CPU decision. The only ISA difference is whether software can rely on independent denial and surrender. No accepted privacy guarantee requires that granularity: even a holder of both powers cannot use suspension to authorize destruction or read reclaimed bytes.

- **C — Leave grouping to the system (chosen):** require current authority and the existing safety conditions for each operation, without requiring either a bundled role or independently assignable permissions in the base ISA. 02d–h apply to the powers actually provided. A system may support the split, but portable software cannot assume independent surrender or rely on a software convention to constrain a hostile holder of both powers.

### 12c — Should ordinary RAM remain directly addressable by physical loads and stores after startup? (decided)

Draft 1 §§13a–c, 15e use physical accesses to initialize firmware before linear memories are ready. That justifies startup access, not a permanent RAM path. §10a already separates device registers. Neither option allows a kernel to bypass ownership or access uncleared storage.

- **A — Startup only (chosen):** after protected startup, reject explicit physical loads and stores to ordinary RAM. Use authorized mappings for data and checked transitions for protected resources. No direct access to unmapped buffers. Startup access must not survive into or be recoverable by the running kernel.
- **B — Retain checked physical RAM access:** allow authorized software to operate on ordinary buffers without first mapping them. Require current rights over the entire range, including after backing reuse. Another access path to secure without an established post-startup need.

Supersedes Draft 1 §§13a–c and 16e SYSTEM selectors `08`–`0F` for normal RAM access. No change to checked device operations or safe clearing. This leaves open whether startup needs these instructions at all.

### 12d — Can startup use pre-established bindings instead of physical loads and stores? (accepted design target)

Draft 1 §§15c–e require only local-call metadata in the initial module header. Without a usable memory binding, the initializer cannot use ordinary loads to read its COPY source or stores to zero RAM. The first firmware already statically links resource pointers, but valid pointers alone do not establish protected bindings.

- **A — Retain boot-only physical access:** preserve the minimal reset contract and linker-driven initialization. Restrict access to approved startup ranges and permanently withdraw it before normal execution. Requires a distinct authority and handoff boundary.
- **B — Require usable bootstrap bindings (chosen target):** the protected boot environment supplies authorized bindings for required firmware data, boot information and writable startup RAM at reset release. Initialize ordinary data with normal loads and stores. Protected metadata must be established by boot provisioning or checked transitions, never mapped writable as ordinary RAM. Removes general physical loads and stores from the base ISA, at the cost of more provisioning before the first instruction. No requirement to initialize all application resources at reset.

**Rationale and consequences:** start protected from the first instruction rather than inherit a conventional privileged bootstrap. Close 12c’s startup exception; omit Draft 1 §16e SYSTEM `08`–`0F` even at boot. Under §§14d–e and 15b–f, retain the ordinary argument and calls, but use a binding-relative boot information offset instead of a dereferenceable physical address. Likewise use bound offsets for referenced tables, boot data and COPY/ZERO ranges. Physical resource descriptions are data, not access rights. Verify cold and warm boot with no physical-access helper or writable metadata alias before freeze. Reopen only for a demonstrated bootstrap dependency.

### 12e — What if a worker must retire but its scheduler continuation is unavailable? (decided)

An ordinary worker faults without a handler (05l) or returns from its root (05v). It cannot continue as on a rejected voluntary switch (05f). Its designated scheduler may have terminated or already be running elsewhere. Never reactivate a busy continuation or disclose private fault state.

- **A — Fatal on failed terminal handoff:** contain failure on this core as in 09f. No alternate destination, but even temporary contention can cost a core.
- **B — Reuse the protected per-core idle continuation (chosen):** if the scheduler cannot accept control, retire the worker and dispatch the eligible 09i idle context under ordinary dispatch rules. No new destination type or scheduler selection policy. Requires a protected, available idle route even for this case. If neither target is safe, enter core-local fatal state. This preserves interrupt delivery, not a promise of scheduler recovery.

Scope: mandatory retirement in ordinary worker execution, not failure to preserve state, bootstrap failure or loss of the active IRQ episode’s last safe continuation.

### 12f — Should production execution permit external debugging of protected workloads? (decided)

05w denies external inspection of protected frames. Draft 1 §23 still requires external halt, stepping, execution breakpoints and watchpoints. A breakpoint on one arm of a secret-dependent branch reveals the choice without reading a frame. Watchpoints also report HIT_PC and HIT_ADDRESS.

- **A — Exclude external debug control and observation of protected production execution (chosen):** rely on approved software diagnostics. Supersedes Draft 1 §23’s external halt, stepping, breakpoint and watchpoint requirements for this profile, including disclosure through retained events. Harder to diagnose uninstrumented failures. Does not remove the synchronous BREAKPOINT trap or decide development-only facilities.
- **B — Permit explicit domain opt-in:** allow scoped external control and event reporting without frame access. Useful for uninstrumented code, but requires protected consent and isolation across interrupts, domain switches and stale debug events. Kernel authorization alone cannot suffice.

### 12g — May a faulting IPC window access be retried after a non-revocation fault? (decided)

05s excludes GRANT_REVOKED. A different fault can occur before a store has written anything. Even after 05u approval, the grant can be revoked before execution. Under 03g–i revocation alone cannot redirect the store: the recipient must explicitly release and reuse the slot. A pending retry counts as a live reference. Current write permission alone cannot prove the same target after reuse.

- **A — No handler-requested retry for faulting window data accesses in the base ISA (chosen):** retire the worker under 05t, even for an otherwise repairable access fault. Avoid requiring proof of mapping continuity for retry. Ordinary preemption and unrelated faults are unaffected; software still manages offset lifetimes.
- **B — Permit checked retry only with proven continuity:** retain 05r eligibility where the same authorized mapping lifetime for every touched slot is guaranteed through actual re-execution. Reject stale retry even if replacement rights match. Can preserve work but requires enforceable exclusion of reuse or equivalent identity checks. No requirement to support repair on every core.

**Consequences:** preserve distinct causes. Apply Draft 1 §08w: overflow, whole-access bounds, atomic alignment, binding permission, then page checks in ascending logical address order. A revoked slot reports GRANT_REVOKED at its page check, not ahead of a lower-page failure. Check both pages before any split store takes effect. Disable Draft 1 §06g’s retry-based accessed/dirty tracking on window mappings (equivalent to setting both bits at installation); normal authorized access must not retire a worker for bookkeeping.

### 12h — Should ordinary paged memory retain accessed/dirty tracking faults? (decided)

Draft 1 §06g lets software clear tracking bits so the next read or write faults before accessing data. Under 05j–l that fault goes to the owning execution domain, not automatically to a trusted kernel. A worker without a handler can die on a valid read. Allowing a hostile manager to observe these events would also reveal private page use.

- **A — Omit tracking faults from the base ISA (chosen):** treat ordinary mappings as always ready with respect to tracking. No first-touch recovery obligation or tracking events. Lose precise first-access and first-write notifications for memory management. Actual protection and backing faults remain distinct.
- **B — Retain domain-opted-in tracking for ordinary paged memory:** permit the domain to request first-touch faults and handle them privately. Useful for identifying modified pages without instrumenting stores. Requires protected tracking control and checked retry; handlers must not depend on pages awaiting their own repair.

**Consolidation:** supersedes Draft 1 §06g and dependent A/D requirements in §§06, 08w and fault reporting. No required A/D fields, tracking checks, fault subcauses or retry protocol for ordinary memory or windows. Keep PAGE_FAULT for other causes. Revisit only as an opt-in extension if a concrete use warrants it.

### 12i — Should successful mapping publication suffice without a separate software flush? (decided)

Draft 1 §§06o–q rely on software writing page tables then issuing local flushes. Under 03a.1 software cannot edit active mappings directly. Protection already forbids stale access after revocation. The remaining question is visibility: after a checked update publishes a new writable mapping, can an otherwise authorized access still fail due to the old read-only permission?

- **A — Publication includes visibility (chosen):** subsequent accesses through affected bindings on all eligible cores must use the published mapping or a later valid update. Omit standalone TLB.FLUSH, TLB.FLUSH.SPACE and TLB.FLUSH.PAGE (Draft 1 §16e SYSTEM `10`–`12`). Completion may wait for coordination; software may still prepare changes before publication.
- **B — Separate synchronization:** permit stale denials until software explicitly synchronizes affected cores. Allows deferring visibility work but complicates migration and fault handling. Never permit stale authority or delay the guarantees of successful revocation.

**Consolidation:** supersedes Draft 1 §§06o–q and software flush obligations for checked mapping updates. Test immediate use after publication and migration without a software flush. Existing 03e completion guarantees still apply. Separately, 04j already requires instruction and operand-record visibility before executable publication; immutable code has no independent patch path. Omit redundant local CODE.SYNC (SYSTEM `13`, Draft 1 §§22d–e) from the base inventory. Preserve reset visibility and the lifetime of older sealed versions.

### 12j — When may a live context’s protected stacks be extended? (decided)

08b permits repair after overflow without requiring expandable stacks. Draft 1’s BOUNDS.SET changes the executing context, not the suspended worker whose overflow the handler is repairing. Use checked backing extension on the target context where supported, never raw bound edits. Preserve existing frames and independent stack limits; failure leaves the target unchanged.

- **A — Only during unresolved stack overflow (chosen):** the authorized recovery path may extend the affected worker’s stack capacity before retry approval. Reuse 05m’s exclusion of ordinary activation. No preventive growth; an undersized worker must fault first. Authorized growth may exceed the reported shortfall within verified backing and resource limits. Supersedes Draft 1’s raw BOUNDS.SET (§§04g, 08x.1, 16e); retain independent malformed-return checks.
- **B — Any authorized suspension:** also allow preventive extension, for example before resuming a worker for a deep request. Can avoid a fault but requires independent authorization outside recovery and ordering extension against concurrent activation.

### 12k — May one IPC window map the same borrowed page at multiple offsets? (decided)

Two independent grants can cover the same original object page (03d). If both map writable into adjacent slots of one window, a single memory.copy of two different pages into those slots cannot leave both destination values intact, even with a complete source snapshot. Draft 1 §13ab leaves hazardous aliases to software. The question is which mappings the platform contract permits, not how copies are implemented.

- **A — One live slot per original page per window (earlier recommendation):** reject a second mapping of the same object and page in that window regardless of grant identity. Simple logical addressing; costs duplicate checking at mapping time and rules out double-mapped ring buffers. Independent grants still exist. Trusted mapping software can enforce this under protected updates; no hardware scan implied.
- **B — Allow repeats (chosen):** useful for ring buffers. Define platform-specific alias effects, including which write wins when multiple destination offsets name the same byte. Normal independent-offset reasoning no longer applies.

**Designer challenge:** why require a search to prevent an application logic error? A needs a scan of mapping metadata or a protected per-window index keyed by original object and page, consistent across concurrent mapping changes. No payload scan, but real cost. **Decision: B.** No CPU uniqueness check. Aliases denote the same bytes; check rights and lifetime through the slot used, never combine rights. A bad write may affect authorized peers, not unrelated storage. Aliasing itself is not undefined behavior. Trusted software may impose stricter layouts. Copy ordering remains open in 12l.

Scope: one window only. Different windows sharing pages still require overlap-safe copy handling (§09k).

### 12l — Which write wins when memory.copy targets the same byte twice through an IPC window? (decided)

One window contains [A, B, X, X]. Copy slots 0–1 to 2–3. Even preserving the original source under 09k cannot leave both A and B in X. For a successful uncontended copy with stable mappings:

- **A — Highest logical destination offset wins (earlier recommendation):** X ends with B, as if writing in increasing destination order from the original source. Same result across bindings and copy strategies. A backward copy may need special handling for duplicate destinations.
- **B — Follow Draft 1 §13r traversal for conflicts:** backward within one memory when destination exceeds source, forward otherwise, including distinct memories. X ends with A here. Reuses direction rules but the result can change when the same pages are accessed through different windows.

Both preserve source overlap safety; neither implies an atomic snapshot, full temporary buffer or CPU alias search. This is a platform window guarantee for software and any native acceleration, not standard Wasm behavior. Verify bounded-space handling before freeze.

**Designer challenge:** applications choose their layouts; why make the CPU compensate for duplicate destinations? §09k puts base copies in software. No CPU winner selection is needed. The observable question is whether programs can rely on a particular result across copy strategies.

- **C — No guaranteed winner (chosen):** for each multiply targeted byte after a successful uncontended copy, the final value must be one of the source values destined for that byte, with no promise of a uniform winner across a page. No alias search or prescribed traversal to resolve destination conflicts. Applications requiring a specific order use separate ordered writes. This limited unspecified choice is not undefined behavior. Retain permission, bounds, revocation and source-overlap guarantees; duplicate destinations alone do not decide the separate case of a destination aliasing a later source.

### 12m — Does memory.copy preserve source bytes across hidden IPC aliases? (decided)

Two windows map [P,Q] and [Q,P]. Each destination byte has exactly one writer, so 12l does not apply. A direct forward copy duplicates P; backward duplicates Q. Neither swaps them. Independent grants can hide this overlap from the recipient. Scope: successful uncontended copy, stable mappings.

- **A — Retain source preservation (chosen; 09k, Draft 1 §§13aa–ab):** the pages swap. Base copies handle hidden aliases entirely in software. No CPU alias search or new opcode. Trusted software needs sufficient mapping identity or staging; this example can swap corresponding bytes with bounded temporary storage if the alias pattern is known. Verify the general case before freeze.
- **B — Limit overlap protection to logical overlap:** ordinary Wasm unchanged, but IPC-only aliases may expose earlier writes to later reads in the chosen logical copy direction. Simpler software, but input layout chosen by a peer can silently change results even when every destination is unique. Would narrow 09k for windows.

### 12n — Do outstanding page grants expire when their owner domain terminates? (decided)

A grants B a page; B delegates to C. A’s domain is irreversibly terminated, but the storage has not been reclaimed. Can C start a new read? §03n requires invalidation before reuse, not a specific grant cutoff before then. This is not suspension, worker exit or termination of an intermediary.

- **A — Expire at owner termination (chosen):** termination cannot complete until all grants originating with the owner are unusable for access or delegation and outstanding accesses have completed or been safely cancelled (03e). Derived access ends too. Mapped slots remain revoked until recipient release (03g–i); pending waits lose eligibility immediately at revocation, with software wakeups deferrable (06f–i). No ownerless grant lifetime; termination may interrupt useful work. Clearing before reuse remains separate.
- **B — Keep grants valid until protected teardown of the backing:** C can finish reading while storage remains assigned, but cleanup timing determines visibility and recipients may continue delegating after the only voluntary revoker is gone. Requires retaining the old ownership identity until withdrawal. No guarantee of time to finish.

### 12o — May an owner return individual pages of a live ordinary Wasm memory? (accepted in principle)

03n forbids forced loss but leaves voluntary release open. An application finishes using a large scratch buffer. It can reuse those bytes internally, but can it surrender their backing to the system while the same memory remains live? Ordinary memory has no revoked holes and memory.size must not shrink.

- **A — No destructive subrange release in the base ISA (earlier recommendation):** retain the ordinary memory contract. No new access failure or replenishment obligation. Peak allocation can stay tied up until the memory is retired. Does not preclude content-preserving backing changes, whole-object retirement or releasing borrowed window slots.
- **B — Owner-authorized discard with zero semantics:** after resolving grants and outstanding accesses, keep the range in bounds, reading as zero until rewritten. Backing can be reclaimed only if future writes can still be honored. Reserving replacement capacity can erase the RAM benefit; allowing a later allocation failure would require a new observable contract.

**Designer question — can a module give up one entire memory?** [Wasm Core](https://www.w3.org/TR/wasm-core/) has no memory.drop or unbind operation. A live instance retains its memory bindings; data.drop discards a data segment, not a memory. Unreferenced objects may be collected, not necessarily immediately. A short-lived helper instance in the same domain can own the only binding to scratch memory. Retiring it can make the memory reclaimable without terminating the main instance or shrinking any memory. Check retained imports, exports, callable references, saved continuations and grants before reuse. This is a software lifetime strategy, not a decision to allow detaching a live binding or a vote on 12o.

**Actual concern — temporary peak RAM in a long-lived application:** ordinary malloc/free operates inside the guest heap. Growth raises the logical size; free permits allocator reuse, not a portable return of physical RAM. The translator cannot infer relinquishment from arbitrary allocator bookkeeping; subsequent in-bounds loads must still work. A host can reclaim backing transparently only while preserving observable contents and access. A disposable instance is not a transparent solution for an existing single-memory binary. For cooperating applications, a separate short-lived same-domain instance can hold private scratch; a borrowed window can serve non-private scratch, but its owner can read it and local release alone does not end all grants. A gives no portable way for an unmodified long-lived heap to return its peak allocation to other domains. B would require an explicit software signal and a plan for future writes; free alone supplies neither.

- **C — Explicit owner surrender with inaccessible holes (accepted in principle):** a cooperating application can give back backing for whole pages without reducing memory.size or moving offsets. Surrendered pages are inaccessible through all bindings until explicit successful reacquisition, which may fail. No preservation of former contents or guaranteed replacement capacity. Keep protected mapping updates, outstanding-access safety and clearing before reuse. Unlike transparent swapping, surrender authorizes destruction. Neither ordinary free nor kernel memory pressure supplies consent. This is a platform extension, not a change to unmodified Wasm or approval of new opcodes.

### 12p — Can page surrender implicitly revoke outstanding grants? (decided)

An owner grants pages P and Q together, then surrenders P. Under 03d the original grant is the revocation unit. Revoking it would also end access to Q and all delegations. A recipient releasing its slot is not revocation.

- **A — Reject surrender while any live grant covers the page (chosen):** leave grants and backing unchanged. The owner can explicitly revoke and retry. Requires ordering the check with grant creation at the protected update; a prior software check alone is insufficient. No new grant splitting or collateral revocation. If surrender wins, a later grant cannot cover the hole. A revoked slot reserved by a recipient does not block surrender once revocation completes (03e, 03g).
- **B — Revoke all overlapping grants as part of surrender:** saves a separate request, but may revoke access to pages the owner keeps, cancel waits and delay completion. Requires defining what happens if surrender fails after revocation begins.

### 12q — Can an access that faults on a surrendered page be retried after reacquisition? (decided)

A worker stores through an old offset while the page is surrendered. Before fault disposition, a sibling reacquires the same logical page for a different buffer. No grant is involved. Reacquisition restores access, not the former contents or allocation lifetime.

- **A — Non-retryable (chosen):** apply 05t to this fault. A new instruction may access reacquired backing, but a handler cannot replay the faulting store. No fault-driven allocation. Software still must retire stale offsets: an access first attempted after reacquisition cannot be distinguished by its offset alone.
- **B — Allow checked retry after explicit reacquisition:** supports lazy allocation without a prior availability check. Even if the store made no partial changes, software must ensure the new allocation is intended for this operation and remains so through execution. Reacquisition may fail.

Scope: a fault caused by a surrendered hole, not ordinary preemption or temporary unavailability of preserved contents. Determine retry eligibility at the fault, not by looking up the mapping later. The offset remains in bounds; use existing page-check ordering and split-store protection (Draft 1 §§06s–t, 08w). No new trap code implied.

### 12r — Must reacquisition of several surrendered pages be all-or-nothing? (decided)

A buffer needs three previously surrendered pages. Only two can be backed. Unlike memory.grow, reacquisition does not publish a new length. Unlike surrender, it cannot destroy old data on partial success. §12p’s rejection rule for surrender is unchanged.

- **A — Guarantee one page at a time (chosen):** each checked reacquisition succeeds or leaves that page inaccessible. Earlier successes stand. Software can withhold the buffer from cooperating users until complete, then retain or surrender partial allocations on failure. Other bindings can observe individual successes under 12i; interrupted cleanup may leave RAM committed.
- **B — Require atomic range reacquisition:** publish all requested pages together or leave every hole intact. Avoids partial allocation visible across bindings but requires protected coordination of the entire range. No established need for concurrent observers to see the buffer before software makes it available.

### 12s — Must surrender of several pages be all-or-nothing? (decided)

12p rejects a surrender request if a live grant overlaps it. 12r does not determine the unit of destructive surrender. A buffer spans P and Q; Q is still granted. Reacquiring P cannot restore its discarded contents.

- **A — Individual page requests only (chosen):** each request either surrenders one page or leaves it intact. If P succeeds and Q fails, P stays surrendered. Software must treat each submitted page as independently disposable and track outcomes. No partial failure within a request.
- **B — Atomic range surrender:** a request covering P and Q fails without losing either page. Supports retaining the whole buffer on failure, but requires coordinating permissions, grants and publication across the range. A prior software check cannot guarantee rollback against concurrent grant creation.

## 13 — Consolidation checkpoint

**Designer direction:** finish the existing ISA, do not expand it. Do not convert every edge case into a vote. Consolidate consequences, carry forward unsuperseded Draft 1 rules and record conformance cases directly. If the existing decisions cannot determine a necessary CPU guarantee, show the conflicting outcomes and ask one question. Keep platform policy outside the CPU contract.

**Scope audit of §12a part 1:** §12b settles grouping, §§12c–d physical access, §12e failed mandatory handoff, §12f production debug and §§12o–s voluntary release. Two authority issues still need checking against the consolidated contract: what authorizes irreversible domain termination (not just worker retirement), and what prevents management grants outside protected boot/delegation limits. Neither requires assigning OS roles. These are potential blockers, not scheduled votes. §12a part 2’s eleven rows are specification and verification work, not eleven decisions.

**Ledger delta since §12a:** omit general physical loads/stores, explicit TLB flushes, standalone CODE.SYNC, raw BOUNDS.SET and A/D tracking faults. Preserve synchronous BREAKPOINT separately from excluded external debugging. Incorporate §§12e–s into handoff, fault, grant and memory semantics. Surrender and reacquisition each operate on one whole page; no range transaction or new opcode inferred. Include unresolved encodings and conformance checks in consolidation before freeze.

### 13a — First consolidated review edition (not frozen)

`DRAFT2-ISA.md` integrates the accepted architecture through 12s into one execution contract. This log remains authoritative. No new policy, selector, feature bit or opcode approved by consolidation. Candidate packing is isolated in `DRAFT2-ISA.md` §9.3. Keep unresolved protected operation ABIs explicit rather than reviving raw state access. Update the specification alongside the log as decisions close.

**Static verification:** compared Draft 1 §16e against §12a and the consolidated inventory. All 178 inherited primary values and 20 SYSTEM selectors accounted for, including changed, retired and pending entries. Checked numeric/scalar ranges, 63 atomic variants, candidate primary allocation collisions and 21 example instruction words. `DRAFT2-ISA.md` §10 lists 25 conformance scenarios, not executed processor tests.

**Remaining work:** use §10 as the freeze checklist. Establish how a current scoped authority authorizes irreversible retirement and how the protected launch path establishes delegation limits, without mandating OS roles. Finish protected operands, failure and diagnostic contracts and interoperability details; verify bounded software paths, cold/warm bootstrap and conformance. Do not reopen settled policy or ask for separate votes on editorial consequences.

### 13b — Does permission to exercise a management power imply permission to grant it? (decided)

**Derived retirement rule, not a new role:** 02d–h, 07q, 12b and 12n require current authority covering termination of the exact target lifetime at commitment. Reject stale or unauthorized requests without changing the target. Order with surrender and activation; prevent re-entry and complete grant withdrawal before reporting termination. System policy groups powers. No dedicated termination privilege encoding implied.

**Issue:** 02d limited the scope of a grant without settling delegation eligibility. A manager authorized to terminate workers’ domains could give that authority to a new helper before surrendering it. Unlike a page grant, the helper’s management authority survives the manager’s death (02h).

- **A — Explicit delegation only (not chosen):** require a distinct permission for passing a management power on within scope. Limits independent successors but cannot prevent proxying.
- **B — Possession suffices within scope (chosen):** a holder can already act as a proxy. Do not require a separate delegation attribute. Check current possession and scope at grant commitment, including onward grants, before the recipient first executes. Unlike proxying, installed grants can survive the grantor. This does not confer authority the grantor lacks or bypass protected launch requirements.

### 13c — Should an authorized scheduler distinguish a retired target from a temporarily unavailable one? (decided)

05f requires the caller to retain control on ordinary SWITCH refusal. Draft 1 §09g’s structural trap could instead terminate a handlerless caller and disclose private target details. Ordinary refusal must return to the caller without that trap. Actual physical failures are separate. Never expose target state to unauthorized probes.

- **A — One refusal:** smallest disclosure, but the scheduler cannot distinguish a lost activation race from a worker that died on an unhandled private fault without separate lifecycle information.
- **B — Distinguish permanent retirement for an authorized reference (chosen):** report TERMINATED while the reference still authorizes that lifetime; otherwise use UNAVAILABLE for ordinary refusal. No separate busy, fault-pending, diagnostic or termination-cause information. Allows dropping dead workers without a separate query. Reveals retirement to the authorized scheduler, not arbitrary stale-handle holders.

**ABI reconciliation:** replace the caller’s target operand with the result on every normal path (same stack shape). SUCCESS belongs to the saved caller continuation and becomes observable when it resumes, not to the activated target. Refusal continues immediately after SWITCH. Supersedes Draft 1 §09b’s no-result pop and §09g’s ordinary rejection trap. Physical failure is separate.

### 13d — How long must an authorized scheduler be able to observe TERMINATED? (decided)

A worker dies while its scheduler is suspended. If cleanup invalidates the reference immediately, the scheduler may only ever see UNAVAILABLE. The worker’s stacks and private state need not survive for this distinction.

- **A — Until explicit context-object release (chosen):** keep the retired identity distinguishable to still-authorized schedulers until authorized lifecycle software releases the object. After release old references are stale. No per-scheduler acknowledgement or guarantee every scheduler will observe death. Delayed release costs an identity record, not the stack pair.
- **B — Permit immediate automatic release:** minimizes retained state, but TERMINATED can be missed even without any explicit cleanup. Reliable retirement discovery then needs a separate software arrangement.

### 13e — May an ordinary worker’s explicit EXIT return if the scheduler is unavailable? (decided)

05h specifies successful EXIT. 05v and 12e already require retirement on root return, including a scheduler failure. An explicit EXIT from inside a call still has a possible successor. The distinction affects whether sealed code needs a failure continuation.

- **A — Non-returning EXIT (chosen):** for a valid ordinary worker EXIT use the same terminal path as root return: retire, transfer to scheduler or eligible local idle, and contain loss of both destinations as fatal under 12e. No extra error branch or worker revival. The worker cannot repair a failed route itself.
- **B — Return on ordinary refusal:** leave the worker running if the scheduler is unavailable. Allows a retry, but every EXIT site needs a valid continuation and a worker cannot independently end itself through EXIT when the route is unavailable.

### 13f — Remove BOUNDS.GET from the base ISA? (decided)

Draft 1 §§04g, 16e expose the executing context’s raw stack bounds to privileged code (SYSTEM `20`). 12j removed BOUNDS.SET. Under 05k the recovery handler runs on different stacks, so reading its own bounds does not diagnose the worker. STACK_OVERFLOW already reports both exact deficits. No other mandatory consumer found.

- **A — Remove (chosen):** keep protected bounds and entry checks, omit raw address readback. Provisioning software can retain capacities; no direct verification of the executing context’s installed bounds. SYSTEM `20` is retired alongside `21`. INVALID_STACK_BOUNDS remains for malformed ordinary returns.
- **B — Retain current-context privileged readback:** useful for checking actual startup provisioning without trusting a software record. Exposes physical stack locations and does not by itself report remaining space. Never authorizes inspecting another context.

### 13g — Should a checked management request denied at execution return a status or fault? (decided)

A domain surrenders a management power while another context in the domain is suspended just before using it. The sealed request is well-formed but no longer authorized. The CPU must refuse it without changing the target (02g, 07q). Static validation cannot settle the caller’s outcome.

- **A — Ordinary refusal status (chosen):** let the caller continue, using the same outward refusal for an unauthorized or stale target. Avoid exposing target existence or retiring a worker for a legitimate race. Software must check the result.
- **B — Synchronous fault:** a missed rejection cannot silently fall through. But an ordinary change of authority can terminate a handlerless worker; a stale-reference distinction must not leak target existence.

Scope: explicit checked management requests with no established failure result. Preserve SWITCH outcomes, Wasm traps, protected data access faults, illegal instruction handling and physical failures. No new opcode implied.

### 13h — Must a domain fault handler be able to identify the faulting module instance? (decided)

Draft 1 §§06u, 08n identified a memory binding by local index plus the interrupted MCP read from saved state. 05d removes that inspection path. One worker can call either of two instances of the same code; index 0 and offset 64 may describe different memories even at the same PC. A worker reference alone cannot distinguish them.

- **A — Preserve identification via an opaque instance identity (chosen):** an authorized same-domain handler can identify the instance at fault time for the accepted memory fault. Pair it with the existing local index. No raw MCP, binding edit, memory access right or scheduler disclosure. Requires a protected association for the fault lifetime, not necessarily another trap argument.
- **B — Report the local index only:** software must track active instances or forgo exact diagnosis and decline ambiguous repairs. Smaller diagnostic contract, but accurate identification may require bookkeeping on ordinary cross-instance calls.

**Designer question — why not expose MCP inside the domain?** MCP remains the architectural Module Context Pointer used by calls, returns and instance bindings. 05d restricts the scheduler; it does not by itself prohibit a domain-local diagnostic. Disclosing the pointer value would not by itself allow dereferencing it, but a raw address is neither a stable lifetime identity nor a Wasm memory offset. The handler needs a correlation with the faulting instance, not a walk of protected descriptors. Reuse the preserved MCP association where possible; no new identifier namespace, guest pointer or general context inspection is required. Instance plus index identifies a binding position, not the history of a grant or mapping that has since changed.

**Confirmation:** keep A. Reuse protected context information; the handler needs neither a raw address nor a second mandatory identification mechanism. Draft 1 §08n’s interrupted-state pointer cannot be passed as a readable descriptor. The event must refer to the original faulting worker even on delayed acceptance, not whichever worker ran most recently.

### 13i — May an IRQ handler resume only the interrupted worker without general scheduling authority? (decided)

09c defines final dispatch, and 09d.1 gives an isolated IRQ domain no implicit scheduler powers. 09e covers returning from recovery to the IRQ handler, not returning from the IRQ handler to an ordinary worker. A device interrupt needs no scheduling decision, but a context identity alone is not authority to resume it.

- **A — Restricted return (chosen):** permit the current IRQ episode to dispatch directly to the exact continuation it interrupted, using existing checked activation and final dispatch semantics. No general target selection or raw pointer. Reject if the worker is no longer eligible or has run elsewhere and suspended again; retain IA on rejection. Requires an episode-to-suspension association. An authorized scheduler route remains available for rescheduling or failed return.
- **B — Require scheduler authority for every worker dispatch:** an isolated handler must hand off to an authorized scheduler even to resume the same worker. No episode-specific return authority, but an extra handoff on ordinary device interrupts when the roles are split.

This concerns permission, not an additional return opcode, forced return, or device completion.

### 13j — Where does the IRQ context begin the next interrupt? (decided)

Draft 1 §§25r–s entered a fixed stub and discarded the handler via raw RESTORE. That path is gone. §09c allows another interrupt immediately after final dispatch. The route must be ready before any ordinary instruction executes. Both options supply fresh event information; neither revives a terminated context or changes 09e recovery within an episode.

- **A — Resume after successful dispatch (chosen):** preserve the IRQ context using the normal continuation rule. On the next IRQ, resume a sealed loop at the dispatch successor with the new event. First use starts at its authorized entry. Avoids a reset operation. Software must finish the old handler call and balance the loop’s stack before dispatch; dispatching from a nested call otherwise retains that call.
- **B — Re-enter a fixed protected stub:** discard the completed episode’s frames and always start the next event at a clean authorized entry. Predictable entry state, but requires special context reinitialization rather than ordinary suspension.

**Consequences:** the waiting IRQ continuation is not an ordinary scheduling target. It must be ready at successful exit even for back-to-back interrupts. A failed dispatch is still the same episode; 09e retry is not a new IRQ. Supersedes Draft 1 §§25r–s’s fixed re-entry and raw restore for IRQs.

### 13k — How does a persistent IRQ handler receive the claimed source ID? (decided)

Draft 1 §08n pushed event arguments on a fresh entry. With 13c and 13j, a dispatch successor can run immediately after refusal or on a later interrupt after success. Pushing new arguments only on success would give one PC two different stack shapes. The claimed ID is fixed at acceptance, not inferred from later pending bits. Source zero is valid.

- **A — Read the active event (chosen):** preserve the normal dispatch result. Authorized handler code reads the protected current episode’s captured ID at first entry and on each new iteration. No automatic event pushes; costs a read and a protected access path. Reuse event diagnostics if possible, no new opcode assumed. Read INFO_0 without claiming or completing anything. The captured ID remains stable through completion and dispatch refusal until episode exit.
- **B — Fixed stack delivery:** pack status and a 32-bit source ID into one 64-bit slot. Status distinguishes a new claim from refusal, including source zero. Avoids a separate read, but requires an IRQ-specific result convention and compatible initial entry. Unlike an event read, the prior dispatch result now also carries information about a later interrupt.

### 13l — Use explicit event reads for synchronous faults too? (decided)

Draft 1 §08n pushes four arguments on entry. Under 05m and 05u a handler can accept another pending fault while already running, without a new context entry. The caller-visible choice is whether acceptance supplies a fixed tuple or makes fields individually readable. In either case preserve the original worker and faulting instance association, never an editable context pointer.

- **A — Explicit reads (chosen):** reuse 13k’s read semantics for the authorized handler’s currently accepted fault. No automatic argument pushes. Keep the association stable across preemption until disposition. Read only needed fields; multiple reads if all are needed. An IRQ handler and its recovery handler must see their own events, not one shared last-event value.
- **B — Fixed tuple:** supply diagnostics as stack values on both initial delivery and later acceptance. All fields immediately available, but both paths must have room for the tuple and preserve its layout, separate from IRQ delivery.

This concerns diagnostic delivery only. It does not merge fault and IRQ routing, authorize access to unaccepted faults or choose an opcode.

**Reconciliation:** supersedes Draft 1 §§08m–o and 25r’s mandatory four-slot argument delivery and associated entry-space check. Keep ordinary function-entry checks. TRAP’s explicit diagnostic inputs are not automatic handler arguments.

### 13m — Should PHYSICAL_ACCESS_FAULT expose protected metadata addresses to the domain handler? (decided)

Draft 1 §09j and the current §7.1 expose the failed physical transaction address. A failed read of the MCP header at offset 0x20 (SOURCE 0x04) reveals MCP by subtraction. This is distinct from a logical bounds fault. §13h avoided a raw pointer in the instance identity interface, not all physical diagnostics. Address disclosure alone grants no memory access.

- **A — Omit protected metadata addresses (chosen):** for faults accessing protected descriptors, bindings, headers and mapping structures, return zero in INFO_0. Keep failure reason, source, width and restartability. Less precise hardware fault localization; no obligation to expose protected layout through errors. Apply to the actual transaction even when SOURCE is ambiguous.
- **B — Retain the exact transaction address:** preserves Draft 1 diagnostics for authorized same-domain troubleshooting. Does not authorize dereference but reveals native placement, potentially including shared protection structures.

Scope: protected metadata transactions only, not ordinary linear offsets or the policy for physical failures of ordinary data accesses.

### 13n — Omit all physical addresses from domain-visible PHYSICAL_ACCESS_FAULT reports? (decided)

Draft 1 §09k SOURCE 0x06 combines global bindings and values. A binding fault now returns zero; a value fault can legitimately report physical address zero. SOURCE alone cannot distinguish omission. Stack and instruction faults still disclose native locations. No remaining base instruction allows the handler to dereference physical RAM directly.

- **A — Uniform omission (chosen):** always zero INFO_0 for domain-visible PHYSICAL_ACCESS_FAULT. Retain INFO_1 and ordinary logical fault offsets. No classification exceptions or validity flag. Loses precise physical localization through this interface, including for authorized platform troubleshooting. Supersedes Draft 1 physical address reporting in §§09, 16, 22 and 25 and generalizes 13m.
- **B — Keep selective reporting:** preserve non-metadata physical addresses for diagnosis, with an explicit indication of address validity to avoid ambiguity. Useful for correlating failures with known physical ranges, but adds reporting rules and exposes placement.

This is one reporting policy for the remaining physical sources, not separate votes per source. It does not change protection, restartability or the boot resource map.

**Fault ledger reconciliation:** retire INVALID_CONTEXT (0x0050) without reuse. Draft 1’s inputs for this fault were raw descriptor restore/switch and editable saved status. These are gone; ordinary SWITCH refusal returns a status (13c). Physical failures and unsafe boot or handler entry retain their separate outcomes.

### 13o — Can independently authorized schedulers use the same opaque context reference across domains? (decided)

05d establishes an opaque selector, not its namespace. Two schedulers in different domains can each have authority over worker W. If one gives the other W’s reference, can it be used unchanged? This concerns SWITCH operand interoperability, not the permission to delegate scheduling. No raw pointers, implicit authority or stale reuse in either model.

- **A — Common lifetime reference (chosen):** within one protection system the same selector names the same context lifetime. Check the caller’s current scope on every use. No per-domain translation needed for shared work lists. Recipients can correlate matching references, but unauthorized probes still return UNAVAILABLE. This names a context, not a specific suspension or a grant of authority (13i).
- **B — Domain-local references:** each scheduler needs a binding in its own namespace. Reduces correlation via reference equality but requires an authorized way to establish equivalent bindings for handoff. Software can still use private local names on top of A.

### 13p — How should bounded management requests supply dynamic inputs? (decided)

For a request such as granting a page range, authority must cover the exact resource, range and rights committed. Static fields can be sealed. Dynamic values cannot live in immutable PC-relative operand records. This concerns the CPU-facing input convention, not how software constructs requests or how many opcodes exist.

- **A — Fixed stack operands per operation (chosen):** pass dynamic values in the existing protected operand slots. Sealed code knows the stack effect and accounts for temporary slots. No mutable request buffer for the CPU to reread. Current authority and resource lifetime still need checks at commitment.
- **B — A record in linear memory:** pass a checked address of a request structure. Convenient for prebuilt requests, but the CPU must validate the source range and use exactly the values it checked despite concurrent edits or interruption. Costs a data layout and another failure path.

Scope: bounded scalar inputs only, not variable-size launch data, sealed images or protected object backing.

## 14 — Closeout after 13p

No outstanding decision currently requires a designer response. This is not a binary freeze. Complete the remaining work directly: (1) tabulate protected operation inputs, results, errors and lifetime checks; (2) reconcile the candidate instruction, status, feature and diagnostic assignments and required interoperable layouts; (3) verify the resulting contracts against the conformance cases, including protected boot, wait/revocation and bounded-space alias copies. Separate static checks from unexecuted cases. Present the proposed binary contract together for review. Only open a new individual question if a concrete incompatibility prevents a correct specification; do not turn field assignments or software choices into separate votes.

### 14a — C1 binary and protected-interface review package (proposed, not frozen)

`DRAFT2-ISA.md` now integrates the candidate into its instruction tables rather than leaving unresolved duplicates. §§6.3–6.4 give fixed stack signatures, typed opaque references, authority, commitment, denial and continuation rules. Proposed SYSTEM `30`–`33` group checked requests, restricted transfers, handler-local event reads and assigned device access. They encode existing effects, not a new hardware parser or scheduler policy. §4.4 separates protected object layouts from private system records. §8.5 retains a protected bootstrap descriptor and proposes boot header major 2 for binding-relative offsets, independent of the native ISA revision. §9.3 indexes the packing choices. No proposal here overrides a recorded decision by itself.

**Static checks:** `python3 -B checks/verify_isa.py` compares the historical and candidate tables. C1 has 179 primary values, 8 SYSTEM selectors and 26 checked request forms. It checks numeric/scalar range coverage, 63 atomic variants, 21 example words and 35 unique scenario IDs. ID coverage is not behavioral coverage.

**Executed examples:** `python3 -B checks/transition_cases.py` covers 60 ordered notify/revocation/timeout schedules, registration races, bootstrap header validation, activation and stale suspension, and selected decode ordering. Separate validity and queue updates lost a wake budget in the stale-selection test. Withdrawal must invalidate tentative selection at its actual cutoff. Even a zero-match notification must order against registration. `node checks/numeric.mjs` compares a narrow i32 translation slice with Node WebAssembly, including modeled helper calls, across 686 comparisons. These examples do not execute full-system firmware. See §10 for remaining coverage and limitations.

**M3 witness:** `python3 -B checks/alias_copy.py` passed 7,381 exhaustive pairs of mappings (lengths 0–4 over three byte locations) and 10 targeted examples. A naive forward copy violated the oracle in 2,766 exhaustive cases. This supports feasibility for pre-resolved stable mappings, not revocation during a copy, performance or processor conformance. The duplicate-destination winner is an example only; §12l remains unchanged.

**Freeze gates:** review the integrated candidate once. Validate trusted provisioning and coordination, code admission, interruption, physical failure, and the rest of the scenarios against an independent execution model before claiming binary freeze or CPU conformance. Keep platform policy and implementation choices out of the ISA.

## Review queue and Draft 1 implications (not decisions)

1. **Ownership and isolation** — domain chosen above.
2. **Privilege and trust** — 02a–02h recorded; 02b finalized in 12b; grouping is system policy. §13b settles delegation eligibility. Protected boot establishes the initial ceiling.
3. **Memory** — 03a–03n.1 settle object ownership, checked mappings, whole-page grants, IPC windows and reclamation policy. §§12o–s specify cooperative whole-page surrender and reacquisition, grant exclusion and non-retryable surrendered-page faults. See Draft 1 §§05–06, 22.
4. **Code integrity** — 04a–04k establish launch trust, runtime admission, protected local translation and sealed code. Return to boot provisioning and enforcing publication. See Draft 1 §§04, 08, 15–16, 22.
5. **Contexts** — 05a–05x cover isolated contexts, handoffs, creation, fault handling, normal root return, software diagnostics and compatible-core migration.
6. **Communication** — RPC dispatch and race-free waiting belong to software (05c, 06a–06b). 06c–06g cover shared atomics, wait matching, permissions and deferred cancellation cleanup. 06h–06i assign outcomes to trusted software and settle ordering. 06j–06k settle idle and peer wakeup semantics. Verify revocation arbitration before freezing the ISA.
7. **Hardware/software boundary** — 07a–07ab.1: approved translation enforces structure; hardware enforces current authority. Dedicated globals and tables, stable table growth under software locking, no hardware growth reservations. Checked backing establishes CAPACITY; restricted `TABLE.SET.SIZE` publishes SIZE. References are opaque and untagged.
8. **Calls and stacks** — 08a–08f: independent protected stacks, retryable capacity failure, per-activation preflight, in-place parameters and results at frame base. No required duplicate result count in the function descriptor. Otherwise retain Draft 1 §§04, 20 unless superseded.
9. **Interrupts and traps** — 09a–09k: per-core external routing, IA and IE; dedicated ordinary IRQ domain per core by default. Checked dispatch exits an episode; idle uses an ordinary context. No mandatory privileged FP or bulk emulation. Select compatible native operations or in-domain software.
10. **Devices and DMA** — 10a–10e: explicit exclusive register access, verified cleanup before reassignment, explicit directional DMA buffers including bounded delegation. Further DMA details deferred.
11. **Base ISA** — 11a–11j: separate comparisons and branches; optional native integer division and remainder; one feature set and one illegal-instruction fault; fixed-width instructions, sealed operand records, simplified returns and branch cleanup, proven local initialization skips and one tail-call sequence. See §§16–20, 24.
12. **ISA completeness and verification** — trace normal execution, hostile-kernel attempts, interrupts, faults and forced reclamation before freezing the specification. Reuse §25's edge cases. Leave cache organization to implementations.
