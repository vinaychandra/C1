"""Bounded-space alias-copy feasibility check — DRAFT2-ISA.md §5.5 (claim M3).

Small falsifiable model, not a CPU. Standalone Python 3 stdlib; no production
code, no dependencies, no git. Run:  python3 -B checks/alias_copy.py
Reproduce the TDD red phase:         python3 -B checks/alias_copy.py --red

Model
-----
A successful copy has stable, authorized mappings. Source and destination are
tuples S, D of underlying byte identities; logical index j moves the byte at
identity S[j] to identity D[j]. Snapshot semantics (§5.5): reads observe the
bytes as they were before any write, "even across distinct bindings or hidden
aliases".

§5.5 duplicate-destination rule: "If multiple logical destinations name one
byte, its final value must be one of the original source values destined for
that byte. No uniform page winner or ordering promise." This witness resolves
duplicates by the highest logical index — a verification choice, not an ISA
mandate (§5.5 promises no uniform winner, so other resolutions are legal).

§5.5 uncontended property: when no byte is named by two logical destinations,
the successful result equals the initial source: every destination byte ends
with the initial value of its logical source. This covers the [P,Q] -> [Q,P]
swap example.

Claim M3 (checked here)
-----------------------
The copy is feasible with constant extra space beyond the input tuples, the
in-place output memory, and the independent test oracle. The implementation
under test uses only iterative scans over S, D and mem plus scalar locals —
no recursion, no auxiliary containers:
  1. functional graph destination -> winner source (winner = highest logical
     index naming that destination byte);
  2. non-cycle nodes processed in descending distance to their sink (a cycle
     or an outside source), so every read of an initial byte value happens
     before the byte that supplies it is overwritten;
  3. each cycle rotated once, via its lowest representative, saving exactly
     one byte.
The tripwire flags explicit calls to selected container constructors. It does
not detect literals, slices, comprehensions or interpreter allocations. The
fixed scratch bound follows from the algorithm, not this instrumentation.

Verification
------------
Exhaustive: every pair of source/destination tuples of length 0..4 over 3
locations (7381 cases), compared to the snapshot oracle on three properties:
spec candidate membership, witness equality (highest logical index), and
uncontended result == initial source. Targeted: longer chains, cycles, and
duplicate destinations, kept small. Negative control: a naive in-order
sequential copy must violate the oracle on aliased cases, proving the check
discriminates instead of passing vacuously.

Limitations (printed at runtime)
--------------------------------
- Exhaustive space is deliberately capped at lengths 0..4 over 3 locations
  ("avoid huge cases"); targeted cases stay small too.
- Re-deriving graph facts by repeated scans makes runtime polynomial in the
  number of locations; fine for verification sizes, not for production.
- Byte identities are assumed to lie inside the modelled memory window.
- The highest-index duplicate-destination rule is a witness choice, not an
  ISA mandate.
"""
import os
import sys
from itertools import product

assert __debug__, 'Run without -O'

EXHAUSTIVE_LENGTHS = (0, 1, 2, 3, 4)
EXHAUSTIVE_LOCATIONS = 3
V0 = [10, 20, 30]  # distinct initial byte values over locations 0..2
SPACE_BUDGET = 0   # container allocations allowed per implementation call


# ---------------------------------------------------------------- oracle ----
def oracle_expectations(v0, S, D):
    """Independent snapshot oracle (test artifact; allocation allowed).

    Returns (cand, wit, uncontended). For each location b:
      cand[b] = tuple of initial source values destined for b; empty means b
                is not a logical destination (§5.5 allows any candidate).
      wit[b]  = initial source value under highest-logical-index resolution
                (None for non-destinations).
      uncontended = True iff no byte is named by two logical destinations.
    """
    cand = [[] for _ in range(len(v0))]
    wit = [None] * len(v0)
    for j in range(len(D)):
        b = D[j]
        cand[b].append(v0[S[j]])
        wit[b] = v0[S[j]]  # later j overwrites => highest logical index wins
    return [tuple(c) for c in cand], wit, len(set(D)) == len(D)


