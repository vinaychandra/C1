# §10 conformance coverage map

Owner: this file (`docs/conformance.md`). Keyed by every scenario ID in
`DRAFT2-ISA.md` §10 (integrated candidate `draft2-c1`). Sources: `DRAFT2-ISA.md`
§10–§10.3, `docs/execution-contract.md` (read 2026-12-27; replaced mid-session
by `docs/contracts.md`, the C1 simulator integration contract), and the actual
files in `checks/` (read and executed 2026-12-27; see §10.3 reproduction
commands, all passing).

Per the execution contract, §10 cases are **unverified until their required
observations actually run**. As of this mapping, the repository's executable
evidence is limited to the four probes under `checks/` (the §10.3 reproduction
commands). A `crates/` tree (isa/cpu/translate/platform/lab/frontend) appeared
in the working tree during this session as staged, uncommitted integration work
owned by other workers under `docs/contracts.md`; it was not run or certified
here and does not change the per-case statuses below. **No case below has full
simulator coverage**; "probe" means an executable check exercises part of the
case's stimulus — partial evidence, not conformance.

## Vocabulary

**Status**
- `probe` — an executable check in `checks/` exercises part of the case (finite model, differential test, or fixture). Cited per row.
- `trace` — only a non-normative argument or consistency trace in §10.1/§10.2 (or design prose in `DRAFT2.md`); nothing executable.
- `none` — nothing in the repo beyond §10's obligation prose.

**Oracle** (the independent reference used to judge a run)
- `engine` — a stock Wasm engine run on identical inputs; must not call the simulator (execution contract).
- `expected trace` — an independently derived trace of transitions/observations from §§2–9 semantics; required for IRQ/platform cases because a host stub is not evidence of IRQ conformance.
- `harness` — a test-harness model or fixture that encodes the expected outcome independently of the implementation under test.

## Coverage table

Required observation is compressed from §10; "evidence that counts" is what would
satisfy it. Row evidence cites what exists today.

