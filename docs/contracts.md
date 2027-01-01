# Debugger HTTP API

The browser and command line use the same [Rust debugger](../crates/lab/src/debugger.rs).
The [local server](../crates/lab/src/server.rs) holds one live editor program and
one independent [First Boot board](#first-boot-system-debugger). Each command
applies to a particular pause in its own session.

## Make a first request

Start the [lab](../README.md#run-the-lab). `GET /` serves the interface. Send
commands to `POST /api` as JSON with `X-C1: 1`. Use the exact loopback address
printed by the server. If you send `Origin`, it must match that address.

```sh
curl -s http://127.0.0.1:7321/api \
  -H 'Content-Type: application/json' -H 'X-C1: 1' \
  -d '{"action":"compile","language":"wat","source":"(module (func (export \"run\") (result i32) i32.const 7))"}'
```

The reply contains the listing, `id` and `state`. Copy `id` and `state.revision`
into the next request. Both are **strings**. This step pushes `7` onto the stack:

```json
{"action":"step", "id":"<id>", "revision":"<revision>", "mode":"isa"}
```

`step`, `edit` and `control` return the new state directly. Save its `revision`,
even if the program counter didn't move. With that revision, send the same step
again. The function returns and `results` is `["7"]`.

Send one command at a time. A new compilation or server restart invalidates old
sessions. On HTTP `409`, discard the stale state and compile again. Other request
errors return `400` with an `error` string. If a reply is lost, don't replay a
write blindly: it may already have taken effect.

A loading error leaves the previous session intact. If loading succeeds but
machine setup fails (for example, the module needs more pages than allowed),
the server clears the session. Compile again before stepping.

## First Boot system debugger

`GET /boot` serves the [system debugger](../os/first-boot/README.md). The page
sends `{"action":"boot"}` to the same guarded `/api` endpoint. This replaces only
the board. The reply contains its `id`, initial `state` and `images` for the
scheduler, application, handler and idle loop. The default board uses bundled
sources. No board lets clients choose which context gets the CPU.

```json
{"action":"bootstep","id":"<board id>","revision":"<state.revision>","mode":"irq"}
```

The reply is the next state. Both tokens are required. A new board, another step
or a server restart invalidates the previous pair. Rewind also issues a new revision.

| Mode | Stop |
| --- | --- |
| `event`, `irq`, `run` | Next recorded event, next accepted interrupt, or idle. |
| `message` | Service board only: next request, first early wake, reply, rejection, acceptance, cancellation, fault or idle. |
| `isa`, `wasm`, `source` | Next machine boundary, Wasm operation or mapped line. A context change stops the step. |
| `back`, `reset`, `seek` | Replay to the previous boundary, the beginning or a numeric `target` at or before the current boundary. |

Forward commands honor up to 256 `breakpoints`, e.g. `[{"context":"b","pc":16}]`.
Use a byte PC from the selected image. Even contexts sharing code have separate breakpoints.
Use `state.active` to find the current row in `contexts` by `key`. Each row names
its image and includes decimal slot strings, frame pointers in bytes, and up to
64 bytes of bank zero as hex. These are debugger observations, not guest access.

`last` names the issuing context. IRQ acceptance has a null `last.pc`: the
interrupted instruction did not run. That is why replay uses `boundary`, not
`tick`. The board retains the last 256 `events` and stops after at most 100,000
boundaries. An earlier event’s `pc` belongs to its originating context, not the
one that gained the CPU.

### Lifecycle input

Start with `{"action":"boot","scenario":"lifecycle"}`. The reply adds `sample`,
editable Rust text. Run until `awaitingProgram` is true. This pause comes after
B’s release, before the scheduler creates C. Send the current tokens:

```json
{"action":"bootload","id":"<board id>","revision":"<revision>","source":"pub fn run() -> u32 { 91 }"}
```

On success, replace the listing with the reply, including `images.replacement`
and the new `state`. Admission advances the boundary but not the tick. It creates
no running context. The next `event` shows guest publication. `reuse` compares
the marker at B’s fault and C’s creation, without exposing a host pointer.

An invalid program returns `400` without consuming the pause. A stale token
returns `409`. Once accepted, the input is fixed for replay. Reset preserves C’s
breakpoint namespace; a new `boot` discards it. See the [board limits](../os/first-boot/README.md#replace-a-failed-application).

### Service call

```json
{"action":"boot","scenario":"ipc","ipc":{"left":6,"right":7,"mode":"stale"}}
```

`ipc` is optional for this scenario. It defaults to operands `6`, `7` and mode
`normal`. Both operands must fit `u32`. The second call uses `left + 1` with
wrapping arithmetic. The other modes are `stale`, `revoke` and `failure`.
Only these settings are editable. Reset and seek retain them.

`state.ipc.replyId` and `reply` describe B’s last visible publication in the
current reply page. `accepted` lists what A actually consumed. `requestAccess`
and `replyAccess` track live grants; `requestMapped` and `replyMapped` track B’s
slots, which can outlive revocation. `early`, `stale` and `revoked` count the
observed wakeups without a reply, stale rejections and successful withdrawals.
`fault` describes a service fault, distinct from the caller’s eventual `status`.

For cancellation and timeout the client context reports `outcome` alongside
its raw return slot (`1` or `2` in the high word). Never interpret these as
products. See [the two-call example](../os/ipc/README.md) for the page layout.

### Editable apps

`{"action":"appexamples"}` returns `examples` (private starters) and `shared`
(a pair). Submit only each editor’s `language`, `source` and `args`:

```json
{"action":"boot","scenario":"apps","apps":{"profile":"base","shared":false,"programs":[
  {"language":"rust","source":"pub fn run(x: u32) -> u32 { x.wrapping_add(1) }","args":["41"]},
  {"language":"wat","source":"(module (func (export \"run\") (result i32) i32.const 7))","args":[]}
]}}
```

Use `base` or `extended` with two or three [small apps](../examples/apps/README.md).
`shared:true` requires exactly two and binds page 1 read/write. `state.apps`
reports the profile, count, sharing mode and a 32-byte mailbox preview in hex
(`null` when private). A private context with memory reports `delta.count` at
return or trap. For a nonzero count, `offset` locates the first changed byte
and `bytes` samples up to 16 bytes there. These are differences from initialized
memory, not a store count. A rejected build preserves the current board.

`{"action":"appcompare","id":"<board id>","revision":"<revision>"}` checks the
compiled private apps without advancing the board. Each entry in `reports` gives
`status` (`match`, `mismatch` or `unavailable`) and `detail` in submission order.
The independent runs compare terminal values or traps and complete memory.
They do not validate a schedule, a shared mailbox or unsaved edits.

## Privacy walkthrough

`GET /privacy` plays back a fresh set of simulator checks. For the same recording,
send this to `POST /api` with the [usual headers](#make-a-first-request):

```json
{"action":"privacy","options":{"decision":"inspect","sample":37}}
```

Use `keep` or `inspect` and an unsigned 32-bit sample. `diagnostic` is `null`
for `keep`; for `inspect` it is the number the new app returned, including zero.
In `events`, `observation` describes what the named actor received. `evidence`
is the privileged Lab check. `outcome` concerns the attempted goal: a successful
read of the scheduler’s own local still fails to reveal the app’s local.

These are independent experiments, not one timeline or a debugger command.
No board ID, prior session or persistent owner policy participates. Replay and
navigation use only the returned recording.

## Compile

`compile` requires `language` and `source`. Use `rust` for a snippet, `wat` for
WebAssembly text, or `wasm` for hex bytes. The request body limit is 2,000,000
bytes. The [Rust compiler](../crates/frontend/README.md) has a smaller input limit.

`entry` defaults to `run`. Pass `args` as an array of strings, for example
`["6", "1"]`. The export signature determines how to parse them. `optimized`
defaults to `false` and applies only to Rust.

### A system request

Omit `system` for normal compilation. Send `{"action":"imports"}` to browse
the translator's accepted names, parameter and result types, native words and
instruction help. This works before compilation and leaves a paused program alone.

Set `system` on `compile` to choose a simulation. For example, pass
`"system":"domain","args":["$launch"]` with [domain.wat](../examples/domain.wat).

| `system` | Symbolic arguments | Imports and authority |
| --- | --- | --- |
| `domain` | `$launch` | `domain_create` and `domain_create_checked`. One successful creation consumes the plan. |
| `dispatch` | `$launch` | Same imports. The lab schedules the approved `child() -> i32` export in a fresh instance. |
| `denied` | `$launch` | Same imports and plan, but no creation power. |
| `authority` | `$launch`, `$peer` | Also `auth_grant` and `auth_drop`. Power `1` means creation for this launch only. The peer starts without it. |
| `lifecycle` | `$target`, `$context` | `domain_retire` and `context_release` for one disposable domain and its worker. |
| `probe` | None | All checked imports; no management grants, backing plans or target setup. |

Handles fill `i64` slots. A handle alone grants nothing. `state.system.profile`
identifies the exercise. Creation reports `launch` and `domain` (null until
creation); delegation adds `peer`, `granted` and `dropped`. Lifecycle reports
`target`, `context` and `targetState` (suspended, terminated or released).
IDs are decimal strings. Rewind reconstructs the exercise; Reset starts it over.
`verify` returns `unavailable` because Node has no matching platform.

### Follow a child

With `dispatch`, the parent and child share a code listing but have separate
stacks, globals and memories. Both instances count toward `memoryPages`.
The lab gives the parent scheduling power at setup, independently of creation.
Only the lab uses it: the guest cannot pass a scheduling target. After successful
creation the lab looks up the actual root and switches to it at a separate
boundary. This costs no guest instruction or timer tick. Root return resumes
the parent at its saved PC.

`state.system.active` names the worker (`parent` or `child`) shown in the panes,
even during an IRQ. `parentPc` keeps the parent's position. `childState` moves
from null to `suspended`, `running` and `terminated`; an IRQ can suspend it again.
`childResult` is a debugger-only decimal string after return, not a guest message.
The parent's results stay in `state.results`.

### Machine limits

Optional `config` fields:

| Field | API default | Meaning |
| --- | ---: | --- |
| `features` | 14 | Add the desired bits: DIV = 2, FP = 4, BULK = 8. Zero selects base C1. |
| `operandBytes` | 1,048,576 | Operand stack capacity in bytes. |
| `controlBytes` | 24,576 | Saved call stack capacity in bytes. |
| `memoryPages` | 1,024 | Total initial allocation, in 64 KiB pages. Range: 0 to 1,024. |
| `timer` | 0 | Worker steps between interrupts, up to 1,000,000. The browser starts with 64. |

Each stack limit must be a multiple of eight from 8 to 8,388,608. Selecting a
feature set changes translation, not just execution. If an operation has no
[compatible implementation](../crates/translate/README.md#explicit-limits), compilation fails.

## Step and inspect

All subsequent requests use `id` and `revision`. Older clients can omit
`revision` for `step` and `verify`, but then they cannot detect intervening steps.

| `step.mode` | Stop at |
| --- | --- |
| `isa`, `wasm`, `source` | The next machine boundary, Wasm operation or executable source line. |
| `isa_over`, `wasm_over`, `source_over` | The selected boundary after crossing any nested call. |
| `isa_out`, `wasm_out`, `source_out` | The caller. During an interrupt, `isa_out` returns to the saved worker PC. |
| `run` | A breakpoint, fault, result or execution budget. |
| `run_to_irq` | The next accepted interrupt, before the handler executes, or any earlier `run` stop. |
| `reset` | A fresh instance with the original arguments and compile settings. |

`breakpoints` holds up to 256 native byte addresses. A breakpoint stops before
execution. Run again to pass it once. A `budget` stop means the request used
its 25,000 machine boundaries; repeat the same run mode to continue. Legacy `over`
and `out` remain available. Without a line map, source modes use Wasm boundaries.
A backward jump can stop on the same operation or line. Source steps also stop
when the function changes, even if the line number stays the same.

`inspect` and `edit` take the same address:

| `target` | `index` | `offset` | `edit.value` |
| --- | --- | --- | --- |
| `stack` or `global` | Absolute slot number | 0 | Decimal integer or `0x` bits in a 64-bit slot. |
| `memory` | Memory number | Byte address | 1–256 hex pairs in address order, e.g. `"D2 04 00 00"`. |

`inspect` returns `values`, up to 256 strings. At the end it returns an empty
array. An edit replaces existing data, never code or saved frames. Input is
limited to 768 bytes. Only a paused, nonterminal worker accepts edits.

## Interrupt, rewind or inject a fault

Send `action: "control"` with one of these `command` values:

| Command | Other fields | Effect |
| --- | --- | --- |
| `inject` | `value`: 0–3 | Mark the timer (0) or an external source (1–3) pending. |
| `timer` | `value`: period | Schedule from the current worker tick. Zero cancels future deadlines only. |
| `page` | `index`: memory, `offset`: **page number**, `value`: rights | Deny access (0), allow reads (1), or allow reads and writes (3). |
| `fault` | `value`: 1 | Fail the next fetch at the current worker PC. |
| `back` | None | Replay to just before the last machine boundary, including interrupt entry or return. |

Page and fetch changes require the active worker. Replay retains earlier inputs
and discards the abandoned future. It stops recording after 100,000 boundaries
or 1,024 changes. Reset starts a new history.

## Read the reply

- **Position.** `stop` is `ready`, `step`, `interrupt`, `return`, `breakpoint`,
  `budget`, `done` or `fault`. `pc`, `sp`, `fp` and `csp` are worker byte offsets.
  `depth` counts saved calls. `steps` counts worker steps, not handler work.
- **Listing.** `isa[pc / 4]` gives the hex `word`, disassembly `text`, `function`
  and numeric input count `inputs` when known. Its `op` indexes `wasm` or is
  null. Wasm `offset` is an absolute byte offset; `line` is one-based or zero
  when unmapped. A row's `doc` indexes `docs` for its summary, stack effect
  and note. `exports` maps names to `functions` with signatures and entry PCs.
- **Data.** `stack` starts at `stackBase`. `globals` starts at slot zero.
  Both contain hex strings. `globalCount` and `memorySizes` give full extents;
  `memory` is only a preview. Use `inspect` for exact bytes. `results` contains
  display strings on success. `fault` explains a failed run.
- **Interrupts.** `machine.active` selects `worker` or `irq`. During an IRQ,
  use `machine.irq.pc`, `code`, `stack` and `frames`, not the worker listing.
  `ie` enables delivery, `ia` marks an active interrupt, and `source` is the
  captured source. `pending` lists requests still waiting. `events` records
  recent changes, `hot` counts frequent worker PCs, and `back` says whether
  replay is available.

`verify` runs the original program afresh without interrupts. Its `status` is
`match`, `mismatch` or `unavailable`; `detail` explains the comparison. The
server refuses verification while `edited` is true because Node cannot replay
changes made to a paused C1 machine.