# ------------------------------------------- implementation under test ----
def _stub_copy(mem, S, D):
    raise NotImplementedError('TDD red phase: bounded_alias_copy not implemented')


def _is_dest(D, b):
    """True iff some logical destination names byte b. Scan; scalar only."""
    for j in range(len(D)):
        if D[j] == b:
            return True
    return False


def _winner_source(S, D, b):
    """Source identity of the highest logical index naming byte b.
    Precondition: _is_dest(D, b). Scan; scalar only."""
    best = -1
    for j in range(len(D)):
        if D[j] == b and j > best:
            best = j
    return S[best]


def _on_cycle(S, D, b, K):
    """True iff byte b lies on a cycle of the destination->source graph.
    Iterative walk bounded by K steps; scalar only."""
    cur = b
    for _ in range(1, K + 1):
        cur = _winner_source(S, D, cur)
        if cur == b:
            return True
    return False


def _distance_to_sink(S, D, b, K):
    """Steps from destination byte b to its sink (cycle node or outside
    source); 0 when b is itself on a cycle. Iterative; scalar only.

    Along each non-cycle edge the distance drops by one, so processing nodes in
    descending distance reads every initial byte value before the byte that
    supplies it is overwritten.
    """
    cur = b
    for step in range(1, K + 2):
        cur = _winner_source(S, D, cur)
        if not _is_dest(D, cur):
            return step            # sink: outside source (never written)
        if cur == b:
            return 0               # b is on a cycle
    # Walk entered a cycle that does not contain b: find the entry point.
    cur = b
    for i in range(1, K + 1):
        cur = _winner_source(S, D, cur)
        if _on_cycle(S, D, cur, K):
            return i
    return K  # defensive; unreachable for well-formed inputs


def bounded_alias_copy(mem, S, D):
    """In-place bounded-space alias copy (§5.5 snapshot semantics).

    Mutates mem only. Uses scalar locals and scans over S, D, mem; no
    recursion; no container construction; one saved byte per cycle rotation.
    Duplicate destinations resolve to the highest logical index (witness
    choice, not an ISA mandate).
    """
    n = len(D)
    if n == 0:
        return
    K = 0
    for j in range(n):
        if S[j] >= K:
            K = S[j] + 1
        if D[j] >= K:
            K = D[j] + 1

    # Phase 1: non-cycle nodes, descending distance to sink. Each write reads
    # the winner's initial value, which is still intact because the winner is
    # closer to its sink and is processed later (or never written).
    for d in range(K, 0, -1):
        for b in range(K):
            if _is_dest(D, b) and _distance_to_sink(S, D, b, K) == d:
                mem[b] = mem[_winner_source(S, D, b)]

    # Phase 2: rotate each cycle once via its lowest representative, saving
    # exactly one byte. Cycles are reached after all in-trees are drained.
    for b in range(K):
        if not _is_dest(D, b) or _distance_to_sink(S, D, b, K) != 0:
            continue
        rep = b
        cur = _winner_source(S, D, b)
        steps = 0
        while cur != b and steps < K:
            if cur < rep:
                rep = cur
            cur = _winner_source(S, D, cur)
            steps += 1
        if rep != b:
            continue  # rotate this cycle when the ascending scan reaches rep
        saved = mem[rep]
        m = 1
        c = _winner_source(S, D, rep)
        while c != rep and m < K:
            m += 1
            c = _winner_source(S, D, c)
        cur = rep
        for _ in range(m - 1):
            nxt = _winner_source(S, D, cur)
            mem[cur] = mem[nxt]
            cur = nxt
        mem[cur] = saved


# --------------------------------------------------- space allocation guard --
_alloc_count = [0]


def _counting_ctor(name, real):
    def ctor(*args, **kwargs):
        _alloc_count[0] += 1
        return real(*args, **kwargs)
    ctor.__name__ = name
    return ctor