| ID | Required observation (compressed) | Evidence that counts | Oracle | Status — repo evidence |
|---|---|---|---|---|
| D1 | Absent optional primary with unreadable record: illegal first; physical record fault only on supported path; inputs intact | Observed decode/execution ordering with and without feature support, record-fault class, inputs unmodified | expected trace + harness | **probe (partial)** — `transition_cases.py::check_decode`: 0xC5 without feature bit → illegal with zero loads; with feature → one load → physical. Model words only; no real record/memory, input-intactness not observed |
| D2 | Producer rejects nonzero inert padding; unsupported variant / bad P24 target illegal; unknown CPU.INFO query succeeds with zero | Decode classification of padding, variant, target, query; producer-side rejection; query execution result | expected trace + harness | **probe (partial)** — `check_decode`: inert padding ok at execution, query word shapes (0xE0140000 query / 0xE0140001 illegal), 256 atomic tags ≥63 illegal. Producer-side padding rejection and query-returning-zero not exercised |
| D3 | Helper vs native: same results or traps for zero divisors, signed min/−1, remainder, NaN payloads, saturation, negative zero; no emulation entry | Differential comparison vs a stock engine on identical inputs, both paths | engine + harness | **probe (partial)** — `numeric.mjs`: 686 comparisons of i32 add/sub/mul/div/rem family (zero divisor, INT_MIN/−1) against Node WebAssembly, native and modeled-helper paths. Integer only; FP NaN payloads, saturation, negative zero uncovered |
| S1 | Exact fit succeeds; deficits leave inputs and both stacks unchanged | Placed-transfer trace; deficit arithmetic (eight bytes per side) | expected trace | **trace** — §10.2 "Calls and handoffs" (non-normative). No executable check |
| S2 | Interrupt after each overlapping move and reserve-only advance resumes next native word; reject unproved use before sealing | Per-placement interruption trace; sealing check | expected trace | **trace** — §10.1 group claim ("preflight and placed-transfer traces"). No executable check |
| S3 | Original pair and capacity survive retarget/interrupt/final-record-read failure; one transfer, no extra record; root tail return exits | Retry trace without re-transfer of values | expected trace | **trace** — §10.2 saved-successor sentence. No executable check |
| S4 | Malformed return faults before record access; authorized root performs terminal handoff | Fault-order trace; root handoff trace | expected trace | **trace** — §10.1 group claim. No executable check |
| I1 | Adjacent 32-bit globals: neighbor intact, shared update visible, no stale authority after resource reuse | Width/layout check plus mutation and reuse traces | expected trace | **trace (claim gap)** — §10.1 claims "check widths against layout", but no executable check exists in `checks/`; `verify_isa.py` covers only TABLE.* opcode encoding pairs. See Discrepancies |
| I2 | Grower lost before/after publication: no partial visible suffix, published prefix preserved, no lock stealing from a resumable worker | Publication before/after comparison trace; grower race | expected trace | **trace (claim gap)** — design argument in `DRAFT2.md` (07o/07t) and §10.1 claim; no executable check in `checks/`. See Discrepancies |
| M1 | Split scalar store 0xFFFC width 8 with bad upper page, then bad lower page: no write; report 0x10000 then 0xFFFC; misaligned atomic fails before page checks | Fault-priority trace with reported offsets | expected trace | **trace** — §10.1 "page priority … traces". No executable check |
| M2 | Zero-length bulk at end and past end; active vs dropped segment; identical nonempty copy with denied write | Length/segment/permission trace | expected trace | **trace** — no executable check |
| M3 | Reverse two pages across windows; duplicate destinations; revoke during copy: preserve source, bounded values per duplicate byte, no replay of committed writes | Snapshot-semantics witness over aliased duplicate-destination copies | harness (snapshot oracle) | **probe (partial)** — `alias_copy.py` GREEN: 7381 exhaustive + 10 targeted pass vs independent snapshot oracle; negative control discriminates; zero container allocations. Covers the stable-mapping duplicate-destination claim only; withdrawal during copy, page-window reversal, and identities-outside-window uncovered (§10.1 concurs) |
| M4 | Hostile remap of live/suspended/terminated owner page: reject substitution; no reassignment until termination, withdrawal, resolution, clearing | Authority-transition trace | expected trace | **trace** — no executable check |
| M5 | Grant P and Q; surrender of P blocked while active; revoke/surrender each; reacquire P; failed Q reacquisition: hole forms, SIZE unchanged, failed request cannot undo earlier success | Grant-state trace | expected trace | **trace** — no executable check |
| M6 | Fault on hole; reacquire before disposition; publish new mapping then migrate: no replay of faulting access; fresh accesses observe publication without flush | Fault/disposition trace | expected trace | **trace** — no executable check |
| M7 | Fault at same PC/index/offset in two instances sharing code; deferred delivery to a third instance: handler distinguishes both without raw MCP; scheduler receives neither identity | Cross-instance diagnostic trace | expected trace | **trace** — no executable check |
| M8 | Physical failures at header, global binding/value, page walk, stack, fetch, RAM, device; pre- and post-issue: INFO_0 zero, INFO_1 retains source/reason/flags/width/safe-restart; logical bounds fault still reports logical offset | Per-site fault-injection traces with INFO fields | expected trace | **trace** — no executable check |
| G1 | Two independent grants, delegation, intermediary death, revoke one, release slot, terminate owner: delegation survives intermediary only; independent grant survives single revocation but not owner death; no automatic slot substitution | Grant-lifetime trace | expected trace | **trace** — §10.2 boot/delegation argument. No executable check |
| G2 | Revoke first of two waits before notify(1), then reverse commit order: skip revoked without spending budget; prior committed match stands; later access denied | Finite schedule enumeration with expected outcomes per schedule | harness (race model + outcome table) | **probe (partial)** — `transition_cases.py::check_waits` (60 schedules, 3 outcomes) and `registration_checks`. Finite orderings only; no scheduler, coherence or bus (§10.1 concurs) |
| C1 | Replay creation approval, race two activations, resume after authority surrender: one creation, one successful activation, no restored privilege | Identity/state-machine trace | expected trace (identity model) | **probe (partial)** — `context_tests` covers activation orders and stale continuation (self-labeled C1/C4/C7/Q4 subset). Creation-approval replay uncovered |
| C2 | EXIT inside nested call; root return with scheduler unavailable; repeat with idle unavailable: dispatch idle or core-local fatal; no fallthrough, caller return or revival | Exit/dispatch trace | expected trace | **none** — §10.1 retains it as an obligation; no executable check |
| C3 | Kill busy handler before and after accepting a worker: pending survives; interrupted accepted recovery retires its worker; prior resolutions stand | Recovery trace | expected trace | **none** — no executable check |
| C4 | Retire worker, reclaim stacks, SWITCH before/after explicit release, reuse identifier: TERMINATED before release, UNAVAILABLE after; old reference never activates replacement; unauthorized sees UNAVAILABLE throughout | State-machine trace incl. identifier reuse | expected trace (context model) | **probe (partial)** — `context_tests`: retire → terminated, release → unavailable, unauthorized → unavailable. Stack reclaim and identifier reuse uncovered |
| C5 | Suspend manager before a grant; sibling surrenders its power; resume; compare stale recipient: same ordinary refusal, no grant or fault, caller continues; neither request discloses recipient existence | Refusal/non-disclosure trace | expected trace | **none** — no executable check |
| C6 | Read CAUSE for A, preempt handler, leave B pending, resume, read INFO_0: INFO_0 describes A until disposition; after acceptance only B is current; no delivery pushes diagnostic arguments | Disposition/ordering trace | expected trace | **none** — no executable check |
| C7 | Same worker reference to a second authorized scheduler and an unauthorized domain, each against an eligible suspension: authorized activates without rebinding; unauthorized gets UNAVAILABLE and cannot consume the suspension | Cross-domain activation trace | expected trace (context model) | **probe (partial)** — `context_tests` authorized/unauthorized activation. Scheduler rebinding uncovered |
| C8 | Load grant inputs from a request buffer, suspend caller, change buffer, resume; repeat after surrendering grant authority: use only original stack inputs; reject second request despite unchanged stack values | Input-provenance and authority trace | expected trace | **trace** — §10.2 "a manager suspended after preparing operands must revalidate the current grant, not reload the request buffer". No executable check |
| Q1 | Pending IRQ on final dispatch, failed dispatch, recovery-internal handoff, fault in recovery: before worker fetch on success; IA retained for rejection and internal handoff; fatal if no safe continuation | IRQ transition traces per §§6.4/8 (host stub is not evidence) | expected trace + harness | **trace** — §10.2 "an immediate IRQ after successful dispatch preserves … continuation; dispatch failure instead leaves IA active". No executable check |
| Q2 | Interrupt between empty check and idle, or consume signal before retry: no stale unconditional sleep; recheck required if wake consumed | Wake/park race trace | expected trace | **trace (weak)** — §10.2 "park only after checking committed outcomes and arming a race-free wake". No executable check |
| Q3 | Stale device reference, invalid width, uncertain device-write response: reject invalid issue without device effects; never replay uncertain write | Device-issue trace | expected trace | **none** — no executable check |
| Q4 | Interrupt A, resume A on another eligible core, suspend A again, attempt the original restricted return: reject despite matching context identity; keep IA active; no activation of the later suspension through the old permission | Stale-continuation trace | expected trace (context model) | **probe (partial)** — `context_tests`: original token after suspend → unavailable; both activation orders. IA retention and cross-core resume uncovered |
| Q5 | Pend a second source before final dispatch; accept before any worker instruction; repeat with a refused dispatch: resume IRQ context at dispatch successor with second event, no stack growth across balanced iterations; refusal retains first episode, does not deliver second | Two-event delivery trace | expected trace | **none** — no executable check |
| Q6 | Claim source zero; read INFO_0, pend another source, complete zero, read INFO_0 again before exit: both reads report zero; no extra claim, completion or automatic event arguments; next source visible only in its own episode | Claim/episode trace | expected trace | **none** — no executable check |
| B1 | Cold and warm boot, stale pre-reset activity, substituted boot data: use only protected current bindings; no raw physical helper or unsafe reuse | Boot header fixture validation plus protected-binding trace | harness (fixture) + expected trace | **probe (partial)** — `transition_cases.py::check_boot`: cold/warm header and nine invalid layouts. Authenticated reset, stale-activity exclusion, raw-helper reuse uncovered (§10.1 concurs) |
| B2 | Unknown unsigned Wasm offline; swap compatible but unauthorized provider; replace callee with old return pending: admit under policy without implicit privilege; reject substitution before start; preserve old live version | Launch/provider-check trace | expected trace | **none** — header fixture is a precondition only; §10.1: "header validation is not an authenticated reset or an on-target offline translation test" |

