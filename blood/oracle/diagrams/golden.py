"""Writes `diagrams/golden_table.blood` and `../crates/kiss-diagrams/src/golden.txt`: sources with what
the Rust crates make of them, for the tests of both packages.

    python3 oracle/diagrams/golden.py

The sources are the crate's regression corpus and the hand-written cases. Those that the crate does not
always draw the same way, and those with control characters, are left out. Run it in `blood/`.
"""

import glob

import compare
import mermaid_cases

WIDTH = 80


def main():
    cases = []
    for f in sorted(glob.glob(mermaid_cases.CRATE + "tests/regression_corpus/sources/*")):
        cases.append(open(f, encoding="utf-8").read())
    for kind in mermaid_cases.GROUPS:
        cases += mermaid_cases.HAND[kind]
    cases = [c for c in dict.fromkeys(cases) if all(ch >= " " or ch == "\n" for ch in c)]
    out = []
    # Without a start date a task starts today.
    records = [f"mermaid {WIDTH}\n{c}\0" for c in cases if "gantt\nx: 3d" not in c]
    for record, want in zip(records, compare.run_rust(records)):
        if "\x01" in want or "\x1b" in want or want == "panic":
            continue
        source = record.split("\n", 1)[1][:-1]
        out.append(source + "\n=====\n" + want)
    text = "\n#####\n".join(out)
    assert '"###' not in text
    with open("diagrams/golden_table.blood", "w", encoding="utf-8") as f:
        f.write("/// Written by `oracle/diagrams/golden.py`; do not edit.\nnamespace diagrams\n\n")
        f.write(f"/// Sources and drawings at {WIDTH} columns.\npriv const GOLDEN: str = r###\"{text}\"###\n")
        f.write(f"\npriv const GOLDEN_COUNT: u64 = {len(out)}\n")
    with open("../crates/kiss-diagrams/src/golden.txt", "w", encoding="utf-8") as f:
        f.write(text + "\n")
    print(len(out), "cases,", len(text.encode()), "bytes")


main()
