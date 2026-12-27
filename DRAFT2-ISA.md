# Wasm CPU | Consolidated ISA

**Closeout candidate C1 · ISA 1.0 target · boot interchange 2.0 · not frozen**

This is the integrated execution contract through decision 13p. C1 is a general-purpose processor designed as a protected 64-bit stack machine executing sealed, fixed-width translations of validated WebAssembly. A conforming standalone system can admit new programs offline after boot. It need not implement a Wasm decoder in the CPU.

**Reading key.** “Must” specifies an observable requirement. **System** means trusted software or platform provisioning can supply the behavior; it does not imply a new opcode. **Optional** facilities require compatible admission. **Candidate C1** integrates the proposed binary choices directly into the tables so they can be checked as one profile. The accepted behavior through 13p is unchanged. The new form assignments, stack signatures, status values, role restrictions, platform layouts and feature grouping are review proposals, not additional approved decisions. §9.3 indexes these choices. Nothing unassigned is executable by implication.

| Part | Subject |
|---|---|
| 1 | Execution model, trust and portable profile |
| 2 | Native instruction inventory and decoding |
| 3 | Values, control flow, frames and calls |
| 4 | Instance resources and publication |
| 5 | Memory, sharing, ordering and release |
| 6 | Protected transitions and execution contexts |
| 7 | Faults, recovery and diagnostics |
| 8 | Interrupts, idle, devices and boot |
| 9 | Compatibility, retired encodings and candidate assignments |
| 10 | Conformance scenarios and remaining freeze criteria |

## 1. Execution model

### 1.1 Portable program versus native image