Tally: 10 probe (all partial), 17 trace, 8 none — 35 IDs, matching §10.
No case has full simulator coverage; §10.3's freeze gate requires executing all
§10 cases on an independent translator/execution model, with base and extension
images checked against the same semantics.

## Meta-checks

- `verify_isa.py` regression-checks §10 itself: it extracts scenario IDs from
  §10 and asserts exactly 35 unique (`len(scenarios)==len(set(scenarios))==35`).
  That guards §10 against internal duplicates, not this table against §10.
- This table was compared against §10 with a comparison script (2026-12-27;
  run from the agent's scratch cache because inline execution is blocked in
  this session — nothing was added to the repo): §10 extraction yields 35 IDs,
  no duplicates, and no other `[A-Z]\d+` table rows exist elsewhere in
  DRAFT2-ISA.md; this table yields the same 35 IDs; **0 omissions, 0
  duplicates, 0 extra IDs — VERDICT: MATCH**.

## Discrepancies found

1. **I1–I2 claim gap.** §10.1 states evidence "check widths against layout and
   compare publication before/after grower loss", but no file in `checks/`
   implements a grower-loss or global-width check. `verify_isa.py` verifies only
   that TABLE.STORE.CAP / TABLE.SET.SIZE opcode pairs exist in the encoding
   tables. The claim is design argument, not executable evidence.
