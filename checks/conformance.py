#!/usr/bin/env python3
"""Audit the Draft 2 §10 ledger against real Cargo test harnesses."""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ID = r"[A-Z][1-9][0-9]*"
NAME = r"[A-Za-z_][A-Za-z_0-9]*"
LINK = re.compile(
    rf"`(crates/[a-z0-9_-]+/(?:tests|src)/(?:{NAME}/)*{NAME}\.rs)"
    rf"#({NAME}(?:::{NAME})*)`"
)
HEADER = "| ID | Native evidence | Host-only evidence | Observation / remaining gap |"


@dataclass(frozen=True)
class Evidence:
    path: str
    name: str

    def target(self, root):
        _, crate, kind, *parts = Path(self.path).parts
        manifest = f"crates/{crate}/Cargo.toml"
        source = root / self.path
        if not source.is_file() or not source.resolve().is_relative_to(root):
            raise ValueError(f"dead evidence path: {self.path}")
        if not (root / manifest).is_file():
            raise ValueError(f"missing Cargo manifest: {manifest}")
        leaf = self.name.split("::")[-1]
        declaration = rf"(?m)^\s*#\[test\]\s*(?:#\[[^\n]*\]\s*)*(?:pub\s+)?fn\s+{leaf}\s*\("
        if len(re.findall(declaration, source.read_text(encoding="utf-8"))) != 1:
            raise ValueError(f"missing or ambiguous test declaration: {self.path}#{self.name}")
        if kind == "src":
            modules = (*parts[:-1], Path(parts[-1]).stem)
            modules = tuple(part for part in modules if part not in {"lib", "mod"})
            if not self.name.startswith("::".join((*modules, ""))):
                raise ValueError(f"test module does not match source: {self.path}#{self.name}")
            return manifest, "--lib"
        if len(parts) == 1:
            return manifest, "--test", Path(parts[0]).stem
        if parts[-1] == "main.rs" and len(parts) == 2:
            return manifest, "--test", parts[0]
        raise ValueError(f"use a Cargo integration test entry point: {self.path}")


@dataclass(frozen=True)
class Row:
    native: tuple
    host: tuple
    note: str

    @property
    def coverage(self):
        if self.note.startswith("Covered:"):
            return "covered"
        return "native-partial" if self.native else "host-only" if self.host else "gap"


def unique(ids, label):
    duplicates = sorted(key for key, count in Counter(ids).items() if count > 1)
    if duplicates:
        raise ValueError(f"duplicate {label} IDs: {', '.join(duplicates)}")


def isa_ids(text):
    section = re.search(r"(?ms)^## 10\. [^\n]+\n(.*?)(?=^#{1,3} |\Z)", text)
    ids = re.findall(rf"(?m)^\| *({ID}) *\|", section[1]) if section else []
    unique(ids, "ISA")
    if len(ids) != 35:
        raise ValueError(f"expected 35 obligations in ISA §10, found {len(ids)}")
    return ids


def evidence(cell):
    if cell == "—":
        return ()
    links = []
    for token in cell.split("; "):
        match = LINK.fullmatch(token)
        if not match:
            raise ValueError(f"malformed evidence link: {token!r}")
        links.append(Evidence(*match.groups()))
    return tuple(links)


def ledger(text, ids):
    lines = text.splitlines()
    if lines.count(HEADER) != 1:
        raise ValueError("missing or duplicate conformance table header")
    table = lines[lines.index(HEADER) + 1:]
    if not table or not re.fullmatch(r"\|(?: *--- *\|){4}", table[0]):
        raise ValueError("missing conformance table separator")
    rows = {}
    for line in table[1:]:
        if not line.startswith("|"):
            break
        cells = [cell.strip() for cell in line.split("|")]
        if len(cells) != 6 or cells[0] or cells[-1] or not re.fullmatch(ID, cells[1]):
            raise ValueError(f"malformed conformance row: {line}")
        _, key, native, host, note, _ = cells
        unique([*rows, key], "ledger")
        row = Row(evidence(native), evidence(host), note)
        refs = row.native + row.host
        if len(refs) != len(set(refs)):
            raise ValueError(f"{key}: duplicate evidence link")
        if not note or (row.coverage == "covered" and (not row.native or "Gap:" in note)):
            raise ValueError(f"{key}: covered needs native evidence and no gap")
        if row.coverage != "covered" and not note.partition("Gap:")[2].strip():
            raise ValueError(f"{key}: incomplete row needs an explicit Gap:")
        rows[key] = row
    missing, extra = sorted(set(ids) - rows.keys()), sorted(rows.keys() - set(ids))
    if missing or extra:
        raise ValueError(f"ledger IDs differ from ISA: missing {missing}; unexpected {extra}")
    return rows


def cargo(root, target, *args):
    manifest, *selector = target
    cmd = ["cargo", "test", "--locked", "--color", "never", "--manifest-path", manifest,
           *selector, "--", *args]
    result = subprocess.run(cmd, cwd=root, text=True, capture_output=True)
    if result.returncode:
        raise ValueError(f"{' '.join(cmd)} exited {result.returncode}\n{result.stderr}{result.stdout}")
    return result.stdout


# Cargo can exit successfully with zero matching tests. Check exact names and pass counts for each
# harness.
def verify(root, rows, run):
    targets = defaultdict(set)
    refs = {ref for row in rows.values() for ref in row.native + row.host}
    for ref in sorted(refs, key=lambda ref: (ref.path, ref.name)):
        targets[ref.target(root)].add(ref.name)
    for target, names in targets.items():
        listed = Counter(re.findall(r"(?m)^(.+): test$", cargo(root, target, "--list")))
        dead = sorted(name for name in names if listed[name] != 1)
        if dead:
            raise ValueError(f"{' '.join(target)}: tests missing or ambiguous in Cargo --list: {dead}")
    if run:
        for target, names in targets.items():
            output = cargo(root, target, "--exact", "--format", "pretty", *sorted(names))
            passed = Counter(re.findall(r"(?m)^test (.+) \.\.\. ok$", output))
            if passed != Counter(names):
                raise ValueError(f"{' '.join(target)}: expected exact passing tests {sorted(names)}\n{output}")
    return sum(map(len, targets.values())), len(targets)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", action="store_true", help="execute each listed evidence test")
    parser.add_argument("--require-complete", action="store_true", help="exit 1 for any coverage gap")
    args = parser.parse_args()
    try:
        ids = isa_ids((ROOT / "DRAFT2-ISA.md").read_text(encoding="utf-8"))
        rows = ledger((ROOT / "docs/conformance.md").read_text(encoding="utf-8"), ids)
        tests, targets = verify(ROOT, rows, args.run)
    except (ValueError, OSError) as error:
        print(f"conformance: {error}", file=sys.stderr)
        return 2
    for key in ids:
        row = rows[key]
        execution = ("passed" if args.run else "listed, not run") if row.native or row.host else "none"
        print(f"{key:>2}  {row.coverage:<14} [{execution}]  {row.note}")
    counts = Counter(row.coverage for row in rows.values())
    tally = ", ".join(f"{counts[key]} {key}" for key in ("covered", "native-partial", "host-only", "gap"))
    print(f"{len(ids)} §10 rows: {tally}. {tests} distinct tests across {targets} Cargo targets "
          f"{'passed' if args.run else 'listed (not executed)'}. Evidence is not a freeze verdict.")
    return int(args.require_complete and counts["covered"] != len(ids))


if __name__ == "__main__":
    sys.exit(main())
