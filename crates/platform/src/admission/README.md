# Protected admission simulator boundary

`Admission` is a trusted host policy root. Guest code never receives it. Submit
portable Wasm bytes with a root-issued provider lifetime, then authorize against
an exact owned package, the approved producer lifetime, provider lifetime, export,
structural signature, and captured arguments. The only producer path calls
`c1_translate::translate`; there is no mutable image or raw-native admission API.
Unknown unsigned packages are permitted under explicit isolated owner policy;
no publisher identity, device rights, or management powers are inferred.

`Artifact`, `Launch`, and `BootLaunch` have private immutable contents. `Execution`
contains the real `Machine` without a mutable escape. Issue checks a shared live
reset epoch at every instruction boundary. Both cold and warm reset invalidate
old providers, artifacts, proposals, resolved bindings, and executions. New
execution receives fresh Contexts/Ownership/Devices objects. Epoch identity is an
opaque retained object lifetime, not a reusable host integer. `Rc` supplies memory
retention; it is not cryptographic authentication or hardware isolation.

`Binding` changes future *launch resolutions*. Replacement must be separately
authorized and retain the original producer, provider, export and signature.
Existing resolutions retain old code, records and metadata. That legacy API alone
is not callee-level linking.

## Bounded sealed linking (B2)

`bind_linked` authenticates **both** caller and provider against exact package,
producer/provider lifetimes, export and signature before composition or execution.
`replace_linked` accepts only a freshly authorized compatible provider of the same
provider/producer lifetime; it cannot replace the caller. Failure leaves version
and resolution unchanged. `LinkedBinding::resolve` retains an immutable translated
snapshot. Cold/warm reset invalidate bindings, resolved launches and active issue.

The supported caller is exactly the canonical anonymous binary for:

```wat
(module
  (func (result i32) unreachable)
  (func (export "run") (result i32) call 0 i32.const 1 i32.add))
```

The provider is a canonical anonymous module with exactly one `() -> i32` type,
one function exported as `run`, and one code body, at most 64 KiB of package bytes.
Its body can contain ordinary validated computation (including locals/control),
not merely a constant result. Imports, starts, resources, extra functions, custom
sections and alternate encodings of the fixed section prefixes are refused. This
intentional narrow profile needs no index relocation: provider function/type zero
remain zero. The caller's unreachable slot is replaced in **portable bytes**, then
`c1_translate::translate` validates and generates the entire sealed image, native
CALL, return records and metadata. No native rewriting, host-computed results,
mutable image escape or runtime guest linker is involved.

The fixed caller and selected provider execute in private same-instance code.
Publication affects future resolutions only: it does not retarget subsequent
calls inside an already resolved snapshot. This is not a general import linker,
cross-instance native call, or hardware authentication claim.

Exact integration evidence (`crates/platform/tests/admission.rs`):
- `linked_provider_replacement_preserves_outstanding_native_return`: enters the
  separately admitted old provider at native depth one; replaces only provider;
  new resolution returns 100, old pending return reaches unchanged caller's +1
  and returns 42 at depth zero. Old resolved snapshot remains executable.
- `linked_approval_rejects_compatible_substitution_transactionally`: unauthorized
  compatible package/provider/producer and caller mismatches are refused; failed
  replacement preserves original version and native result.
- `linked_profile_rejects_starts_resources_and_non_template_callers`: unsupported
  composition (including a trapping start) is refused before any instruction runs.
- `linked_nonconstant_provider_and_reset_freshness`: real local/arithmetic code,
  multi-byte section lengths, and both reset forms.

## Bootstrap profile

The bounded adapter accepts three private 32-bit one-page memories and an i64
header-offset argument. It checks the existing descriptor/header formats against
the owned provisioning snapshot and actual entry, then uses fresh authoritative
Ownership objects for binding 0 (read-only information), binding 1 (read-only
firmware), and binding 2 (zeroed writable startup RAM). Stores to the first two
fault through the actual native memory port. Descriptor physical numbers remain
format/provisioning assertions, not authority and not a hardware address mapping.
The exported bootstrap may call an initializer normally; a separate Wasm start
section is rejected by this bounded boot profile, never silently skipped. Ordinary
isolated launches retain the CPU's normal Wasm start ordering.

## Evidence and limits

- Integration tests exercise owned source bytes, rejected invalid Wasm/imports,
  exact identity and signature mismatches before a trapping start, native return
  values, immutable old versions, and both reset freshness paths.
- The internal Machine test interrupts after every translated overlapping stack
  move, executes an existing IRQ.RETURN test-platform stub, and compares PC,
  operand stack, FP and private call depth before finishing with all expected
  results. The handler is explicitly a test-only trusted platform fixture, not
  admitted application code.
- This producer emits initialized locals, not LOCALS.RESERVE. Admission rejects
  unproved Wasm stack/local use and raw-native submissions. Reserve-only interrupt
  behavior belongs to the separate native stack-interrupt model tests; this module
  does not claim a translated reserve-only path or an independent native verifier.
- No on-target protected translator domain, hardware write exclusion, DMA reset
  draining, multicore cache publication, cryptographic signatures, arbitrary boot
  layouts, privileged application launches, or cross-instance import linker is
  implemented here. Existing raw Machine provisioning remains a trusted test/host
  API outside this boundary, not an untrusted admission route.