2. **§10.1's per-group evidence claims are mostly accurate but coarse.** The
   C1–C8 and Q1–Q6 rows say the model "retains the specified conformance
   obligations"; only the C1/C4/C7/Q4 identity subset and the Q4 stale-continuation
   behavior are actually executable (in `context_tests`).
3. **All four §10.3 reproduction commands pass as of this writing** (verify_isa:
   35 IDs; transition_cases: 5 probe groups; numeric: 686 comparisons;
   alias_copy: GREEN). Probe outputs cite finite models, not implementations.
4. **Mid-session repo churn (2026-12-27).** `docs/execution-contract.md` was
   removed and replaced by `docs/contracts.md`, and a `crates/` tree was staged
   (uncommitted) by other workers while this map was written. This document keys
   statuses to the `checks/` probes only; a follow-up pass is needed once the
   integration slice stabilizes to map §10 cases onto the crate tests.

## What full coverage would require

Per the execution contract and §10.1/§10.3: portable semantics differentially
compared against a stock engine on identical initial conditions (respecting Wasm
nondeterminism, engine never calling the simulator); platform/IRQ behavior checked
against independent expected traces (claim, event read, completion, final dispatch
distinct; handler sees IRQ success on its next activation); protected-update cases
exercised for success, denial, stale identity, interruption on each side of
commitment, and physical failure; base and extension translations run against the
same inputs. None of these runs exist yet.