Use [WebAssembly Core](https://www.w3.org/TR/wasm-core/) for validation and source instruction semantics within this profile. Native words are not Wasm bytecode. Validate and translate before execution. A source operation can lower to several instructions or to an approved in-domain routine. Both paths must preserve values, traps, memory effects and authority. Neither a missing native feature nor a fault permits privileged operand inspection, result injection or PC repair.

| Required source behavior | Native obligation |
|---|---|
| Wasm32 and Wasm64, multiple memories, Memory32/64 and Table32/64 independently | Respect each declared address width; never infer one resource’s type from another |
| i32/i64 arithmetic, conversions, comparisons, bit operations | Base except native division and remainder, which are optional |
| f32/f64, including saturating conversions | Scalar bit transport required; native FP computation optional |
| Multi-value functions and blocks, direct, imported, indirect and tail calls | No small signature limit from the bounded move instruction |
| funcref, externref, tables, passive segments and bulk operations | Checked table operations required; software bulk path required on base |
| Shared linear memory, atomic accesses, fences, wait and notify | Native atomic data operations and fence; software waiting and notification |

Reject unsupported modules before execution. The initial profile excludes SIMD including relaxed SIMD, typed function references beyond the basic profile, Wasm GC types and language exception handling. A Wasm trap is not a catchable exception. Platform facilities such as revocable IPC mappings and voluntary page surrender are not portable Wasm behaviors.

### 1.2 Protected identities

| Identity | Meaning and invariant |
|---|---|
| Application | Authenticated portable package plus security contract, not a particular translation or launch |
| Executable version | Exact approved instructions, records and immutable metadata; never patched after sealing |
| Domain | Non-forgeable authority and ownership boundary. Not a process hierarchy. Two launches do not share authority by name. |
| Instance (MCP) | Protected bindings and state of one Wasm instantiation; a module change alone does not change domain |
| Context | One domain for life, protected stacks and at most one current continuation |
| Resource | Authoritative object and lifetime; a module-local index, physical address or reused identifier is not authority |

The kernel may control availability. Others, including the kernel and initial system manager, need the owner's authorization to access a domain's private contents, including its code and memory. Neither manager may manufacture execution under another identity, substitute bindings or replay old state. Preserve confidentiality and execution integrity across aliases, reset, outstanding operations and reuse. No guarantee of scheduling progress, immunity to denial of service, physical attack resistance, side-channel isolation, persistent-storage security or trusted user I/O is implied.

### 1.3 Where checks belong

1. **Translation:** validate static types, stack effects, indices, mutability, field widths, legal entry paths and control flow. Prevent arbitrary entry into trusted sequences, including reserved-local access, protected target formation and privileged templates. An approved translator does not confer its own powers on the program it translates.
2. **Admission and instantiation:** verify exact provenance and target compatibility, satisfy package requirements narrowed by protected device-owner policy, establish actual import identities and types, storage limits, nonwrapping addresses, entry permissions and required privacy. Reject substitutions before any start function. Check again on authorized rebinding.
3. **Execution:** enforce current authority, isolation, dynamic ranges, safe activation and publication. A sealed instruction cannot prove a mutable grant, mapping or target is still valid. No raw descriptor-writing power follows from a management role.

## 2. Native inventory and decoding

### 2.1 Word and record format

All multibyte objects are little-endian. Instructions are 32 bits at 4-byte-aligned 64-bit byte PCs. Sequential execution advances by four. Bits 31:24 are the primary opcode. Opcode and selector numbers in encoding tables are hexadecimal unless stated otherwise. Bit positions, widths, counts and examples without a hex prefix are decimal unless marked. `Z` requires 23:0 zero. `U24`/`S24` use 23:0 unsigned/two’s complement. `U16` uses 15:0 with 23:16 zero. Concatenated fields run high to low. Group selectors occupy 23:16. Stack effects list the deepest operand first.

`P24` is a signed displacement in 8-byte units. A record is one or two aligned immutable 64-bit words **outside the instruction stream**. It does not change fallthrough length.

```text
record address = align_down(PC, 8) + sign_extend(P24) × 8
branch target  = PC + sign_extend(displacement) × 4
```

Validate the entire word, feature support and assigned subselector before reading records or consuming inputs. Unsupported or reserved instruction forms, illegal word fields, unsupported record variants and nonrepresentable target/record arithmetic are illegal. No wrapping, including the end of a record. Sealing requires zero inert record padding; execution need not recheck that padding. Any future semantic use requires explicit compatibility gating. A failed physical record read is a physical fault at the referencing PC, not an illegal opcode. Protect record lifetime like code; a branch cannot target literal data.

### 2.2 Primary opcodes

Use this table together with the C1 assignments in §9.3. `.X` uses the same operation with a record. Slots never implicitly disclose protected pointers to guest code.

| Primary | Instruction | Payload | Stack effect or transfer |
| --- | --- | --- | --- |
| `01`, `03` | NOP, SELECT | Z | No effect, or `first, second, cond → selected`; nonzero selects first |
| `02`, `07` | DROP, DROP.X | U24 count or P24 | Discard n slots without moving the remaining values |
| `04`, `05` | I32.CONST, I64.CONST | S24 | `∅ → value`. Extend to the named width and zero the high 32 slot bits for I32 |
| `06` | CONST.X | P24 | `∅ → raw 64-bit slot` from the record |
| `08`, `09`, `0A` | INT, FP, FP.SAT | Group selector, low 16 bits zero | Unary or binary operation as defined by the selector |
| `10`, `11`, `12` | JMP, JZ, JNZ | S24 | JMP consumes nothing. JZ and JNZ consume the condition on both paths |
| `13` | JMP.X | P24 | Same as JMP, using the record displacement |
| `16` | RETURN | U24 count 0 or 1 | Restore caller with no result or one result; root exit is special |
| `17`, `2F` | RETURN.PLACED, RETURN.PLACED.X | U24 result count or P24 | Restore the caller with results already at the callee FP |
| `18`, `1C` | CALL LOCAL, CALL LOCAL.X | U24 descriptor index or P24 | Enter using in-place arguments, retain MCP |
| `1A` | CALL STACK | Z | Consume exact protected descriptor/MCP pair above arguments |
| `1E`, `1F`, `2C` | UNREACHABLE, TRAP, BREAKPOINT | Z, U16 cause, or U24 breakpoint ID | Synchronous fault. TRAP retains the two diagnostic operands |
| `20`, `21`, `22`, `23` | LOCAL.GET, LOCAL.SET, LOCAL.TEE, BINDING.GET | U24 index | `∅ → value`, `value → ∅`, store and retain top, or `∅ → descriptor, MCP` |
| `24`–`27` | GLOBAL.GET direct, GLOBAL.SET direct, GLOBAL.GET indirect, GLOBAL.SET indirect, in that order | Bit 23 width, U23 byte offset (§9.3) | `∅ → value` for GET or `value → ∅` for SET |
| `28`–`2B` | TABLE.GET, TABLE.SET, TABLE.SIZE, MEMORY.SIZE, in that order | U24 resource index | `element_index → ref`, `element_index, ref → ∅`, or `∅ → count` for SIZE |
| `2D`, `2E` | STACK.MOVE, STACK.MOVE.X | U10 destination depth, U9 source depth, U5 count − 1, or P24 | Copy 1–32 slots within the current frame, preserving SP, FP and CSP |
| `30`–`3B` | Extended forms of `20`–`2B`, with primary opcode increased by `0x10` | P24 | Same operation with one record operand; global layout in §9.3 |
| `3C` | LOCALS.ZERO | Bits 4–0 encode count − 1, bits 23–5 zero | Initialize 1–32 additional local slots at SP and advance SP by 8 bytes per slot |
| `40`–`56`, `60`–`76` | Scalar linear loads and stores | U8 memory/U16 byte offset, or P24 | `address → value` for loads or `address, value → ∅` for stores |
| `57`, `58`, `59` | TAIL_CHECK LOCAL, LOCAL.X, STACK | U24 descriptor index, P24 or Z | Check capacity at FP without consuming arguments or the target pair |
| `5A`, `5B`, `5C` | TAIL_CALL.PLACED LOCAL, LOCAL.X, STACK | U24 descriptor index, P24 or Z | Enter the checked target with arguments at FP, reusing the control frame |
| `80`–`BE`, `BF` | Atomic accesses | U8 memory/U16 byte offset, or P24 for ATOMIC.X | Stack effect determined by the access variant below |
| `C0` | ATOMIC.FENCE | Z | No stack change |
| `C1`–`C6` | Optional: MEMORY.FILL, MEMORY.COPY, MEMORY.INIT, then their three extended forms in the same order | U24 memory, U12/U12 destination/source memory, U12/U12 memory/data segment, or P24 | Consume destination, fill value or source, and length on completion |
| `E0` | SYSTEM | Group selector and arguments below | Per selector. The system primary range is `E0`–`EF` |
| `3D` | LOCALS.RESERVE | U24 count | Advance SP for proven unobserved slots, no initialization |
| `3E`, `5D` | TABLE.STORE.CAP, TABLE.STORE.CAP.X | U24 binding or P24 | `index, ref → ∅`; restricted, does not set capacity |
| `3F`, `5E` | TABLE.SET.SIZE, TABLE.SET.SIZE.X | U24 binding or P24 | `new_count → ∅`; checked release publication, no allocation |

### 2.3 Numeric and memory selectors

Reuse the published Wasm numeric opcode values as group selectors within these assigned ranges. INT accepts `45`–`5A`, `67`–`8A`, `A7`, `AC`–`AD` and `C0`–`C4`. Its unary selectors are `45`, `50`, `67`–`69`, `79`–`7B`, `A7`, `AC`–`AD` and `C0`–`C4`. Other INT operations take two operands. FP accepts `5B`–`66`, `8B`–`A6`, `A8`–`AB` and `AE`–`BB`. Its comparisons and arithmetic selectors `5B`–`66`, `92`–`98` and `A0`–`A6` take two operands. Other FP operations and all FP.SAT operations take one operand. FP.SAT uses Wasm `FC` selectors `00`–`07`. Integer and floating-point operations each produce one result, with width and trap behavior as specified in §§3 and 7. The translator can erase reinterpretation operations because the slot bits already represent both types. [WebAssembly binary instruction tables](https://webassembly.github.io/spec/core/binary/instructions.html)

The scalar memory primary opcode is the Wasm memory opcode `28`–`3E` plus `0x18` for inline or `0x38` for extended. These opcodes determine access width, sign extension and result width. Keep scalar floating-point loads and stores as bit transfers even without native FP arithmetic. [WebAssembly memory instruction encodings](https://webassembly.github.io/spec/core/_download/WebAssembly.pdf#page=192)

For an atomic variant, let `variant = 7 × operation + shape`. Operation ordinals are load, store, add, subtract, and, or, xor, exchange and compare-and-exchange. Shape ordinals are i32 with 8-, 16- and 32-bit accesses, followed by i64 with 8-, 16-, 32- and 64-bit accesses. The inline primary opcode is `0x80 + variant`. `ATOMIC.X` carries the same variant in its record. Load and store have the scalar load/store stack effects. Other read-modify-write variants take `address, value` and return the old value. Compare-and-exchange takes `address, expected, replacement` and returns the old value. Narrow results zero-extend to their Wasm result width and clear unused slot bits. Apply §5.

| Record for P24 | First 64-bit word | Second 64-bit word |
| --- | --- | --- |
| CONST.X | Raw slot bits. Translator preserves the slot invariants in §3 | — |
| JMP.X | Signed 64-bit displacement from JMP.X, in instruction units | — |
| DROP.X | Unsigned 64-bit slot count | — |
| GLOBAL.GET/SET.X | Bit 63 selects width, bits 62:0 byte offset | — |
| RETURN.PLACED.X | Unsigned result count in bits 31–0, upper bits zero | — |
| STACK.MOVE.X | Destination depth in bits 33–0, count − 1 in bits 38–34, upper bits zero | Source depth in bits 33–0, upper bits zero |
| Extended index operations (except revised globals; including TAIL_CHECK LOCAL.X and TAIL_CALL.PLACED LOCAL.X) and MEMORY.FILL.X | Unsigned index. MEMORY.SIZE.X and MEMORY.FILL.X use bits 31–0 with upper bits zero | — |
| Extended scalar memory and ATOMIC.X | Unsigned 64-bit static byte offset | Unsigned memory index in bits 31–0. For ATOMIC.X, bits 39–32 hold variant `0`–`62`. Other bits are zero |
| MEMORY.COPY.X, MEMORY.INIT.X | First index in bits 63–32 and second in bits 31–0, in inline operand order | — |

Native INT division/remainder selectors `6D`–`70` and `7F`–`82` are optional, not a change to the other INT selectors. Atomic variant and shape ordinals start at decimal zero. The record variant limit is decimal 62. Invalid variants must fail before data access. Bulk primaries require optional support, including their extended forms.

### 2.4 SYSTEM (`E0`)

| Selector | Operation | Effect |
|---|---|---|
| `00` | WAIT | No stack change; authorized idle hint, §8 |
| `01` | IE.EXCHANGE | `requested → old`; core-local, §8 |
| `03` | CONTEXT.SWITCH | `target_ref → status` in the caller. See §6.2. Status 0/1/2 per §6.3. |
| `14` | CPU.INFO | `selector:i32 → value:i64`; §9 |
| `30` | Checked request | Low 16 select fixed stack signature (§6.3) |
| `31` | Restricted handoff | Low 16 select route (§6.4) |
| `32` | Event read | Low 16 select field (§6.4) |
| `33` | Device register access | Low 16 select direction and width (§6.4) |

Low 16 bits zero for WAIT, IE.EXCHANGE, CONTEXT.SWITCH and CPU.INFO. Do not infer a selector from a semantic name in this document. Protected operations in §§4–8 may be provided through checked transitions or sealed sequences rather than individual opcodes. Old administrative encodings are not a fallback.

### 2.5 Encoding examples

| Instruction | Word | Record or effect |
| --- | --- | --- |
| LOCAL.GET 7 | `0x20000007` | Fetch bytes `07 00 00 20` |
| I32.CONST −7 | `0x04FFFFF9` | Push `0x00000000FFFFFFF9` |
| I32.ADD | `0x086A0000` | Selector `6A` |
| F64.ADD | `0x09A00000` | Requires native FP |
| I64.LOAD memory 1, offset 304 | `0x41010130` | Wasm variant `29` plus `18` hex |
| I64.LOAD.X at `0x1004`, record at `0x1018` | `0x61000003` | Record words `0x0000000100000000`, `0x000000000000012C` for memory 300 and byte offset 4 GiB |
| JZ +2 | `0x11000002` | At `0x1000`, branch to `0x1008` if the popped condition is zero |
| JMP.X at `0x1004`, record at `0x1018` | `0x13000003` | Record `0x0000000000BFFBFF` targets `0x03000000` |
| LOCALS.ZERO 1 | `0x3C000000` | Zero one slot and advance SP by 8 |
| LOCALS.ZERO 6 | `0x3C000005` | Zero six slots and advance SP by 48 |
| LOCALS.ZERO 32 | `0x3C00001F` | Zero 32 slots and advance SP by 256 |
| STACK.MOVE 80,70,32 | `0x2D1408DF` | Move 32 slots from depth 70 to depth 80 |
| STACK.MOVE.X 1024,512,32, record displacement +3 | `0x2E000003` | Record words `0x0000007C00000400`, `0x0000000000000200` |
| TAIL_CHECK LOCAL 7 | `0x57000007` | Check local descriptor 7 |
| TAIL_CHECK LOCAL.X, record displacement +3 | `0x58000003` | Record contains index `0x0000000001000000` |
| TAIL_CHECK STACK | `0x59000000` | Leave the target pair in place |
| TAIL_CALL.PLACED LOCAL 7 | `0x5A000007` | Enter local function 7 using the prepared arguments |
| TAIL_CALL.PLACED LOCAL.X, record displacement −2 | `0x5BFFFFFE` | Record contains index `0x0000000001000000` |
| TAIL_CALL.PLACED STACK | `0x5C000000` | Consume the checked target pair and enter the callee |
| RETURN.PLACED 70 | `0x17000046` | Restore the caller after placement |
| RETURN.PLACED.X, record displacement +3 | `0x2F000003` | Record `0x0000000001000000` specifies 16,777,216 results already in place |

## 3. Values, control flow and frames

### 3.1 Data operations

No general-purpose register file or arithmetic flags are exposed. Each operand, local and parameter occupies an untagged 8-byte slot. i32/f32 producers zero bits 63:32; sign interpretation uses bit 31. i64/f64 use all bits. Arithmetic, comparisons, conversions, shift-count masking and bit operations follow the corresponding Wasm selector. Integer add, subtract and multiply wrap at the selected width. Integer predicates produce i32 0 or 1. Divide and remainder by zero trap; signed minimum divided by −1 traps, but the corresponding remainder is zero. An interrupted INT exposes either intact inputs and its own PC or the complete result and successor, never partial work.

Preserve signed zero, subnormals and Wasm rounding. Where a NaN result is selectable, choose positive canonical `0x7FC00000` or `0x7FF8000000000000`. Preserve exact bits for transfers and reinterpretation; abs, neg and copysign alter only the specified sign. Trapping conversions reject NaN and out-of-range truncated results. Saturating conversions map NaN to zero and clamp overflow. Software and native paths agree.

Null references are zero. Non-null representations are runtime-defined and opaque. A matching integer bit pattern does not authorize a reference. Enforce type-correct host boundaries, prevent forging and keep references out of arbitrary byte stores. Closing an external resource invalidates all copies for access without making stale handles refer to replacements. No hardware reference counting.

### 3.2 Operand transforms and control flow

`SP` is next free; `FP` points at local zero. Address local i at `FP + 8i`. GET pushes, SET consumes and assigns, TEE assigns without popping. SELECT consumes both alternatives and the condition. JZ/JNZ test the full slot, pop on either path and never implicitly clean up block operands. Jumps use §2.1; a displacement of zero selects the branch itself. Far conditionals may invert the test around JMP.X. Evaluate a br_table selector once as unsigned i32, use default if out of range. Taken branches preserve loop parameters or block results in order. No combined comparison branch is required.

`STACK.MOVE D,S,N` copies N slots from `SP − 8S` to `SP − 8D` in slot order as if from a temporary. Both ranges must be in `[FP,SP)`: `1 ≤ N ≤ 32` and `N ≤ D,S ≤ (SP−FP)/8`. It changes no pointers. Translation proves these conditions and liveness, including across chunks. Move downward in increasing address order and upward in decreasing order when overlapping. `DROP n` lowers SP by `8n`; it never moves a value. Example: `[a,b,c] → [c]` uses `STACK.MOVE 3,1,1; DROP 2` with the top at right. Cleanup executes only on the taken path.

A native stack instruction moves or initializes at most 32 slots. Pointer-only changes, reused parameters and fixed control records do not count. Interrupts may separate committed instructions. Do not repeat earlier moves after resumption. No valid entry may skip a required preflight or placement phase.

### 3.3 Protected stack pair and calls

Each published context has distinct resident operand and call storage with independent capacities and 8-byte-aligned bounds, retained during suspension. `SB ≤ FP ≤ SP ≤ SL` and `CSB ≤ CSP ≤ CSL`; limits are exclusive. No linear-memory alias, ordinary grant or debugger may reach either stack. Compiler-managed memory stacks are separate.

Let P be parameter count, L additional locals including translator locals, T peak temporary slots including target pairs, and B the destination frame base. For ordinary LOCAL calls B = SP − 8P. STACK calls additionally subtract 16: the checked descriptor is at SP − 16 and target MCP at SP − 8. For a tail replacement B = current FP. Before changing either stack or consuming inputs, check the complete activation, without arithmetic overflow:

```text
operand shortfall = max(0, 8 × (P + L + T) − (SL − B))
control shortfall = max(0, 24 − (CSL − CSP))  for an ordinary call, else 0
```

Report both exact byte deficits on failure. Count arguments once. Each nested entry checks its own needs. No ordinary push needs an additional capacity check inside the proven peak. Preserve promised space while live or validate before resumption.

| Transfer | Successful effect |
|---|---|
| CALL | At old CSP save return PC (PC+4), caller FP and caller MCP at offsets 0, 8, 16. Advance CSP by 24. Set FP=B, SP=B+8P. Arguments become writable parameter slots. Enter the descriptor’s initialization code; LOCAL retains MCP, STACK installs the checked MCP. |
| Local initialization | LOCALS.ZERO appends default-zero slots. Reserve-only advance is allowed only if full writes precede **every** observation on all reachable paths, including moves, diagnostics and reference handling. Suspension never makes stale bits live. Zero if uncertain. |
| RETURN R | R is zero or one. For an ordinary caller check at least 24 control bytes before reading or moving. Place a single result at callee FP when present. |
| RETURN.PLACED R | Ordered results already start at callee FP. Required for R ≥ 2, allowed for smaller counts. Precede with bounded moves only when necessary. |
| Caller restoration | For both returns set SP to callee FP + 8R; pop 24 control bytes and restore PC, FP and MCP. Preserve values below the result range. The caller peak covers all results. A legitimate root instead exits (§6); malformed ordinary underflow faults before the record read. |
| Tail replacement | For **all** arities run TAIL_CHECK at FP, optionally move arguments down to FP, then TAIL_CALL.PLACED. No new record; keep FP, CSP, original return destination and root status. Set SP=FP+8P, install the exact target and initialize its locals. |

TAIL_CHECK leaves both stacks unchanged. For LOCAL the source depth is P; for STACK it is P+2. Preserve the checked pair above the arguments through every move. Only the placed transfer consumes it. Never resolve a table or mutable binding again between check and entry. Example, 70 arguments and a pair in an 82-slot live frame:

```text
TAIL_CHECK STACK
STACK.MOVE 82,72,32
STACK.MOVE 50,40,32
STACK.MOVE 18,8,6
TAIL_CALL.PLACED STACK
```

A physical access failure is not necessarily a capacity failure or safe to retry. Optional live expansion is permitted **only** for the affected worker during unresolved stack overflow, before retry approval. Establish verified resident backing first. Preserve frames and independent limits. Failure changes nothing; authorized extra capacity can exceed the deficit. No automatic growth or raw bound setter.

## 4. Protected instance resources

### 4.1 Stable layout and target selection

The Module Context Pointer (MCP) selects the executing instance’s protected header. The header is 64 bytes, aligned to 64, with 8-byte fields. Zero denotes an absent category. All pointer arithmetic and extents must be valid and nonwrapping. These layouts are trusted execution interfaces, not permission for guest pointer arithmetic.

| Byte offset (hex) | Binding |
|---|---|
| 00 | GLOBALS — translated value storage and protected import bindings, not a uniform Wasm-index array |
| 08 | MEMORIES — tagged descriptor bindings |
| 10 | FUNCTIONS — protected function bindings |
| 18 | TABLES — protected table descriptor pointers |
| 20 | METADATA — shared immutable module metadata |
| 28, 30 | DATA, ELEMENTS — per-instance segment state |
| 38 | Reserved, zero |

Shared metadata begins with a 64-byte, 64-aligned header. First 32 bytes reserved for architectural fields, next 32 opaque to the CPU. Local descriptor i starts at `metadata + 0x40 + 32i`. In the 32-byte descriptor: entry PC at `00` (8 bytes), opaque runtime metadata at `08` (8), unsigned P at `10` (4), L at `14` (4), T at `1C` (4). No mandatory result-count field; `18` is not consumed as arity. Result contract belongs to sealed return sites and type metadata.

A protected 16-byte binding contains descriptor then MCP. BINDING.GET obtains one live consistent pair. Fixed local calls bypass bindings; replaceable imports use checked bindings. For indirect calls resolve the table once, check unsigned bounds, null and compatible signature before entry. Trusted software establishes type compatibility unless already proven; never compare module-local type numbers as global identities. Keep the resolved pair private and live across preemption, migration and retry. Cross-domain calls cannot use this stack path.

### 4.2 Globals

Validate indices and mutability once, then pair code only with compatible instance layouts. Numeric locations are translator-selected, naturally aligned 4- or 8-byte cells, optionally padded. Direct GET/SET select local storage. Indirect accesses follow one protected import binding to the same authoritative cell; resolve re-exports at instantiation. Never overwrite adjacent cells. Transfers are indivisible with respect to local interrupts, not necessarily globally atomic. Preserve bound storage until the last binding dies; the defining instance need not otherwise survive. Inline immutable numeric values only when identical across all instances sharing code and no other use requires storage. No unrestricted instance-field stores.

### 4.3 Tables and segments

One authoritative protected descriptor per table binds storage, published SIZE and actually backed CAPACITY in entries. References occupy 64 bits. GET and ordinary SET compare the unsigned element index against current SIZE with overflow-safe addressing. SIZE reports the declared index width. Preserve reference identity through moves and aliases.

| Action | Guard and visible result |
|---|---|
| Install backing | Checked authority, ownership, extent and continuity. Preserve existing authoritative entries and their availability. Publish CAPACITY only for usable storage. No independent capacity setter. |
| Initialize suffix | Only sealed growth code may select capacity-bounded SET. Hardware checks index < CAPACITY. Software restricts writes to the new suffix; no guest access. |
| Publish SIZE | Restricted TABLE.SET.SIZE checks `old SIZE ≤ new SIZE ≤ CAPACITY`, publishes atomically with release visibility. Readers seeing the larger size see initialized entries. No allocation or MAX edit. |
| Grow | Trusted software serializes growers across aliases and enforces defining maximum. Initialize with supplied reference. Return old size or all ones in the declared width on failure; never expose partial growth. Never steal a preempted grower’s lock. After confirmed termination recover unpublished work or retain already published SIZE. |
| Copy/fill/init | Check complete ranges before writing, including zero-length endpoints. Preserve source and overlap order; use checked element operations. Passive element values retain instantiation identity. Dropping a segment sets its effective length to zero; it does not destroy a table. |

Table growth needs no relocation gate or architectural reservation. Data and element segment drop state belongs to the instance, not to shared executable bytes. A private source-only table for passive elements is a software option, not a guest resource.

### 4.4 Protected object boundaries — proposed binary profile

Keep the byte layouts consumed by translated images distinct from private management state. All protected pointer arrays use 8-byte aligned elements unless §4.1 specifies an inline record stride. Absent resources are not dereferenceable. Instance creation checks every translated extent and immutable layout match. The reserved 4 bytes at function descriptor offset `18` are zero on production and ignored for calls. The binding table of §4.1 uses **inline 16-byte pairs**. Memory and table binding entries are 8-byte references. Direct global values use translated byte offsets from GLOBALS; indirect cells hold protected 8-byte addresses of the actual cell. Non-inlined stored references use 8-byte cells. No permission to read these physical addresses as integers follows from the layout.

A table binding selects a protected object with backing identity, published SIZE and backed CAPACITY (counts in entries). The three fields are not independently writable words in a submitted image. Checked backing proposals preserve existing entries and expose a usable count only after validation. Linear memory §5.1 uses a 16-byte prefix: physical frame in bits 63:16 of word zero, root level in 2:1 and paged flag in 0; reserve 15:3. For a compact contiguous run level is zero. Word one holds page count in 48:0, other bits zero. These are protected interchange fields where that layout is used, not an application choice of backing. Checked state outside the prefix governs holes, current permissions, grant identity and revocation. A compact run alone cannot authorize access through a surrendered hole. IPC support does not require the optional general radix profile.

If query 1 bit 0 is set, the inherited radix format uses 64 KiB tables of 8-byte entries. Index by successive 13-bit slices of the 48-bit logical page number, L0 least significant, L3 only 9 significant bits. Never truncate an index above root coverage. Invalid bit 0 (clear) means unmapped regardless of payload. If valid, bit 1 identifies a leaf, bits 63:16 hold frame number, 9:6 are ignored software fields. Require bits 15:10 and 5:4 zero. Leaf R/W bits 2/3 intersect binding permissions; non-leaves require both zero. Reserved bit violations or a non-leaf at L0 are malformed; a higher-level leaf is unsupported. No A/D checks. Never expose this as a writable page table interface.

No interchange record exists for a running or suspended context, live grant, current event, policy scope or software wait queue. Protected creation yields opaque identities, not pointers to layouts. Only exported fields and operations are interoperable. A reference or stale boot descriptor cannot reconstruct a saved state.

## 5. Memory and communication

### 5.1 Objects and bindings

Linear memory is an ordered sequence of 64 KiB logical pages addressed by byte offset. A memory index selects a binding, not a storage identity. One protected descriptor is authoritative for all aliases. The inherited 16-aligned descriptor prefix has a protected translation word at `+0` and an unsigned page count in bits 48:0 at `+8`. Backing layout is not a software-selectable addressing mode. A 64-bit binding masks off four low bits before selecting the descriptor: bit 0 R, bit 1 W, bits 3:2 reserved. Rights are independent and checked per binding, never combined across aliases. No physical contiguity follows from logical contiguity.

A manager proposes backing. Before installation, root replacement or activation, enforce current authority, exclusive object-and-offset ownership, valid extent and protection of all metadata. A mapping cannot manufacture authority. Legitimate sharing refers to the original object, not a second ownership claim. Never map stacks, execution state, protected descriptors or device registers into linear memory. No raw physical instruction bypass, including at boot.

**Publication** includes visibility on every eligible core. A subsequent access sees that mapping or a later authorized update. No stale positive translation, stale denial or separate flush obligation. Before reassignment prevent new use, drain or safely cancel old transactions and clear storage, including across reset. Preserve identity until stale references cannot reach a replacement.

### 5.2 Loads, stores and growth

Addresses use the selected memory’s unsigned width. For nonempty width W, check in order:

1. Add unsigned address and static byte offset in checked u64, then add W−1 to find the last byte. Neither addition wraps.
2. Require `(last_byte >> 16) < PAGE_COUNT` for the entire access.
3. Atomic accesses require natural alignment to transfer width. Ordinary scalar accesses allow any alignment.
4. Require binding R for load, W for store, both for read-modify-write.
5. Check each page in ascending linear address order, including mapping state, current grant and page permissions. A revoked slot reports revocation at its own page check. A lower-page failure wins over a higher-page failure. Check all pages before any part of a split store; a successful ordinary split transfer need not be indivisible.

MEMORY.SIZE returns pages in the declared width. For ordinary memory, trusted software orders competing growth, checks limits without overflow, installs authorized zeroed backing for the suffix and publishes the new count to all aliases only when usable. Preserve existing bytes and any surrendered holes. Success returns the old count; zero growth returns current size. Failure returns all ones in the index width with old size and contents intact. No dedicated growth instruction. Growth may fail for lack of suitable backing.

### 5.3 Ownership transitions

| Request | Authority and precondition | Result and refusal |
|---|---|---|
| Issue | Original owner; exact run of whole accessible pages, range and rights authorized | Create an original grant identity. Never round outward. Every byte of a granted page is exposed within its rights. |
| Delegate | Current holder of one valid grant | Same or narrower rights and range, retaining the original identity. No new ownership or independent lifetime. |
| Map | Authorized recipient, compatible rights and available slots in a designated IPC window | Reference original pages. Check each access through its own authorization. No uniqueness scan: duplicate slots are legal even for the same page. |
| Revoke | Owner selects original grant | Withdraw all derived authority, not independent grants. Success means no further use or delegation and outstanding uses complete or safely cancelled. Pending or failed is not success. No rollback of disclosed data. |
| Release slot | Recipient retires references and releases its own mapped or revoked slot | Slot becomes available without owner cooperation. No revocation or claim that other uses have stopped. |
| Terminate owner | Authorized irreversible domain termination | All its original grants and derivatives expire by completion with revocation safety. Death of an intermediary alone does not revoke earlier delegations to surviving recipients. |
| Forced reclamation | Absent owner consent, protected state must first make the old domain permanently non-resumable, including saved contexts | Suspension, creation authority and retirement of the last current worker are insufficient. Do not destroy live backing or substitute zeros. Clear before reuse. |

IPC windows contain borrowed pages only. Capacity is fixed per instance; SIZE reports capacity even if empty. Positive growth fails. Available slots lack backing. Revocation leaves an inaccessible, visibly revoked slot until explicit recipient release; it does not pin old backing. Old offsets after deliberate reuse are a software lifetime issue. Windows use the common logical page model even if ordinary backing must be contiguous.

### 5.4 Cooperative page surrender

This opt-in platform contract requires explicit cooperation, not inference from allocator writes. Neither standard Wasm nor the kernel can silently discard live bytes. A long-lived instance has no standard memory-drop instruction. Whole-object retirement remains possible after all uses are retired.

```text
backed ── owner surrender, no live grant ──> inaccessible hole
hole   ── successful explicit reacquisition ──> backed
```

Each request acts on **one whole page**. Order surrender with grant creation: a live overlapping grant rejects surrender without changing grants or backing; if surrender wins, no grant may cover the hole. Completed revocation suffices even if a recipient retains a revoked slot. All bindings see the same hole. No size change or relocation of logical offsets. Resolve old accesses and clear before reuse. Former contents are discarded; no replacement capacity is promised. Failed reacquisition leaves the hole inaccessible. Neither operation rolls back earlier successes on other pages. An access fault on a hole is non-retryable even after reacquisition. This is not transparent paging. Software must retire stale references; ordinary offsets do not carry generations.

### 5.5 Bulk memory

Base COPY, FILL and INIT are interruptible in-domain software operations. Validate all applicable logical ranges before writes, using overflow-safe arithmetic. Within each validation stage source precedes destination, even when copying backward. Empty ranges require only offsets at most the corresponding lengths; issue no data access or permission check for them. Nonempty identical ranges still perform normal checks and transfers. FILL repeats the low byte. INIT uses the instance’s passive data and effective length, zero after data.drop. A later physical failure or revocation can leave previously completed writes; do not replay them on retry.

For a successful uncontended copy with stable mappings, preserve original source bytes even across distinct bindings or hidden aliases. Copying `[P,Q]` to `[Q,P]` swaps contents. If multiple logical destinations name one byte, its final value must be one of the original source values destined for that byte. No uniform page winner or ordering promise. This is not undefined behavior, atomic snapshot visibility, or a mandate for CPU alias detection.

Software and optional native paths provide interrupt opportunities at least every 256 destination bytes and before crossing either source or destination page boundary. For progressive native forms, check logical ranges before writes. While incomplete keep PC at the instruction, SP unchanged, and the three operand slots describing remaining destination, source or fill value, and remaining length. Forward progress advances bases; backward progress shortens the remaining prefix. Advance progress for each confirmed destination write, never for a source read alone. Preserve committed progress on interruption or fault. Consume inputs and advance PC at completion. Only use a native strategy when it preserves the same alias semantics; otherwise use software. An ordinary direction rule alone is insufficient for arbitrary aliases.

### 5.6 Ordering, waits and IPC

Preserve per-core observable program order for RAM reads and writes, including globals. Atomic 8/16/32/64-bit loads, stores, RMWs including failed compare-exchange and ATOMIC.FENCE are sequentially consistent in one total order respecting each core. Atomics are indivisible against overlapping participating accesses and interrupts. Narrow RMW arithmetic wraps at access width and returns the zero-extended old value. FENCE is a full RAM barrier, not device completion. On compatible mappings of the same bytes, use one atomic location regardless of binding or window offset.

**System:** wait32/64 and notify use software coordination. Match by original memory identity and byte offset across authorized aliases; track the specific authorizing grant separately. Wait requires read, notify requires write. Validate address, alignment and permissions. Compare before sleeping: mismatch returns 1, notification 0, timeout 2. Zero timeout cannot block; negative is indefinite. Order comparison and registration with notification. Notify returns the number of committed matching wakes up to its count, not scheduler selections. A mutually trusted runtime, not an untrusted scheduler, decides outcomes.

Registration, timeout, committed match and revocation must be ordered so only one outcome wins. A committed match stands even if the worker runs later. Revocation immediately invalidates pending waits under the grant, without spending later wake budgets. Reliably queue cancellation work; actual software wakeups may be deferred. Deliver non-retryable GRANT_REVOKED when the cancelled worker runs, not a new Wasm result. A separate unsynchronized validity query is inadequate. The protected system must expose stable original object/offset equivalence and a common commit order for matching, deadlines and the actual grant cutoff to its trusted coordinator. It need not expose physical addresses, unrelated waiters or an owner’s payload to the scheduler. Revocation must not depend on an untrusted borrower running.

IPC hints may coalesce. Publish work before signaling; register intent and recheck before yielding. A cooperating scheduler must account for a signal racing with parking. Recheck after resumption. A hint is neither a counted notification nor an authenticated response. No architectural blocked state or hardware wait queue.

## 6. Protected transitions and contexts

### 6.1 Authority and executable lifecycle

A checked transition uses the actual acting domain and current target lifetime. Reject stale identity, wrong scope or unauthorized access before making the requested protected change. A failed proposal confers no new authority. Do not expose partially initialized state. A multi-step operation is not implicitly one transaction. Software chooses policy; the CPU enforces boundaries that cannot be proven statically.

**Fixed-size management inputs.** Each operation takes its dynamic scalar inputs in a fixed order and count on the caller’s protected operand stack. Include these slots in the translated peak. Use exactly the checked values, including across suspension; do not reread a mutable linear-memory request record. Recheck current authority and resource lifetime at commitment. This does not require copying variable-sized objects onto the stack or assigning one opcode per operation.

**Ordinary management denial.** Unless an operation already specifies its own outcome, a well-formed explicit management request refused at execution returns a failure status to the caller and continues at the normal successor. No synchronous fault or requested target change occurs. Unauthorized, out-of-scope and stale targets produce the same refusal without revealing target existence. This does not convert illegal instructions, data-access faults, Wasm traps or physical failures into ordinary refusals. SWITCH retains §6.2’s results.

| Transition | Required contract |
|---|---|
| Provision | Protected boot establishes initial authority and policy. One firmware/kernel domain may hold management powers; grouping scheduling and reclamation is system policy, not a mandatory split or bundle. |
| Create domain | Fresh independent identity. No parent authority by creation alone. Establish initial management grants and scopes before first execution, subject to protected launch constraints. |
| Grant management authority | After boot, current possession suffices for delegation. At commitment require the grantor to hold the requested power over the entire requested scope and the recipient not yet to have executed. Reject amplification or late grants. No separate delegation permission. Apply the same rule to onward grants. |
| Surrender management power | Irreversible for every context of the domain, including suspended ones. No later expansion beyond remaining authority. No forced in-place reduction by outsiders. Grants already installed in other running domains are independent. |
| Admit code | Require approved translation and authenticated association with the exact submitted package and contract. Owner policy may admit previously unknown unsigned Wasm for isolated use, without implied publisher identity or privileges. Kernel cannot independently approve a translator. |
| Stage and seal | Dedicated non-executable staging, exclude writers and resolve outstanding writes before publishing. Establish instruction, record and immutable metadata visibility on all eligible cores. No unsealing, patching or independent software synchronization step. |
| Bind or replace | Verify approved origin, target identity, instance and calling contract. Selective replacement affects future binding resolutions only. Keep fixed targets, live pairs, frames and saved continuations valid until unreachable. Never let storage reuse retarget a stale reference. |
| Retire domain | For forced retirement, check that the actor’s current protected management authority covers termination of the exact target domain lifetime at commitment. Reject stale targets and out-of-scope requests without changing the target. Order commitment against authority surrender, activation and provisioning. Irreversibly prevent future entry and resumption; apply §5.3 before reporting completion. Creation alone conveys no ongoing authority. Neither worker retirement nor reclamation establishes domain death. Termination grants no inspection rights. |

The standalone platform supports approved offline translation of new supported Wasm in a dedicated protected domain. Pretranslated firmware and authenticated off-device builds remain valid. No boot-only application allowlist. Application requirements are minimum constraints; owner policy may narrow choices or decline launch, not silently widen the original contract.

The device owner controls translator approval independently of the running kernel. The manufacturer may supply defaults but cannot reserve exclusive approval. The owner may choose a translator that enables inspection despite an app's restriction. A changed privacy contract requires a distinct application identity; it conveys no access to the original domain's private state (§§04b–04e of the decision log).

### 6.2 State machine

Only RUNNING, SUSPENDED and TERMINATED are architectural execution states. Construction and resource cleanup are not schedulable states. Scheduling sees an opaque reference, never an editable or exportable snapshot. Preservation is automatic. A continuation can be consumed once per suspension, not duplicated or rewound. A compatible core in the same coherent protection system may resume it with current state and authority. Concurrent activations cannot both win.

**Context references.** Within one protection system, a context reference names the same context lifetime across domains and eligible cores. Independently authorized callers can use the same reference unchanged. Copying it transfers neither authority nor a continuation. Check the acting domain’s current scope on every use. The reference is not a physical address or a selector for a particular suspension. Restricted IRQ return still requires the exact episode association (§8.1).

| Event | Effect |
|---|---|
| Publish | Publish fully authorized function entry, matching arguments, bindings, protected resident stacks and fresh root as SUSPENDED, or publish nothing. First entry follows launch policy and Wasm start ordering. Every additional context needs one-shot domain approval. An export alone is insufficient. |
| SWITCH | Check scheduling authority, target identity, compatibility and eligibility before commitment. Success preserves caller after SWITCH and activates target as one transition. Ordinary refusal leaves the caller running without activating the target. |
| YIELD | Restricted checked handoff to designated protected scheduler continuation. Resume after yield. No general scheduling power, payload authentication or blocking promise. |
| EXIT | A valid ordinary worker EXIT never returns, at any call depth. Apply mandatory retirement exactly as on root return. No successor, result or resumable continuation. Retire only this context, not its domain or siblings. Software coordinates cleanup. |
| Root return | Terminal handoff, including after tail replacement. Deliver results explicitly before exit; no automatic disclosure to scheduler. |
| Mandatory retirement | If scheduler unavailable, retire ordinary worker and activate eligible protected local idle continuation. If neither destination is safe, enter core-local fatal state. Not a substitute for safe preservation or for IRQ failure handling. |

**SWITCH result.** Replace the caller’s target slot with a status, preserving lower operands and SP. The caller’s successor is PC + 4 in each case. Physical failures are not ordinary refusals.

| Status | When observable by the caller |
|---|---|
| SUCCESS | On later resumption of the caller. The original transfer committed; this does not report the target’s subsequent fate. |
| TERMINATED | Immediately, only when the caller is still authorized to identify the retired target lifetime. No cause or private diagnostics. |
| UNAVAILABLE | Immediately for every other ordinary refusal, including self, running, incompatible, unresolved fault, stale or unauthorized reference. Not a promise that retry will succeed. |

**Retirement and release.** Until authorized lifecycle software explicitly releases a terminated context object, SWITCH by a still-authorized scheduler reports TERMINATED. Retaining this identity does not require retaining the stacks or private continuation. Release invalidates references to that lifetime; subsequent SWITCH attempts using them report UNAVAILABLE, even after identifier reuse. No acknowledgement from individual schedulers is required. Refusal does not change IE or IA. An unauthorized caller cannot distinguish retirement from other refusals.

An ordinary call can change instances within the same domain. A cross-domain synchronous import uses a service-owned context and isolated stacks. No incoming request re-enters a waiting caller. Use a separate ready receiver or fail as unavailable if none can serve. No implicit thread creation or hardware cycle detection. Software owns dispatch, identity authentication, reply matching, cancellation and stale reply rejection. Completed external effects are not undone by a failed call.

### 6.3 Protected operation ABI — proposed packing

This is the **one review proposal** for the effects in §§4–8, not an additional privilege model. `E0 30` denotes a checked request. The low 16 bits select one fixed form below, not a runtime opcode supplied by guest data. An implementation may realize a form through a sealed platform service, but that service must enforce the same input, authority, isolation, refusal and completion contract; a call to the ordinary kernel is not sufficient. Software-only policy, Wasm helpers and loops are not additional forms. Other SYSTEM selectors use §2.4.

**Notation.** Each space-separated item is one 64-bit protected stack slot, deepest first. `—` means zero slots. `status`, `rights`, `power`, `core`, `kind`, `mode`, `field`, `index` are unsigned i32 with upper bits zero. Counts, offsets, page numbers, sizes and scalar values are unsigned i64 unless stated. `rights` uses R=1, W=2 only. Width, type and extent checks apply before scaling. Names for domains, instances, contexts, memories, tables, windows, grants, bindings, scopes, plans, allocations, banks, episodes and events are typed opaque single-slot references, not native addresses. An operation determines the required kind. `0` is null for references, **not** for ordinary scalar IDs such as interrupt source zero. Reject null unless explicitly allowed. Types are enforced by the sealed interface and protected resolution, not guest tags.

**Identity.** A nonzero context reference designates one lifetime across the protection system. Other references must resolve unambiguously within the operation’s authorized namespace. Name equality does not grant rights. Check type, lifetime, current scope and any required owner consent together at use. Never recycle a bit pattern while a stale copy could name another target, including across reset of only one core. Fail allocation on unsafe exhaustion. No counter split, raw instance pointer or external snapshot format is required. A temporary authorization such as an accepted fault is also bound to the corresponding occurrence and handler. A context ID alone cannot recreate it.

**Completion.** Normal results replace all listed inputs and preserve lower slots. `status` is always topmost: 0 SUCCESS, 1 UNAVAILABLE (generic refusal), 2 TERMINATED only for an authorized SWITCH under §6.2. Non-success zeroes other output slots and does not publish the requested change. No diagnostic reason distinguishes wrong kind, stale, unauthorized or missing object. Unavailable capacity and ordinary conflicts also use 1. Check input and output peaks before admitting the sequence. Never silently truncate arguments. Unassigned instruction fields are illegal, not ordinary denials. An access fault is not a returned status. For normal completion advance PC by four, including the saved successor of a successful switch. EXIT has no successor.

**Ordering.** Check one request against one coherent target lifetime at commitment. A competing change either precedes that check or follows the committed transition. A rejected attempt cannot leave a newly exposed partial object. A pending drain is not success. An interruption must expose either uncommitted inputs or a protected continuation that cannot replay a committed effect. A completed operation leaves its result and successor; an uncertain physical failure is not an ordinary refusal or a license to retry. Independent earlier requests are never implicitly rolled back.

| Form (hex) | Effect | Inputs | Outputs | Authority and success point |
|---|---|---|---|---|
| `0001` | DOMAIN.CREATE | launch | domain status | Scoped creation plus approved immutable launch proposal. Create a fresh non-running identity, not an arbitrary PC. |
| `0002` | AUTH.GRANT | domain power scope | status | Before target first activation; require current grantor coverage of the complete power and scope, accepted by launch constraints. |
| `0003` | AUTH.DROP | power scope | status | Acting domain only. Irreversibly remove held authority in scope from all its contexts, including delegation. |
| `0004` | DOMAIN.RETIRE | domain | status | Lifetime-scoped termination; block new entry and complete owner withdrawal before success. Not an ordinary worker exit. |
| `0010` | IMAGE.SEAL | staging approval | image status | Authorized production path, verified exact artifact. Close writers, drain, seal instructions and records, establish visibility. |
| `0011` | INSTANCE.BIND | domain image bindings | instance status | Authorized instantiation plan names compatible resources, declared imports and entry constraints. Publish only after validation. |
| `0012` | BIND.REPLACE | binding expected replacement | status | Owner-authorized mutable call binding only. Compare the current version with expected; preserve old live versions. |
| `0013` | OBJECT.RETIRE | object | status | Owner or authorized teardown, only when no live use survives. Never destroy a live ordinary memory by this route. Apply withdrawal, drain and clearing before reuse. |
| `0020` | CONTEXT.CREATE | domain entry arguments stacks approval | context status | Approved root or one-shot owner authorization. Validate entry, typed argument bundle and both resident stacks. Consume approval only at suspended publication. |
| `0021` | CONTEXT.RELEASE | context | status | Lifecycle authority; require TERMINATED. Invalidate its retired identity, not a running worker. |
| `0022` | STACK.EXTEND | event stacks | status | Accepted unresolved overflow only. Install checked backing without moving live frames or reducing either limit. Does not approve retry. |
| `0023` | ROUTE.BIND | kind subject target | status | Authorized setup for the route and destination; see route constraints below. No implicit general dispatch rights. |
| `0030` | MEMORY.PUBLISH | memory old_count new_count backing | status | Checked append to an ordinary memory. Compare published count, require nondecrease and a usable zeroed suffix. Serialize with growth across aliases. Wasm growth’s result remains §5.2. |
| `0031` | TABLE.BACK | table old_capacity backing | status | Authorized backing installation; compare capacity, preserve existing entries, derive new usable capacity without publishing SIZE. |
| `0032` | PAGE.SURRENDER | memory page | status | Consenting owner, opt-in ordinary memory, one backed page, no live covering grant. Complete withdrawal as in §5.4. |
| `0033` | PAGE.REACQUIRE | memory page backing | status | Same owner and lifetime, one surrendered page. Publish fresh zeroed backing, no growth or restoration of discarded data. |
| `0034` | MAP.PUBLISH | memory expected backing | status | Authorized content-preserving change of mapping version. Check expected version and unchanged identity, rights, size and visible contents. Cannot bypass the dedicated grant or hole transitions. |
| `0040` | GRANT.ISSUE | memory first count recipient rights | grant status | Owner, nonempty whole-page range, authorized recipient and rights. Publish original grant. |
| `0041` | GRANT.DELEGATE | grant first count recipient rights | derived status | Holder of live grant. Original object page coordinates; nonempty subset, no wider rights. Preserve original revocation identity. |
| `0042` | WINDOW.MAP | window slot grant first count rights | status | Recipient, available slots, valid nonempty subrange and rights. No rounding, ownership transfer or duplicate-page restriction. |
| `0043` | WINDOW.RELEASE | window slot expected | status | Recipient, one live or revoked slot matching the expected grant lifetime. No peer revocation. A revoked slot can still match its retained identity. |
| `0044` | GRANT.REVOKE | grant | status | Owner revokes original only. Completion includes all derived uses, wait invalidation and outstanding access disposition. |
| `0050` | FAULT.ACCEPT | context | status | Authorized idle recovery handler accepts this worker’s pending fault exactly once. Refuse while busy. Direct first delivery already establishes acceptance. |
| `0051` | FAULT.RESOLVE | event mode | status | Only current accepting handler. 0 retire worker, 1 approve checked retry. Consume on success, never switch implicitly. Rejected recovery leaves the pending obligation intact. |
| `0060` | DEVICE.ASSIGN | bank domain approval | assignment status | Authorized exclusive bank assignment only after verified isolation and cleanup. No derived DMA rights. |
| `0061` | DEVICE.WITHDRAW | assignment | status | Authorized withdrawal: close old register access and resolve outstanding uses. A bank not proven clean remains unavailable for reassignment. |

**What a plan means.** A plan input is a reference to an immutable, lifetime-checked proposal from protected boot, approved admission or authorized resource provisioning. It is neither a pointer to an unchecked request buffer nor authorization itself. Validation must bind the following contents to the exact objects used. No ABI for exchanging the platform’s private records across machines is implied.

| Reference | Minimum protected contents and validation |
|---|---|
| launch, approval | Exact package and contract, instance or operation, approved producer, intended domain and scope, authorized entry and applicable lifetime. A context approval binds its entry, arguments and resources; it cannot be replayed. Boot installation is the only origin of initial management authority. |
| power, scope | `power` indexes a protected platform-provisioned set of permissible effects. `scope` identifies the covered resources or policy range, not a mutable caller-supplied list. Compare effective coverage, not just numeric IDs. Software may group powers. Neither selector grants access to private contents. |
| staging, image, bindings | Stable executable, operand pools, translation requirements, target revision/features, compatible protected metadata and an ordered, checked instance binding set. Replacement uses the expected old binding lifetime and exact replacement pair. |
| entry, arguments, stacks | Function and owning instance, ordered parameter values under its validated signature, and exclusive operand/control allocations with byte capacities. No raw frame input. Extension verifies continuity and preserves all checked live ranges. |
| backing, expected | Target lifetime, authorized allocation extents and logical coverage. Verify exclusive ownership, extent arithmetic and visibility; `expected` is the exact prior resource version or grant lifetime named by the form, never an address. A backing plan is not able to change a target identity. |
| bank, assignment | Protected platform register-bank identity, assigned domain, allowed register ranges, widths, directions and assignment lifetime. A reference to an old assignment never selects a new one. |

These are abstract system interfaces, not a requirement for hardware to parse manifests or implement policy. A standalone platform must supply the protected creation, validation and release paths for these inputs. Do not assume a signature, numeric handle or software convention alone enforces them.

### 6.4 Dispatch, event and device forms — proposed packing

`E0 31` selects a restricted handoff using the low 16 bits. The actor and protected route are implicit. No guest-provided PC or target operand. All successful transfers check eligibility and preserve the applicable activation and authority rules. No control flow may enter a form requiring a handler role merely by supplying a number. These are modes of checked handoff, not a freestanding IA-clear or raw interrupt-return facility.

| Low 16 (hex) | Operation | Stack effect | Rule |
|---|---|---|---|
| `0000` | YIELD | `— → status` | Restricted scheduler route. Refusal continues locally with 1, success returns 0 on eventual resumption. No target-lifetime disclosure. |
| `0001` | EXIT | `— → no continuation` | Ordinary worker only; §6.2 mandatory retirement. No failure branch. |
| `0002` | IRQ.RETURN | `— → status` | Existing restricted final dispatch to the exact interrupted suspension. 1 on current-episode refusal, 0 on next IRQ after success. |
| `0003` | IRQ.SCHEDULE | `— → status` | Existing restricted final dispatch to an eligible designated ordinary scheduler, not arbitrary worker selection. Same result convention as IRQ.RETURN. |
| `0004` | IRQ.RETRY | `— → status` | IRQ recovery context after checked approval; activate only the original IRQ continuation on this core without ending IA. On success the recovery context receives 0 when next activated. |

`ROUTE.BIND` kinds (decimal): 0 context → designated scheduler, 1 domain → local fault handler, 2 core → external IRQ entry, 3 core → local idle, 4 core → IRQ scheduler destination. `subject` denotes that context, domain or unsigned core ID as appropriate. `target` is an authorized compatible context, not an entry address. Only the owner may register its recovery handler; a null handler unregisters future delivery, never redirects an accepted fault. A route change cannot strand a live mandatory continuation or redirect current recovery. Keep the existing IRQ return association until episode exit. Ordinary scheduler execution is not an IRQ-internal handoff. Publish the worker’s return route before allowing unprivileged execution. A rearmed handler is not an ordinary worker target.

`E0 32` selects a **non-consuming read** by the current authorized handler: `— → value, status`. Low 16 bits: `0000` CAUSE, `0001` INFO_0, `0002` INFO_1, `0003` accepted fault occurrence reference, `0004` original worker reference, `0005` opaque faulting instance for a linear-memory fault. The latter three are synchronous only. Absent, disallowed or inapplicable fields return zero and 1, not stale state. Valid zero data returns zero and 0. An unknown encoded selector is illegal. Resolution requires the current occurrence, not the worker reference. An IRQ return never takes a worker reference as proof. No handler arguments are pushed automatically.

`E0 33` is checked register access. Low 16 bits: bit 2 is write, bits 1:0 encode log2 bytes (0…3); bits 15:3 zero. Read `assignment, byte_offset → value, status`; write `assignment, byte_offset, value → status`. Offsets are relative to a bank, never physical addresses. Check current assignment, direction and authorized extent before device issue. A stale or unauthorized assignment is an ordinary denial without bus effects. For an authorized register request validate width, alignment, implemented offset and register direction in that order. Violations report physical reasons `05`, `06`, `01`, `07` respectively. Zero-extend reads and store low bits. Confirm the access before success. A successful platform stop request has no successor. An uncertain failure cannot become a retryable denial.

**Restricted forms:** admission proves handler and trusted-template entry paths. Non-returning forms cannot silently fall through on an invalid path. A structurally valid form outside its authorized role must not grant any effect; for status-returning forms report generic refusal. A malformed sealed path with no refusal continuation is an admission error, not a new service entry. Preserve existing interrupt, physical failure and fatal-containment rules.

## 7. Faults, diagnostics and recovery

### 7.1 Precise boundaries

Capture the faulting native PC in protected state. Reject invalid words before accessing records. When a failed preflight, invalid index or permission denial raises a fault, preserve operands and do not commit the denied transfer. An ordinary status result such as SWITCH refusal is not a fault. A completed transfer of control stands even when fetching its destination fails: preserve the selected PC and post-transfer state. A recognized eligible interrupt at retirement precedes a next-instruction fetch fault. Ignore failures on abandoned paths. Successfully completed stack moves and bulk writes are not replayed. Do not assume physical failures roll back transactions.

CAUSE is a 64-bit value: bit 63 identifies asynchronous interrupts, bits 62:16 zero, bits 15:0 unsigned code. INFO_0 and INFO_1 are 64-bit diagnostics with unused bits zero. Fault information is for authorized domain recovery only, not scheduler-visible saved state. Numeric codes below are hex. A protected fault record is not writable execution state.

**Event association.** On synchronous delivery, associate the accepted fault with the original worker and its protected fault record, including after delayed acceptance. Do not substitute the most recently running context or pass a readable saved-context pointer. Use no space on the faulting worker’s stacks. An external interrupt is a separate event; it does not convey the interrupted worker’s domain-local fault diagnostics.

**Explicit event reads.** The authorized handling context reads CAUSE, INFO_0 and INFO_1 individually from its current event. Neither initial delivery nor acceptance of another fault automatically pushes diagnostic arguments. Reads do not consume or resolve the event. Synchronous diagnostics remain associated with the accepted fault across preemption until disposition, not with the last event on the core. Pending but unaccepted faults cannot replace those fields. On disposition the old record is no longer readable as the current fault. If an IRQ handler faults, its recovery handler reads the synchronous fault; after checked retry the IRQ handler still reads the original IRQ event. These rules do not confer access to another handler’s event.

| Code | Event | Diagnostic meaning |
|---|---|---|
| 0000 | ILLEGAL_INSTRUCTION | Zero-extended native word, zero. Includes absent native extensions. |
| 0001 | Retired | No unimplemented-instruction emulation trap |
| 0002 / 0003 | UNREACHABLE / BREAKPOINT | Both zero, or breakpoint ID and zero. BREAKPOINT is synchronous, not an external debugger interface. |
| 0010 / 0011 / 0012 | INTEGER_DIVIDE_BY_ZERO / INTEGER_OVERFLOW / INVALID_CONVERSION | For native arithmetic: zero-extended instruction word, zero. No result. |
| 0020 / 0021 | MEMORY_OUT_OF_BOUNDS / MEMORY_PROTECTION | Effective start, memory info. Truncated start only for arithmetic overflow. |
| 0022 / 0023 | PAGE_FAULT / ATOMIC_MISALIGNED | First touched byte in failing page or effective start, memory info |
| 0024 | GRANT_REVOKED | Distinct cause at access or cancelled wait. Never retry. |
| 0030 | STACK_OVERFLOW | Operand deficit, control deficit in bytes |
| 0031 | INVALID_STACK_BOUNDS | Malformed ordinary return, both fields zero |
| 0040 / 0041 / 0042 | TABLE_OUT_OF_BOUNDS / NULL_REFERENCE / INDIRECT_CALL_TYPE_MISMATCH | Attempted starting element, local table index. Zero both for nontable uses. No raw references or signature data. |
| 0050 | Retired | No raw descriptor restore. Ordinary SWITCH refusal returns a status. |
| 0060 | PHYSICAL_ACCESS_FAULT | INFO_0 always zero; INFO_1 describes the failure |

TRAP uses an approved synchronous U16 cause (never a reserved or retired code), reads INFO_0 and INFO_1 from the two top slots (deeper first) without popping them and cannot synthesize interrupt authority. An arithmetic helper must raise the actual language outcome, not restart a TRAP loop. No forged restartability through a software-supplied diagnostic bit. Producers may not synthesize a physical hardware failure or an IRQ by supplying an event code.

**Linear INFO_1:** memory index bits 31:0; attempted R and W bits 32 and 33; page reason 36:34 (0 unmapped, 1 protection, 2 retired, 3 malformed, 4 unsupported); level 38:37 for applicable page walks. Bounds reason 40:39 = 0 logical, 1 start overflow, 2 last-byte overflow. Width 43:41 = 0/1/2/3 for 1/2/4/8 bytes, 7 for variable. Use original full width for split linear accesses. A surrendered hole is in bounds but inaccessible, not a revoked borrowed grant. Record non-retryability at fault time.

**Faulting instance.** For an accepted linear-memory fault the authorized same-domain handler must be able to correlate an opaque identity with the instance executing at the fault, not the handler’s instance. Preserve that association through pending delivery and disposition. Together with the reported local index it identifies the binding position, not a snapshot of backing or permissions. It grants no read, write, entry or inspection rights. Do not expose a raw MCP through this interface or disclose the identity to the scheduler. The returned opaque instance reference follows §6.4. Its numeric value is not an MCP.

**Physical INFO_0:** always return zero in domain-visible PHYSICAL_ACCESS_FAULT reports, for every source and reason, before or after issue. Zero conveys no address, even if the failing physical address was zero. This does not suppress logical offsets in other fault classes or change the boot resource map.

**Physical INFO_1:** bits 0 R, 1 W, 2 fetch (implies R), 5:3 log2 transaction bytes through 64 or 7 unknown, 6 safe restart, 7 atomic, 15:8 source, 23:16 reason. After issue describe the failed transaction; before issue describe the rejected original transfer. Address omission does not change these fields. No speculative device transaction. Restartable means safe at the saved PC with all already committed effects accounted for. Zero does not mean the device did nothing.

| SOURCE | Architectural resource |
| --- | --- |
| 0x00 | Unknown |
| 0x01 | Instruction fetch |
| 0x02 | Operand stack |
| 0x03 | Call stack |
| 0x04 | Module context header |
| 0x05 | Shared module metadata |
| 0x06 | Global binding or value |
| 0x07 | Function binding |
| 0x08 | Function descriptor |
| 0x09 | Table binding |
| 0x0A | Table descriptor |
| 0x0B | Table element |
| 0x0C | Memory binding |
| 0x0D | Memory descriptor |
| 0x0E | Page table walk |
| 0x0F | Linear memory data in ordinary memory |
| 0x10 | Execution context descriptor |
| 0x11 | Checked device register access |
| 0x12 | Implicit PC-relative operand record read |
| 0x13 | Retired |
| 0x14–0xFF | Reserved for future extensions |

| REASON | Name | Meaning |
| --- | --- | --- |
| 0x00 | UNKNOWN | Unclassified failure |
| 0x01 | UNMAPPED | No physical resource at the address, including addresses outside the implemented windows |
| 0x02 | ACCESS_DENIED | Physical protection rejected the access |
| 0x03 | BUS_ERROR | Generic interconnect or transaction failure |
| 0x04 | TIMEOUT | Transaction failed to complete in time |
| 0x05 | UNSUPPORTED_WIDTH | Target does not support the requested width |
| 0x06 | UNSUPPORTED_ALIGNMENT | Target requires different alignment |
| 0x07 | UNSUPPORTED_OPERATION | Target does not support the requested operation |
| 0x08 | MEMORY_ERROR | Uncorrectable memory integrity failure |
| 0x09 | DEVICE_ERROR | Device reported an internal failure |
| 0x0A | RESOURCE_UNAVAILABLE | Target is temporarily unavailable |
| 0x0B–0x7F | Reserved | Future architectural extensions |
| 0x80–0xFF | Platform-defined | Platform-specific extensions |

### 7.2 Disposition

1. Route synchronous faults to the faulting domain’s authorized pre-provisioned handler context with a separate resident stack pair. No live handler: retire only the worker. No general scheduler access to private diagnostics.
2. A busy handler leaves the worker SUSPENDED with a protected pending fault, ineligible for ordinary activation. Accept a fault at most once; no hardware queue order or fairness guarantee.
3. Handler fault: no recursive entry. Retire the handler and any worker whose accepted recovery was interrupted before commitment. Unaccepted pending records survive for a domain-installed replacement or termination. New faults with no live handler follow the absent case. Never revive a retired identity.
4. A language trap ends the invocation. Non-retryable faults retire the worker, including faults on IPC window data access and access to a surrendered hole. Ordinary creation is the only replacement path. A handler cannot supply substitute results. No rollback of other visible effects.
5. For a proven restartable implementation fault only, an authorized handler may repair and approve retry. Complete necessary repairs before approval. Approval consumes the disposition, leaves the worker suspended and eligible, and lets the handler continue. Recheck current authority at actual execution. Do not convert permission for different backing into permission to replay a stale operation. An unsafe stack preservation failure or uncertain device write cannot be retried.

Production execution excludes external halt, step, execution breakpoints and watchpoint disclosure, including retained hit records. Authorized software instrumentation may export selected diagnostics; no direct protected frame inspection.

## 8. Interrupts, devices and boot

### 8.1 Core-local delivery

IE (delivery enable) and IA (active episode) belong to the core, never to the saved worker. A protected external route is independent of optional synchronous fault registration. Workers without handlers remain preemptible. Establish a valid route before relying on preemption. Only authorized code may exchange IE: zero clears, any nonzero sets, replacing its input with the previous 0 or 1 atomically. A pending interrupt enabled by the exchange observes the completed instruction.

- A source is eligible when enabled, pending and not in service. Accept when delivery is enabled, IA clear and the route valid. Claim the highest unsigned priority, rotating ties at each successful claim. Zero is valid for both priority and source ID. Report `CAUSE=0x8000000000000000`, captured unsigned 32-bit ID in INFO_0, INFO_1 zero. Preserve the interrupted continuation without exposing it.
- **IRQ event access:** on initial entry and subsequent activations the authorized IRQ handler explicitly reads the current episode’s captured source ID from INFO_0. The read does not claim, acknowledge or complete a source. Pending changes and source completion do not replace the captured ID. Neither entry nor resumption pushes event arguments or packs the ID into the preceding dispatch result. A refused dispatch leaves the same event available; a new acceptance supplies a new event even if the ID repeats.
- Claim clears pending and sets in-service. A new edge during service remains pending; additional requests may coalesce. Explicit valid completion by source ID clears in-service, retaining pending edges. An asserted level can reassert. Completion is independent of episode exit.
- Acceptance opens IA. No nested maskable delivery; higher-priority arrivals wait. Default: a dedicated ordinary IRQ domain and exclusive resident recovery context per core. A synchronous IRQ fault belongs to that domain. After repair, the recovery context can activate only the original IRQ continuation on that core via its restricted route, retaining IA. No implicit scheduling privilege.
- **Restricted IRQ return:** the active handler may dispatch to the exact eligible suspension created by this episode without general scheduling authority. Neither a raw pointer nor arbitrary target selection is permitted. Reject if the suspension was consumed, even if the same worker is suspended again. Failure leaves IA set and permits an authorized scheduler handoff. The permission expires at episode exit; it neither completes a device request nor requires returning to the interrupted worker.
- **Persistent IRQ context:** first acceptance uses the authorized initial entry. Successful final dispatch preserves the handler at the instruction following dispatch, ready for the next accepted interrupt even if no ordinary instruction intervenes. Resume that continuation with the new event, not the previous event or a reset stack. Ordinary scheduling cannot consume an IRQ entry waiting for its event. A refused dispatch continues in the current episode without a new event. Same-episode recovery resumes the faulting operation rather than starting a new iteration. Sealed handler code must balance stack use across iterations.
- Successful authorized final dispatch to ordinary execution clears IA and sets IE together. Ordinary dispatch enables delivery; a previous mask is not restored. Failure does not commit the transition. Re-evaluate eligible interrupts before the selected worker’s first instruction, preserving its continuation if interrupted. Never mistake internal recovery for final dispatch.
- If no runnable work, dispatch the ordinary protected per-core idle context. WAIT neither claims an interrupt nor changes masks. An already eligible source prevents sleep, and one becoming eligible during entry or sleep wakes the core even if delivery is masked. Early returns are legal. Defer delivery across the final work check and wait, then recheck. A recovery path that could have consumed a wake must redo the check before sleeping. On multicore platforms authorized software can pend a peer interrupt after publishing work; stores alone need not wake a core.
- Unsafe trap entry, failure to preserve required state or loss of the final safe active IRQ continuation stops the affected core. Suppress further execution and normal entries, signal FATAL and an 8-bit reason independently of ordinary memory writes. No invented device completion or automatic global reset.

### 8.2 Checked device access

No linear MMIO. Authorize each explicit operation against the current assigned bank, offset, direction, width and alignment before issue. One domain per bank at a time; IRQ receipt grants no register rights. Reject stale references. Issue only on the selected path after older instructions resolve. Preserve per-core program order between devices and between RAM and devices in both directions. Retire only after interface confirmation, distinct from completion of the triggered work. Reassignment requires verified exclusion, drained old activity and removal of residual sensitive state. Otherwise leave the bank unavailable.

DMA is denied by default. Where supported, limit it to explicitly authorized buffers and directions, including descriptors. Borrowed authorization must remain within the original grant; successful withdrawal covers derived uses. A register assignment alone grants no RAM access. Further DMA mechanisms are out of scope.

### 8.3 Inherited platform register contract

The controller and timer below are platform banks, **not** general physical address instructions. Controller base is 64 KiB aligned. Require aligned 32-bit accesses. Use physical fault reasons for unsupported width, alignment, operation and unmapped reserved offsets before effects. The source block for ID i starts at `0x10000 + 16i` from base.

| Offset | Register or region | Access |
| --- | --- | --- |
| 0x0000 | MAX_SOURCE_ID | Read-only |
| 0x0004 | CAPABILITIES | Read-only |
| 0x0008 | COMPLETE | Write-only |
| 0x000C | ERROR_STATUS | Read, write one to clear |
| 0x0010–0xFFFF | Reserved | Fault |
| 0x10000 onward | 16-byte source blocks through MAX_SOURCE_ID | See below |
| Remainder of final source page, if any | Reserved | Fault |

| Offset | Register | Access | Purpose |
| --- | --- | --- | --- |
| 0x0 | CONFIG | Read/write | Priority, trigger mode and polarity |
| 0x4 | STATUS | Read-only | ENABLE, PENDING and IN_SERVICE |
| 0x8 | SET | Write-only, write one to set | ENABLE and PENDING |
| 0xC | CLEAR | Write-only, write one to clear | ENABLE and PENDING |

| Register | Bits | Meaning |
| --- | --- | --- |
| MAX_SOURCE_ID | 31–0 | Highest valid source ID, inclusive |
| CAPABILITIES | 3–0 | Number of implemented priority bits, 1–8, initially 3 |
| CAPABILITIES | 31–4 | Reserved, read as zero |

| Bit | Flag | Condition |
| --- | --- | --- |
| 0 | INVALID_SOURCE_ID | The supplied ID is outside the configured source range |
| 1 | SOURCE_NOT_IN_SERVICE | The ID is valid but the source is not in service, including a duplicate completion before another claim |
| 2 | INVALID_RECONFIGURATION | A trigger change was attempted while the source was enabled or in service |

Invalid completion has no claim effect; set the corresponding sticky error. CONFIG bits 7:0 priority (upper bits implemented), 8 edge vs level, 9 falling/low vs rising/high, 10 and 11 read-only mode and polarity programmability. Fixed fields ignore writes. Only change effective trigger while disabled and not in service; otherwise reject with error bit 2. STATUS bits 0, 1, 2 are enable, pending and in-service. SET/CLEAR use write-one bits 0 and 1. Reserved fields do not grant additional powers.

Timer bank: dedicated aligned 64 KiB region, naturally aligned atomic 64-bit accesses only. Other offsets unmapped.

| Byte offset | Register | Width | Access |
| --- | --- | --- | --- |
| 0x00 | COUNTER | 64 bits | Read-only |
| 0x08 | COMPARE | 64 bits | Read/write |
| 0x10 | FREQUENCY_HZ | 64 bits | Read-only |

COUNTER wraps modulo 2^64. COMPARE all ones disarms; otherwise assert while unsigned COUNTER ≥ COMPARE. Completing a timer claim must reflect the latest ordered COMPARE update. No stale redelivery after disarm. Timed waits round up to timer resolution and account for rollover.

### 8.4 Protected startup

At reset release supply a validated boot context, protected ready bindings for boot information, firmware data and writable startup RAM, usable stacks, code and metadata. IE and IA start clear. Reset establishes visibility for code and records, including replaced images at reused addresses. Old transactions cannot repopulate or corrupt new state. Preserve ownership and clearing guarantees across reset. Failed initial context installation enters fatal state before executing a partial image.

The generated bootstrap can call the initializer and then the boot function. Retain the single i64 boot information argument as an offset in the authorized binding; use bound offsets for referenced tables, data and startup COPY/ZERO ranges. A physical memory map describes resources, never access rights. No general physical access even in the initializer. Establish protected metadata through provisioning or checked updates. An ordinary boot function may return to a stub; a legitimate context root return follows §6. Platform shutdown, reset and reporting use authorized platform control, not a general HALT instruction.

On the initial single-core platform every CPU reset clears controller enable, pending, in-service, priorities and errors. Start tie rotation at ID zero. Sample current edge levels without synthetic edges; asserted levels can pend while disabled. System reset starts COUNTER at zero and COMPARE disarmed. Core-only reset retains the running counter and comparator; an existing deadline may become due during reset.

### 8.5 Bootstrap interchange — proposed protected profile

The reset descriptor is a protected platform input, never a supervisor login to another domain. Provision it before releasing reset. It is 128 bytes aligned to 128, little-endian u64 words with the following hex offsets. This profile replaces the old software-writable context restore layout; it is **not** an alternate input to SWITCH.

| Offset | Content |
|---|---|
| `00`, `08` | Approved aligned bootstrap PC and protected MCP |
| `10`, `18`, `20`, `28` | SP, FP, SB, SL for the resident operand region |
| `30`, `38`, `40` | CSP, CSB, CSL for the resident call region |
| `48` | Protected preprovisioned bootstrap context identity, not a save address |
| `50`–`78` | Zero on production; no TCP, worker interrupt mask, writable authority or pending event |

Check the descriptor address before reads, then required reads before structural checks. Match the entry, MCP, resources and fresh identity to protected provisioning. Validate alignment, full extent and ordering (§3), nonoverlap, resident backing, and `CSP = CSB`, `FP = SB`, `SP = SB + 8`. The initial slot at SB holds the unsigned boot-header offset; validate that the boot binding can read it. Allow the no-parameter initializer to return without consuming that slot. The next ordinary call consumes it as the boot function’s sole i64 argument. No pre-reset saved continuation substitutes for the boot object. The initial route and authority ceiling are protected configuration, not established by executing writes to this header.

**Binding convention.** Bind bootstrap linear memories 0, 1 and 2 to read-only boot information, read-only firmware data and writable startup RAM respectively. Keep their data disjoint from writable execution metadata and validate extents before first use; do not round a mapping into a neighboring private range. Header and referenced offsets below are relative to binding 0. The platform may supply a prebuilt image of the information. Addresses in *resource descriptions* stay physical and grant no register or RAM access. Startup data initialization is not the ownership clearing boundary.

**Header.** Use the existing `WASMBOOT` magic, with **boot format 2.0** to distinguish offsets from the incompatible physical-pointer format. This is not CPU.INFO’s ISA version. The header is 64-aligned and initially 256 bytes. Each item is u64; all unlisted slots zero. Producers zero reserved bits; readers ignore unknown compatible additions. Require major 2, support the required minor, check minimum sizes and full ranges before use.

| Offset | Value |
|---|---|
| `00`, `08`, `10` | ASCII bytes `WASMBOOT`, `(2 << 32)`, header extent ≥ 256 |
| `40`, `48`, `50` | Controller bank base, timer bank base (both physical, 64 KiB aligned), zero-extended timer IRQ ID |
| `80`, `88`, `90` | Map **offset**, entry count, byte stride ≥ 32. Map and stride aligned to 32. |
| `C0`, `C8` | Optional boot-data **offset** and byte length. Produce both zero if absent; readers use length to determine presence. |

Validate header, map and nonempty boot-data extents without wrap, pairwise disjoint. Retain unchanged until no longer needed. Back each structure by covered reserved RAM/ROM or boot-reclaimable RAM with consistent attributes. No available RAM or device storage for these inputs. A map entry begins with four u64 words: physical base, nonzero byte length, attributes, reserved. Ascending nonoverlapping ranges, no wrap; gaps unmapped. Attributes bits 7:0: 1 RAM, 2 ROM, 3 device, 0 invalid. Bits 15:8: 0 reserved, 1 available, 2 boot-reclaimable. Bit 16 allows caching, clear for device ranges. Unknown types or uses confer no allocation rights. ROM and device ranges require reserved usage. Report all populated ranges including full dedicated device pages. Reserve live RAM and do not reclaim a region merely because its header has been copied.

Private initializer tables may retain the four-word order `operation, source, destination, length`: COPY reads a checked offset in binding 1; ZERO ignores source. Both write a checked offset in binding 2. Neither can install authority or edit a live descriptor. The table terminator and linker conventions are not CPU-visible.

**Platform control bank.** Fixed description base `0x8000000000000000`, one dedicated 64 KiB page, accessible only through an assigned bank. Aligned 64-bit accesses: `00` shutdown (write exit value), `08` system reset (write opaque reason), `10` last system reset cause (read), `18` reset reason (read). Other offsets unmapped. Confirmed shutdown or reset means acceptance and stops issue and interrupt acceptance on the requesting core until shutdown or reset, without FATAL. If requests compete, deterministic platform arbitration selects a winner. Report its full reason only for a software reset, zero otherwise. Reset cause is zero-extended: 0 unknown, 1 power-on, 2 software, 3 external, 4 watchdog, 5 fatal recovery, 6 debugger-requested where permitted, 7 brownout, 8 thermal, 128–255 platform-specific. Capture both values for the same system reset. Core-only reset does not replace them.

**FATAL_REASON** (hex byte, independent of ordinary event reads): `00` unspecified containment, `01` invalid outgoing protected context, `02` preservation failure, `03` unusable mandatory route, `04` handler load failure, `05` invalid handler state, `06`–`07` retired automatic argument delivery, `08` invalid boot descriptor address, `09` failed boot descriptor read, `0A` invalid boot state, `0B` no safe active IRQ continuation, `0C` no safe mandatory retirement destination. Other values reserved. Do not report these instead of an ordinary denial, absent optional domain handler or an available recovery path.

## 9. Compatibility and allocation ledger

### 9.1 CPU.INFO

`0xE0140000` replaces one i32 query with one i64 result. Unknown selectors return zero, unlike an invalid instruction encoding. Ignore unrecognized capability bits.

| Query (decimal) | Result |
|---|---|
| 0 | ISA revision, major high 32 and minor low 32. Initial target 1.0 = `0x0000000100000000`. Require matching major and sufficient minor. |
| 1 | ISA_FEATURES: optional native executable semantics, not performance. Inherited bit 0 denotes linear-memory paging; IPC window support is independent of that bit. No software flush requirement. |
| 2 | Former acceleration query removed, not an alternate compatibility check |
| 3 | PHYS_ADDR_BITS, initially 40 low bits excluding bit 63. Address fields remain 64-bit. |

For the initial platform, physical bit 63 distinguishes devices from ordinary memory; bits 62:40 must be zero. Reject unmapped high bits, never truncate. These are platform resource descriptions, not authority for guest accesses. Match mandatory revision and optional native features on **every** eligible destination core. Choose a common translation or restrict migration. Rebuilding from the portable package does not change an existing sealed image.

### 9.2 Removed or changed forms

| Namespace | Former encoding or obligation | Consolidated status |
|---|---|---|
| Primary | `14`, `15` UNWIND forms | Removed. Move preserved values then counted DROP. |
| Primary | `19`, `1B`, `1D` combined tail transfers | Removed. Use preflight, optional moves, placed transfer. |
| Primary | `02`, `16`, `24`–`27`, `34`–`37` | Counted discard, narrowed RETURN and translated globals replace older semantics. Never admit stale payloads on the strength of opcode identity alone. |
| SYSTEM | `02`, `04` raw restore and explicit save | Removed. No frozen-state or missing-save contract. |
| SYSTEM | `08`–`0F` physical loads and stores | Removed, including startup. Checked device effects remain required. |
| SYSTEM | `10`–`12` translation flushes, `13` code sync | Removed. Mapping and executable publication include visibility. |
| SYSTEM | `20`, `21` BOUNDS.GET and BOUNDS.SET | Removed. No raw stack boundary read or write. Keep entry checks, exact shortfalls and checked overflow repair. |
| Faults | `0001`, `0050` INVALID_CONTEXT, tracking reason 2, missing-save path | Retired. No renumbering by compaction. |
| Production | External debug control and observation | Excluded. Synchronous BREAKPOINT remains distinct. |

### 9.3 C1 binary review package — proposed, not frozen

These resolve mechanical packing questions for review, **not** new features. The agreed behavior does not depend on accepting these numbers. The same candidate applies to the integrated tables throughout this edition. Keep all unassigned fields zero and reject unsupported forms. Use image compatibility metadata to distinguish revisions before execution.

| Namespace | Candidate | Proposed payload or interpretation |
|---|---|---|
| Primary | `02` DROP, `07` DROP.X | U24 count or P24 → unsigned 64-bit slot count. Translation emits positive counts within live temporaries. |
| Primary | `3D` LOCALS.RESERVE | U24 count; repeat only as necessary. No writes; preflight and proof still required. |
| Primary | `24`–`27` / `34`–`37` globals | Inline bit 23 selects 4/8 bytes (0/1), bits 22:0 byte offset. P24 record: width in bit 63, offset in 62:0. Direct offsets address naturally aligned values; indirect offsets address aligned 8-byte bindings, not the target value. |
| Primary | `3E`, `3F` | Restricted table entry store bounded by capacity, then restricted SIZE publication respectively; U24 binding index. |
| Primary | `5D`, `5E` | Corresponding P24 table forms with one unsigned 64-bit index record. |
| Fault | `0024` | GRANT_REVOKED. For a data access use the first affected byte and linear access fields. A cancelled wait requires its protected saved wait identity. |
| Features | Bits 1, 2, 3 of query 1 | Native integer division/remainder, FP including saturating conversions, progressive bulk respectively. Zero never licenses an optional opcode. |
| SYSTEM | `30`–`33` | Checked effects, restricted handoff, event reads and device accesses (§§6.3–6.4). `03` SWITCH uses the caller result convention; no old raw operand ABI. |
| ABI | §§4.4, 6.3–6.4, 8.5 | Protected record boundaries, typed opaque lifetime references, denial outputs, fatal codes, bootstrap and register-bank layout. |

**Decode rules for C1.** Fields marked zero in an instruction are mandatory. Counted DROP, DROP.X and LOCALS.RESERVE require positive counts; zero is illegal. RETURN counts above 1 are illegal. The producer statically proves depth and initialization for both short and extended forms. Static global width 0 means four bytes, 1 means eight. For grant faults report the failing byte and linear fields (page/bounds reasons zero). Cancelled waits use the original binding’s index, effective byte offset, read intent and attempted width, never a replacement mapping. Page surrender uses PAGE_FAULT/UNMAPPED with non-retryable disposition. Unknown SYSTEM forms, unassigned fields, mandatory reserved bits and unsupported features fail before operand access. A malformed extended record can only be diagnosed after its address and read succeed; inert padding remains a seal-time rule.

**Feature gates.** Revision 1.0 i32/i64 data transport and memory operations, tables, stacks, protected execution, atomics, IPC and explicit device access do not depend on optional numeric features. Bit 0 governs general paged backing only. Bits 1–3 are independent, each licenses its entire group, not a subset. Bit 3 covers all six bulk forms; never lower a copy to a form unable to preserve source semantics. Only known bits may be set. A correctly encoded CPU.INFO for former selector 2 returns zero. Header version and image feature manifest are distinct: admission checks the trusted image’s required major, minimum minor and feature mask against each eligible core. An image compiled against a discarded draft is not admitted merely because it claimed revision 1.0.

### 9.4 Numeric selector key

Hex ranges below enumerate consecutive selectors in order. Prefixes denote the operand family, except conversions, which explicitly name the result. These are native group selectors, not new primaries.

| Group | Hex | Family | Operations in ascending order |
|---|---|---|---|
| INT | `45–4F` | i32 | `eqz eq ne lt_s lt_u gt_s gt_u le_s le_u ge_s ge_u` |
| INT | `50–5A` | i64 | `eqz eq ne lt_s lt_u gt_s gt_u le_s le_u ge_s ge_u` |
| INT | `67–78` | i32 | `clz ctz popcnt add sub mul div_s div_u rem_s rem_u and or xor shl shr_s shr_u rotl rotr` |
| INT | `79–8A` | i64 | `clz ctz popcnt add sub mul div_s div_u rem_s rem_u and or xor shl shr_s shr_u rotl rotr` |
| INT | `A7–A7` | i32 | `wrap_i64` |
| INT | `AC–AD` | i64 | `extend_i32_s extend_i32_u` |
| INT | `C0–C1` | i32 | `extend8_s extend16_s` |
| INT | `C2–C4` | i64 | `extend8_s extend16_s extend32_s` |
| FP | `5B–60` | f32 | `eq ne lt gt le ge` |
| FP | `61–66` | f64 | `eq ne lt gt le ge` |
| FP | `8B–98` | f32 | `abs neg ceil floor trunc nearest sqrt add sub mul div min max copysign` |
| FP | `99–A6` | f64 | `abs neg ceil floor trunc nearest sqrt add sub mul div min max copysign` |
| FP | `A8–AB` | i32 | `trunc_f32_s trunc_f32_u trunc_f64_s trunc_f64_u` |
| FP.SAT | `00–03` | i32 | `trunc_sat_f32_s trunc_sat_f32_u trunc_sat_f64_s trunc_sat_f64_u` |
| FP | `AE–B1` | i64 | `trunc_f32_s trunc_f32_u trunc_f64_s trunc_f64_u` |
| FP.SAT | `04–07` | i64 | `trunc_sat_f32_s trunc_sat_f32_u trunc_sat_f64_s trunc_sat_f64_u` |
| FP | `B2–B6` | f32 | `convert_i32_s convert_i32_u convert_i64_s convert_i64_u demote_f64` |
| FP | `B7–BB` | f64 | `convert_i32_s convert_i32_u convert_i64_s convert_i64_u promote_f32` |
| Scalar inline | `40–56` | mixed | `i32.load i64.load f32.load f64.load i32.load8_s i32.load8_u i32.load16_s i32.load16_u i64.load8_s i64.load8_u i64.load16_s i64.load16_u i64.load32_s i64.load32_u i32.store i64.store f32.store f64.store i32.store8 i32.store16 i64.store8 i64.store16 i64.store32` |

## 10. Conformance and freeze criteria

These are required observations, **not** claims that a processor has passed them. Exercise base and extension translations against the same portable inputs. For each protected update test success, denial, stale identity, interruption on each side of commitment and physical failure where applicable.

| ID | Stimulus | Required observation |
|---|---|---|
| D1 | Execute absent optional primary with unreadable record; repeat with supported primary | Illegal first; physical record fault only on supported path. Inputs intact. |
| D2 | Use nonzero inert padding, unsupported variant, bad P24 target and unknown CPU.INFO query separately | Producer rejects padding; variant or nonrepresentable target illegal; unknown query succeeds with zero. |
| D3 | Compare helper and native paths for zero divisors, signed minimum / −1 and remainder, NaN payloads, saturation and negative zero | Same language results or traps; no emulation entry. |
| S1 | Exact fit, one-slot deficit, control deficit, both deficits, zero arguments and more results than arguments | Exact fit succeeds. Deficits leave inputs and both stacks unchanged. |
| S2 | Interrupt after each overlapping move and reserve-only advance; try an uninitialized observation | Resume next native word. Reject unproved use before sealing. |
| S3 | Change indirect target after preflight, interrupt tail moves, fail final record read, retry where safe | Original pair and capacity survive. One transfer, no extra record. Root tail return exits. |
| S4 | Ordinary return with missing record vs authorized root completion | Malformed return faults before record access. Root performs terminal handoff. |
| I1 | Adjacent 32-bit globals, re-export mutation, stale reference after resource reuse | Neighbor intact, shared update visible, no stale authority. |
| I2 | Lose table grower before and after publication; race two growers across bindings | No partial visible suffix, published prefix preserved, no lock stealing from a resumable worker. |
| M1 | Split scalar store `0xFFFC` width 8, bad upper page; then bad lower page too | No write. Report `0x10000` first case and `0xFFFC` second. Misaligned atomic fails before page checks. |
| M2 | Zero-length bulk at end and past end; active vs dropped segment; identical nonempty copy with denied write | End legal, past end fails, dropped source length zero, nonempty checks still required. |
| M3 | Reverse two pages across windows; duplicate destinations; revoke during copy | Preserve source, bounded possible values per duplicate byte, no replay of committed writes. |
| M4 | Hostile remap of live owner page, suspended owner, then terminated owner with outstanding access | Reject substitution. No reassignment until termination, withdrawal, resolution and clearing. |
| M5 | Grant P and Q together; attempt surrender of P; revoke, surrender each, reacquire P, fail reacquisition of Q | Active grant blocks surrender. After withdrawal P can become a hole. SIZE unchanged. A failed request cannot undo an earlier success. |
| M6 | Fault on hole, reacquire before disposition; separately publish a new mapping then migrate | No replay of faulting access. Fresh authorized accesses observe publication without flush. |
| M7 | Fault at the same PC, index and offset in two instances sharing code; defer delivery to a handler in a third instance of the domain | Handler distinguishes the two original instances without raw MCP access. The scheduler receives neither identity. |
| M8 | Trigger physical failures on a module header, global binding and value, page walk, stack, instruction fetch, ordinary RAM and device access. Include pre-issue rejection and post-issue failure. Compare a logical bounds fault at a nonzero offset. | Every physical INFO_0 is zero. INFO_1 retains applicable source, reason, flags, width and safe-restart status. The bounds fault still reports its logical offset. |
| G1 | Two independent grants, delegation, intermediary death, revoke one, release revoked slot, terminate owner | Delegation survives intermediary only. Independent grant survives single revocation, not owner death. No automatic slot substitution. |
| G2 | Revoke first of two waits before notify(1), then reverse commit order | Skip revoked without spending budget; prior committed match stands, later access still denied. |
| C1 | Replay creation approval, race two activations, resume after authority surrender | One creation, one successful activation, no restored privilege. |
| C2 | Execute EXIT inside a nested call and separately return from a root with the scheduler unavailable. Repeat with idle also unavailable. | Both dispatch idle with delivery enabled or enter core-local fatal if neither route is safe. No fallthrough, caller return or revival. |
| C3 | Kill busy handler before and after accepting a worker | Pending survives; interrupted accepted recovery retires its worker; prior resolutions stand. |
| C4 | Retire a worker, reclaim its stacks, try SWITCH before and after explicit object release, then reuse its identifier | Authorized caller sees TERMINATED before release and UNAVAILABLE afterward. Old reference never activates the replacement. Unauthorized caller sees UNAVAILABLE throughout. |
| C5 | Suspend a manager before a grant, surrender its power from a sibling, then resume. Compare with a stale recipient reference. | Same ordinary refusal, no grant or fault, caller continues. Neither request discloses recipient existence. |
| C6 | Read CAUSE for A, preempt the handler, leave B pending, resume and read INFO_0. Resolve A and accept B. | INFO_0 still describes A until disposition. After acceptance only B is current. Neither delivery pushes diagnostic arguments. |
| C7 | Pass the same worker reference to a second authorized scheduler and to an unauthorized domain. Try each against an eligible suspension. | The authorized scheduler can activate without rebinding. The unauthorized domain gets UNAVAILABLE and cannot consume the suspension. |
| C8 | Load grant inputs from a request buffer, suspend the caller, change the buffer and resume. Repeat after surrendering grant authority. | Use only the original stack inputs. Reject the second request despite unchanged stack values because authority is no longer current. |
| Q1 | Pending IRQ on final dispatch, failed dispatch, recovery-internal handoff, fault in recovery | Before worker fetch on success; IA retained for rejection and internal handoff; fatal if no safe continuation. |
| Q2 | Interrupt between empty check and idle, or consume signal before retry | No stale unconditional sleep; recheck required if wake consumed. |
| Q3 | Stale device reference, invalid width, uncertain device-write response | Reject invalid issue without device effects. Never replay uncertain write. |
| Q4 | Interrupt A, resume A on another eligible core, suspend A again, then attempt the original restricted return | Reject despite matching context identity. Keep IA active; no activation of the later suspension through the old permission. |
| Q5 | Pend a second source before final dispatch; accept it before any worker instruction. Repeat with a refused dispatch. | After success resume the IRQ context at the dispatch successor with the second event and no stack growth across balanced iterations. Refusal retains the first episode and does not deliver the second event. |
| Q6 | Claim source zero. Read INFO_0, pend another source, complete zero, then read INFO_0 again before exit. | Both reads report zero. No extra claim, completion or automatic event arguments. The next accepted source is visible only in its own episode. |
| B1 | Cold and warm boot, stale pre-reset activity, substituted boot data | Use only protected current bindings; no raw physical helper or unsafe reuse. |
| B2 | Unknown unsigned Wasm offline; swap compatible but unauthorized provider; replace callee with old return pending | Admit under policy without implicit privilege, reject substitution before start, preserve old live version. |

### 10.1 Review and verification boundary

The rows above are conformance obligations, not a report that they all passed. **C1 is a single proposed wire contract**, incorporating the accepted execution rules through 13p. In particular, `E0 30`–`E0 33` identify effect families, not permission to call arbitrary software. An implementation that never enforces the protected publication and authority checks is not conforming even if it accepts every encoding.

| Cases | Where to check | Evidence in this repository; limits |
|---|---|---|
| D1–D3 | §§2, 3, 7, 9 | Inventory and encoding checks, decode-order probes and a small i32 differential test. Not complete numeric, FP or executable-image validation. |
| S1–S4 | §§3.2–3.3, 6.2, 7 | Preflight and placed-transfer traces below. Native interruption and preservation still require an implementation. |
| I1–I2 | §§4.2–4.4 | Check widths against layout and compare publication before/after grower loss. No table implementation exercised. |
| M1–M8 | §§5.1–5.5, 7.1 | Page priority, revocation, authority and diagnostic traces. M3’s stable alias-copy case has an executable witness. It does not test withdrawal during a copy. |
| G1–G2 | §§5.3, 5.6, 6.3 | Grant-lifetime argument and finite wait-ordering probes. No scheduler, coherence or bus test. |
| C1–C8 | §§6–7 | Small identity/suspension model; denial, nested exit, recovery, cross-domain activation and request inputs retain the specified conformance obligations. |
| Q1–Q6 | §§6.4, 8.1–8.3 | Stale IRQ-return model and delivery traces. No controller, timer or register-interface execution claimed. |
| B1–B2 | §§1, 6.1, 8.4–8.5 | Boot header fixtures and launch trace. Header validation is not an authenticated reset or an on-target offline translation test. |

### 10.2 Consistency traces (non-normative)

**Boot and delegation.** Provision an approved bootstrap module, its restricted resource bindings and initial powers before the first instruction. Read the header via binding 0. COPY can use binding 1 as source and binding 2 as destination; no linear store can install an MCP or manufacture a grant. Protected provisioning must therefore establish those resources *before* calling the initializer. On a warm boot, replace the objects, exclude old requests, verify visibility and repeat from current protected input. In an offline launch, an isolated translator consumes stable bytes and publishes an exact approved image; launch checks actual providers before activating the new suspended root. A malicious provider substitution fails even if the signature matches. An image replacement cannot invalidate an older live return. First execution closes grants into that domain. A proposed grant racing surrender succeeds only if the grant commits first; a later grant cannot use an earlier suspension to recover authority. A stale target, lost scope or wrong domain cannot authorize retirement.

**Calls and handoffs.** At exact fit both shortfalls are zero. Remove one free slot from each otherwise fitting region: both shortfalls are eight bytes and the target pair remains intact. In §3.3’s example the source begins ten slots above the destination. Each downward chunk writes below the next unread source; the target pair stays above all arguments. A saved successor after the last move can retry the final record fetch without another transfer of values. An immediate IRQ after successful dispatch preserves the selected worker’s initial continuation even when it executes no instruction. Dispatch failure instead leaves IA active. Handler loss cannot transfer an already accepted recovery to another handler. A manager suspended after preparing operands must revalidate the current grant, not reload the request buffer.

**Aliased copy with no allocation proportional to length.** For stable, authorized mappings, let trusted software compare byte identities using the original object lifetime and offset, not numeric physical addresses. Resolve aliases through the same protected association needed for wait matching. Never let an identity substitute for the original access rights. A slow fallback chooses one allowed source per distinct destination byte, e.g. the last logical destination, by rescanning ranges. Using this choice in a witness does not require it of other implementations. Check the full required logical ranges, all applicable rights and every affected mapping, including discarded duplicate candidates. Identity lookup needs no read of a write-only destination.

Draw one edge from each distinct destination byte to its selected source. First handle noncycle vertices in **decreasing distance** to an outside source or a cycle. A byte’s dependents have then read it before it is overwritten. Distances and cycle membership can be recomputed by bounded scans using a constant number of counters and identities. For each remaining cycle, choose one canonical representative by a logical index, save one original byte via its **readable source occurrence**, and rotate once. Each write uses its authorized destination. For a self-cycle still perform the required read and write. A source repeated many times is read before its first overwrite. No full snapshot, visited array or recursive call chain is necessary. This can be very slow; it is a fallback for exhausted scratch, not a fast-path requirement. A stable mapping view cannot pin authorization against withdrawal. Check actual accesses, preserve loop progress on interruption, and stop on a revoked access without replaying a committed write. Software must coordinate local release/reuse while offsets are live. This argument does not imply atomic visibility to competing writers.

**Wait arbitration.** One possible protected system contract uses a common per-object publication order for immutable queue versions and grant invalidations. The trusted coordinator can prepare candidate changes privately. Commit only against the same still-current version including grant lifetimes; losing candidates re-evaluate. Notification commits the eligible set and count together, before any scheduling. A grant withdrawal must participate in that same serialization at its actual access cutoff, including during teardown, not via a later best-effort message. It invalidates the old grant and records durable cancellation work without traversing the waiters. An already committed match cannot be changed by cleanup. It must be possible to withdraw with a borrower suspended anywhere; never wait for a borrower-held lock.

For registration, observe the coordination version before the authorized atomic value comparison. On a matching value, conditionally commit registration against that version. Even a notification finding no waiter must serialize against a registration in progress; an early publication plus notification forces a new comparison. Mismatch or timeout returns follow §5.6. A worker may park only after checking committed outcomes and arming a race-free wake. An interrupted candidate before commitment has no published outcome; after commitment, use its recorded outcome without counting again. Avoid lifetime/version reuse while candidates can survive. A trusted system implementation can serialize the transitions in one protected service, provided no untrusted borrower controls completion and every withdrawal path participates. **An ordinary queue CAS independent of actual grant withdrawal is insufficient.** This is an obligation on the protected service boundary, not a new queue instruction. The finite model assumes this ordering; verify the service actually provides it before freeze.

### 10.3 Reproduction and remaining gates

From the repository root, using Python 3 and Node.js, no downloaded modules:

```sh
python3 -B checks/verify_isa.py
python3 -B checks/transition_cases.py
python3 -B checks/alias_copy.py
node checks/numeric.mjs
```

The inventory check uses the historical table solely as a regression baseline. The numeric probe validates small raw Wasm modules with Node and compares their results with a deliberately narrow test encoder and word interpreter. Its CALL target is a modeled helper, not a deployed runtime. The transition probes are finite examples, not proofs of arbitrary interleaving or implementation conformance.

The alias witness works over pre-resolved byte identities and stable permissions. The input maps, output and oracle are not counted as scratch. The scan algorithm uses a fixed number of indices and one saved cycle byte. The test checks finite results, not asymptotic bounds, practical speed, mapping discovery, permissions or fault recovery.

Before freezing: review C1 as a unit, confirm the provisioner and checked service boundaries can enforce it, execute all §10 cases on an independent translator/execution model, and check base and extension images against the same semantics. Retain the separation between an approved design and evidence of implementation. No DMA implementation, scheduler policy or microarchitecture is selected here.
