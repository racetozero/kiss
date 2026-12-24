#!/usr/bin/env python3
"""Compare the modes without a screen of two builds of kiss.

    python3 blood/oracle/modes/run.py RUST_KISS BLOOD_KISS [-k TEXT] [--keep DIR] [--repeat N]

Each case runs both programs with the same command line, input, files and scripted provider, one
after the other in the same directory, which is made new for each. The exit code, standard output,
standard error, every file afterwards and the bodies of the provider requests must be equal. Random
ids and times get stable names first. Nothing outside the temporary directory is read or written,
and the provider is a server on the loopback interface.
"""

from __future__ import annotations

import argparse
import difflib
import re
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

import cases as case_table  # noqa: E402
from harness import Case, Outcome, run_case  # noqa: E402

UUID = r"[0-9a-f]{8}-[0-9a-f]{4}-[47][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
PATTERN = re.compile(
    rf"(?P<file>\d{{4}}-\d\d-\d\d-\d\d-\d\d-\d\d)_(?={UUID})"
    rf"|(?P<uuid>{UUID})"
    r"|(?P<stamp>20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z)"
    r"|(?P<ms>\b1[789]\d{11}\b)"
    r"|(?P<bash>kiss-(?:bash|context)-[0-9A-Za-z]+)"
    r'|(?P<id>(?<=")[0-9a-f]{8}(?="))'
)


def normal(text: str, names: dict[str, str], root: str, port: int) -> str:
    def name(match: re.Match[str]) -> str:
        kind = match.lastgroup or ""
        if kind in ("file", "stamp", "ms", "bash"):
            return kind.upper() + ("_" if kind == "file" else "")
        return names.setdefault(match.group(), f"<{kind}{len(names)}>")

    text = text.replace(root, "ROOT").replace(root.replace("/", "-").strip("-"), "SLUG")
    return PATTERN.sub(name, text.replace(f"127.0.0.1:{port}", "PROVIDER"))


def describe(outcome: Outcome, root: str) -> str:
    """One text with everything that a case left behind."""
    names: dict[str, str] = {}

    def clean(text: str) -> str:
        return normal(text, names, root, outcome.port)

    parts = [f"exit {outcome.code}"]
    parts += [f"--- {title}\n{clean(text)}" for title, text in outcome.streams]
    parts += [f"--- request {i}\n{clean(body)}" for i, body in enumerate(outcome.requests)]
    files = [(path, text) for path, text in outcome.files.items()]
    # The names of session files are random, so their content gives the order.
    files.sort(key=lambda item: (PATTERN.sub("#", item[0].replace(root, "")), PATTERN.sub("#", item[1])))
    parts += [f"--- file {clean(path)}\n{clean(text)}" for path, text in files]
    return "\n".join(parts)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("-k", dest="pick", default="", help="run only the cases whose name contains this")
    parser.add_argument("--keep", type=Path, help="write the texts of both builds into this directory")
    parser.add_argument("--repeat", type=int, default=1)
    args = parser.parse_args()
    chosen: list[Case] = [case for case in case_table.CASES if args.pick in case.name]
    work = Path(tempfile.mkdtemp(prefix="kiss-modes-")).resolve()
    differences = 0
    try:
        for _ in range(args.repeat):
            for case in chosen:
                texts: list[str] = []
                for program in (args.rust.resolve(), args.blood.resolve()):
                    root = work / "run"
                    shutil.rmtree(root, ignore_errors=True)
                    root.mkdir()
                    texts.append(describe(run_case(case, program, root), str(root)))
                if args.keep:
                    args.keep.mkdir(parents=True, exist_ok=True)
                    for side, text in zip(("rust", "blood"), texts):
                        (args.keep / f"{case.name}.{side}.txt").write_text(text, errors="surrogateescape")
                if texts[0] == texts[1]:
                    print(f"ok   {case.name}")
                    continue
                differences += 1
                print(f"DIFF {case.name}")
                lines = difflib.unified_diff(texts[0].split("\n"), texts[1].split("\n"), "rust", "blood", lineterm="", n=1)
                for line in list(lines)[:40]:
                    print("    " + line[:600])
                sys.stdout.flush()
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"{len(chosen) * args.repeat} cases, {differences} differences")
    return 1 if differences else 0


if __name__ == "__main__":
    sys.exit(main())
