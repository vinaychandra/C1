# Which program may run?

Two modules can export the same function and still come from different providers.
`Admission` separates two questions: can the translator produce a valid C1 image,
and has the owner approved this particular program?

## From bytes to a running machine

1. Create an `Admission` and call `provider()` to identify the provider.
2. Pass the Wasm bytes and provider to `translate`. The resulting `Artifact`
   keeps a private copy of the package and the translated image.
3. Call `authorize` with a `Requirement`. The package bytes, producer, provider,
   export and signature must all match. The resulting `Launch` captures the
   arguments before an initializer can run.
4. `Launch::start` creates a fresh machine. `Execution::step` runs it. You can
   inspect the result and call depth without changing either.

The host supplies identity and policy. It can allow an unsigned package to run
in isolation without giving it a publisher identity or management privileges.
The simulator does not verify cryptographic signatures or enforce hardware isolation.

## What changes when you replace a function?

Suppose a caller is waiting for version 1 to return when you install version 2.
The caller still returns through version 1's code. The **next resolution** gets
version 2. If replacement fails, both the binding and version stay unchanged.

`Binding` selects a whole launch. `LinkedBinding` keeps a fixed caller and lets
you replace just its provider. Both require fresh approval and the same producer,
provider, export and signature. A warm or cold reset invalidates old providers,
artifacts, bindings and launches. It also prevents further steps in an old
execution, without erasing its recorded result.

## Linking example

`bind_linked` checks both packages. The caller must have exactly this anonymous
binary form:

```wat
(module
  (func (result i32) unreachable)
  (func (export "run") (result i32) call 0 i32.const 1 i32.add))
```

The provider supplies function zero. It must export a single `run: () -> i32`
with one type and one function body. It can use locals and control flow, but
its canonical package must fit in 64 KiB. Imports, start functions, resources,
custom sections and alternative section prefixes are rejected.

The linker replaces `unreachable` in the Wasm bytes with that body. The regular
translator then validates and compiles the combined module. Because the function
and type indices stay at zero, the linker needs no relocation. `replace_linked`
repeats this process for a new provider. An existing resolution runs its own
snapshot, even for calls it has not made yet.

## Boot memory

The boot entry takes an `i64` header offset. The host checks the descriptor,
header and entry against its saved inputs, then supplies three one-page 32-bit
memories:

| Index | Contents | Access |
| --- | --- | --- |
| 0 | Boot information | Read only |
| 1 | Firmware | Read only |
| 2 | Zeroed startup RAM | Read and write |

A store to either read-only memory faults. A physical address in the descriptor
is a value to check, not permission to use that address. The boot export may
call an initializer, but this profile rejects a separate Wasm start section.
Ordinary launches still run the start function before the selected export.

## Check the behavior

```sh
cargo test --locked -p c1-platform --test admission
cargo test --locked -p c1-platform --lib admission::tests
```

The integration tests exercise provider substitution, outstanding returns,
boot permissions and reset. The private test interrupts translated stack moves
and compares the saved state after each return. Direct `Machine` provisioning
is a trusted test interface; it bypasses this admission path.
