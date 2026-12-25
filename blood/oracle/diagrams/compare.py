"""Compares the Blood package `diagrams` with the Rust crates it replaces.

    cargo build --release --manifest-path oracle/rust-diagrams/Cargo.toml
    blood build oracle.diagrams.main -o build/diagrams-oracle
    python3 oracle/diagrams/compare.py [GROUP...] [--seed N] [--count N] [--show N] [--fuzz]

Run it in `blood/`. A group is `latex`, `width` or a diagram kind from `cases.py`; the default is
every group. Every case goes to both programs. The variables RUST and NEW name other programs with
the same input and output; the Rust crate that replaces both crates in kiss is compared so:

    cargo build --release -p kiss-diagrams --example cases
    NEW=../target/release/examples/cases python3 oracle/diagrams/compare.py

`--fuzz` damages the sources first; then only a crash
of the Blood program, or a result that differs from a Rust program that did not panic, counts.
"""

import argparse
import collections
import concurrent.futures
import datetime
import os
import pickle
import subprocess
import sys

import cases

RUST = os.environ.get("RUST", "oracle/rust-diagrams/target/release/diagrams-oracle")
BLOOD = os.environ.get("NEW", "build/diagrams-oracle")


def run(program, records, limit=3600):
    data = "".join(records).encode()
    done = subprocess.run([program], input=data, capture_output=True, timeout=limit, env={**os.environ, "TODAY": str((datetime.date.today() - datetime.date(1970, 1, 1)).days)})
    return done.returncode, done.stderr.decode(errors="replace"), done.stdout.decode().split("\0")[:-1]


def run_rust_part(part):
    """Results for some records. Where the crate never finishes or overflows the stack, `panic`."""
    if not part:
        return []
    try:
        code, _, results = run(RUST, part, 20 if len(part) == 1 else 60)
        if code == 0:
            return results
    except subprocess.TimeoutExpired:
        pass
    if len(part) == 1:
        return ["panic"]
    half = len(part) // 2
    return run_rust_part(part[:half]) + run_rust_part(part[half:])


def run_rust(records):
    """The Rust results, from `build/rust-oracle.pickle` where known: some cases take seconds."""
    path = "build/rust-oracle.pickle"
    known = pickle.load(open(path, "rb")) if os.path.exists(path) else {}
    missing = list(dict.fromkeys(r for r in records if r not in known))
    parts = [missing[i : i + 20] for i in range(0, len(missing), 20)]
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for part, results in zip(parts, pool.map(run_rust_part, parts)):
            assert len(part) == len(results)
            known.update(zip(part, results))
    pickle.dump(known, open(path, "wb"))
    return [known[r] for r in records]


def main():
    p = argparse.ArgumentParser()
    p.add_argument("groups", nargs="*")
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--count", type=int, default=60)
    p.add_argument("--show", type=int, default=2)
    p.add_argument("--fuzz", action="store_true")
    p.add_argument("--write", help="write the cases to this file and stop")
    a = p.parse_args()
    all_cases = cases.make(a.groups, a.seed, a.count, a.fuzz)
    records = [f"{kind} {arg}\n{source}\0" for _, kind, arg, source in all_cases]
    if a.write:
        open(a.write, "w").write("".join(records))
        return
    code, error, blood = run(BLOOD, records)
    if code != 0:
        # Find the case that stops the program.
        lo, hi = 0, len(records)
        while hi - lo > 1:
            mid = (lo + hi) // 2
            if run(BLOOD, records[lo:mid])[0] != 0:
                hi = mid
            else:
                lo = mid
        print(f"CRASH in case {lo}: {error[:600]}\n{records[lo]!r}\n{records[lo][:-1]}")
        sys.exit(1)
    rust = run_rust(records)
    assert len(blood) == len(rust) == len(records), (len(blood), len(rust), len(records))
    total, bad, drawn, varied, panics, shown = collections.Counter(), collections.Counter(), collections.Counter(), 0, 0, 0
    for (group, kind, arg, source), got, want in zip(all_cases, blood, rust):
        total[group] += 1
        drawn[group] += got.startswith("ok")
        options = want.split("\x01")
        varied += len(options) > 1
        if "panic" in options:
            panics += 1
            continue
        if got not in options and kind == "mermaid" and group in ("flowchart", "state", "class", "architecture"):
            # A layout that Rust draws rarely: ask again before calling it a difference.
            again = run(RUST, [f"{kind} {arg}\n{source}\0"] * 40)[2]
            options = [text for result in again for text in result.split("\x01")]
        if got in options:
            continue
        bad[group] += 1
        if shown < a.show:
            shown += 1
            print(f"=== {group}: {kind} {arg}\n{source}\n--- rust ({len(options)})\n{options[0]}\n--- blood\n{got}")
    for group in total:
        print(f"{group:12} {total[group]:6} cases {drawn[group]:6} drawn {bad[group]:5} differ")
    print(f"total {sum(total.values())}, differ {sum(bad.values())}, rust draws several layouts {varied}, rust panics {panics}")
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