def run_implementation_guarded(mem, S, D):
    """Call the implementation with a container-allocation tripwire active.

    Counts direct calls to the named constructors, not total allocations.
    """
    import builtins
    names = ('list', 'dict', 'set', 'frozenset', 'tuple', 'bytes', 'bytearray')
    saved = {}
    for name in names:
        if name in globals():
            saved[name] = globals()[name]
        globals()[name] = _counting_ctor(name, getattr(builtins, name))
    before = _alloc_count[0]
    try:
        bounded_alias_copy(mem, S, D)  # name looked up at call time (--red binds stub)
    finally:
        for name in names:
            if name in saved:
                globals()[name] = saved[name]
            else:
                globals().pop(name, None)
    return _alloc_count[0] - before


# ------------------------------------------------------------- case check ----
def check_case(v0, S, D):
    """Run the implementation on a fresh copy of v0; verify against the oracle.

    Returns (ok, failures, uncontended, allocs).
    """
    mem = list(v0)  # output memory: allowed allocation (input/output budget)
    failures = []
    try:
        allocs = run_implementation_guarded(mem, S, D)
    except Exception as exc:
        return False, ['implementation raised %r' % (exc,)], len(set(D)) == len(D), 0
    cand, wit, uncontended = oracle_expectations(v0, S, D)
    for b in range(len(v0)):
        if not cand[b]:
            if mem[b] != v0[b]:
                failures.append('byte %d: untouched expected %d, got %d' % (b, v0[b], mem[b]))
        else:
            if mem[b] not in cand[b]:
                failures.append('byte %d: %d not among candidates %s (§5.5)' % (b, mem[b], cand[b]))
            if mem[b] != wit[b]:
                failures.append('byte %d: witness expected %d, got %d' % (b, wit[b], mem[b]))
    if uncontended:
        for j in range(len(D)):
            if mem[D[j]] != v0[S[j]]:
                failures.append('uncontended: dest %d expected initial source %d, got %d'
                               % (D[j], v0[S[j]], mem[D[j]]))
    return not failures, failures, uncontended, allocs


# ------------------------------------------------------ negative control ----
def naive_sequential_copy(mem, S, D):
    """Negative control: naive in-order sequential copy. Expected to violate
    the snapshot rule on aliased cases — proves the oracle discriminates."""
    for j in range(len(D)):
        mem[D[j]] = mem[S[j]]


def run_negative_control():
    violations = 0
    swap_violates = False
    for n in EXHAUSTIVE_LENGTHS:
        for S in product(range(EXHAUSTIVE_LOCATIONS), repeat=n):
            for D in product(range(EXHAUSTIVE_LOCATIONS), repeat=n):
                mem = list(V0)
                naive_sequential_copy(mem, S, D)
                cand, _, _ = oracle_expectations(V0, S, D)
                bad = False
                for b in range(len(V0)):
                    if cand[b]:
                        if mem[b] not in cand[b]:
                            bad = True
                    elif mem[b] != V0[b]:
                        bad = True
                if bad:
                    violations += 1
                    if S == (0, 1) and D == (1, 0):
                        swap_violates = True
    return violations, swap_violates


# ---------------------------------------------------------- targeted cases ----
def targeted_cases():
    """(name, v0, S, D): longer chains, cycles, duplicates. All small."""
    v8 = [10 * (b + 1) for b in range(8)]
    v3 = [10, 20, 30]
    v2 = [10, 20]
    return [
        ('swap [P,Q]->[Q,P] (§5.5)', v2, (0, 1), (1, 0)),
        ('empty copy', v2, (), ()),
        ('self-copy', v3, (1,), (1,)),
        ('long chain into self-loop, K=8, n=8', v8,
         (6, 5, 4, 3, 2, 1, 0, 0), (7, 6, 5, 4, 3, 2, 1, 0)),
        ('all destinations duplicate, n=10, K=3', v3,
         (0, 1, 2, 0, 1, 2, 0, 1, 2, 0), (1,) * 10),
        ('duplicate destinations into outside source', v3, (1, 2, 1), (2, 0, 0)),
        ('chain length 2 into outside, duplicate dest', v3, (1, 2, 1), (2, 0, 2)),
        ('tree into self-loop with duplicate dest', v3, (1, 0, 1), (0, 1, 1)),
        ('full 3-cycle', v3, (1, 2, 0), (2, 0, 1)),
        ('2-cycle with in-tree node and duplicate dest', v3, (0, 1, 1), (1, 2, 0)),
    ]


# ------------------------------------------------------------------- main ----
def main(argv):
    path = os.path.abspath(__file__)
    red = '--red' in argv
    if red:
        globals()['bounded_alias_copy'] = _stub_copy
        mode = 'RED (--red: stub implementation; failures expected)'
    else:
        mode = 'GREEN (default: real implementation)'

    print('== %s ==' % path)
    print('bounded-space alias-copy verification — DRAFT2-ISA.md §5.5 / claim M3')
    print('mode: %s' % mode)

    total = passed = unc_total = 0
    max_allocs = 0
    failures = []
    per_length = {}
    for n in EXHAUSTIVE_LENGTHS:
        t = p = u = 0
        for S in product(range(EXHAUSTIVE_LOCATIONS), repeat=n):
            for D in product(range(EXHAUSTIVE_LOCATIONS), repeat=n):
                t += 1
                ok, fails, unc, allocs = check_case(V0, S, D)
                if allocs > max_allocs:
                    max_allocs = allocs
                if unc:
                    u += 1
                if ok:
                    p += 1
                else:
                    failures.append(('exhaustive', S, D, fails))
        per_length[n] = (t, p, u)
        total += t
        passed += p
        unc_total += u

    print('exhaustive (lengths %s over %d locations): %d cases'
          % (','.join(str(n) for n in EXHAUSTIVE_LENGTHS), EXHAUSTIVE_LOCATIONS, total))
    for n in EXHAUSTIVE_LENGTHS:
        t, p, u = per_length[n]
        print('  length %d: %d/%d pass (%d uncontended)' % (n, p, t, u))
    print('  spec candidate rule + witness (highest logical index) + '
          'uncontended==initial source: %d/%d pass' % (passed, total))
    print('  uncontended cases checking result==initial source: %d' % unc_total)

    t_total = t_pass = 0
    t_failures = []
    for name, v0, S, D in targeted_cases():
        t_total += 1
        ok, fails, unc, allocs = check_case(v0, S, D)
        if allocs > max_allocs:
            max_allocs = allocs
        if ok:
            t_pass += 1
        else:
            t_failures.append(('targeted', name, S, D, fails))
    print('targeted (chains, cycles, duplicates): %d/%d pass' % (t_pass, t_total))
    for entry in t_failures:
        print('  FAIL %s: %s' % (entry[1], entry[4][:2]))

    violations, swap_violates = run_negative_control()
    control_ok = violations > 0 and swap_violates
    print('negative control (naive sequential copy): %d spec violations over the '
          'exhaustive space; §5.5 swap case violates: %s -> %s'
          % (violations, swap_violates, 'oracle discriminates' if control_ok else 'VACUOUS — BAD'))

    space_ok = max_allocs <= SPACE_BUDGET
    print('tripwire: max monitored constructor calls per copy = %d '
          '(budget %d) -> %s'
          % (max_allocs, SPACE_BUDGET, 'pass' if space_ok else 'BUDGET EXCEEDED'))
    print('recursion: none (iterative scans only; structural)')
    print('limitations: exhaustive capped at lengths 0..4 / 3 locations; runtime '
          'polynomial in locations; identities assumed inside the memory window; '
          'highest-index duplicate rule is a witness choice, not an ISA mandate')

    ok_all = (passed == total and t_pass == t_total and control_ok
              and space_ok and not failures and not t_failures)
    if red:
        verdict = 'RED — failures reproduced as expected in --red mode' if not ok_all \
            else 'RED mode unexpectedly passed — stub not active'
    elif ok_all:
        verdict = 'GREEN — claim M3 verified within stated limits'
    else:
        verdict = 'RED — unexpected failures'
    print('VERDICT: %s' % verdict)
    if not ok_all:
        for entry in (failures + t_failures)[:5]:
            print('  sample failure: %s' % (entry,))
    return 0 if (not red and ok_all) else 1


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))