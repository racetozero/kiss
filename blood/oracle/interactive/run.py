#!/usr/bin/env python3
"""Compare the interactive mode of two builds of kiss, picture by picture.

    python3 blood/oracle/interactive/run.py RUST_KISS BLOOD_KISS [-k TEXT] [--keep DIR] [--jobs N]

Each case types the same keys into both programs, each in a terminal of its own, with the same files
and the same scripted provider. The pictures of the screen must be equal, with their colors, the
rows above the screen, the cursor and the title, and so must the requests to the provider and the
exit code. A case that varies also runs in a narrow and in a large terminal and with the light
theme. See `driver.py` for what keeps the programs away from the files and the services of the user.
"""

from __future__ import annotations

import argparse
import difflib
import json
import re
import shutil
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

import cases as case_table  # noqa: E402
import helper_cases  # noqa: E402, F401 - adds its cases to the table
from driver import Case, Outcome, run_case  # noqa: E402

PATTERN = re.compile(
    r"(?P<stamp>20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z)"
    r"|(?P<ms>\b1[789]\d{11}\b)"
    # Random ids and the times in file names, also when the end of a row cuts them. Each keeps its
    # length, because the row does.
    r"|(?P<random>(?<![0-9A-Za-z])(?=[a-f-]*\d)[0-9a-f-]{5,}(?![0-9A-Zg-z]))"
    r"|(?P<temp>kiss-(?:bash|context)-[0-9A-Za-z]+)"
    r"|(?P<spin>[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏])"
    r"|(?P<time>(?<![\w.,])\d+(?:\.\d+)?(?:ms|s)\b)"
    r"|(?P<ago>\b(?:just now|\d+s ago))"
)


def normal(line: str, root: str, port: int) -> str:
    def name(match: re.Match[str]) -> str:
        return "#" * len(match.group()) if match.lastgroup == "random" else (match.lastgroup or "").upper()

    # Two libraries name the fault of a picture or of a certificate in their own words.
    line = re.sub(r"(is not a valid PNG): .*", r"\1", line)
    line = re.sub(r"(voice: ).*(certificate).*", r"\1\2", line)
    # They also pack the same pixels in different bytes.
    line = re.sub(r"iVBORw0KGgo[A-Za-z0-9+/=]{20,}", "PNG", line)
    line = line.replace(root, "ROOT").replace(root.replace("/", "-").strip("-"), "SLUG")
    return PATTERN.sub(name, line.replace(f"127.0.0.1:{port}", "PROVIDER"))


def describe(outcome: Outcome, root: str) -> list[str]:
    lines: list[str] = []
    for title, picture in outcome.pictures:
        lines.append(f"=== {title}")
        lines += [normal(line, root, outcome.port) for line in picture]
    return lines


def variants(case: Case) -> list[Case]:
    if not case.varies:
        return [case]
    settings = "home/.kiss/agent/settings.json"
    light = {**case.files, settings: json.dumps({**json.loads(case.files.get(settings, "{}")), "theme": "light"})}
    return [
        case,
        replace(case, name=f"{case.name} (narrow)", size=(44, 18)),
        replace(case, name=f"{case.name} (large)", size=(180, 60)),
        replace(case, name=f"{case.name} (light)", files=light),
    ]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("-k", dest="pick", default="", help="run only the cases whose name contains this, or one of several texts with commas between them")
    parser.add_argument("--keep", type=Path, help="write the pictures of both builds into this directory")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--lines", type=int, default=30, help="how much of a difference to show")
    args = parser.parse_args()
    chosen = [v for case in case_table.CASES for v in variants(case) if any(part in v.name for part in args.pick.split(","))]
    # A short path, because the program cuts long ones. In a container it gets the length that it has
    # on a Mac, so that rows wrap at places that `normal` knows.
    base = Path("/tmp").resolve() if sys.platform == "darwin" else Path("/private/tmp")
    base.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="ks-", dir=base))

    def compare(item: tuple[int, Case]) -> tuple[Case, list[str], list[str]]:
        index, case = item
        texts: list[list[str]] = []
        for program in (args.rust.resolve(), args.blood.resolve()):
            # Both programs get the same path, because a path is part of what they show.
            root = work / f"case{index}"
            shutil.rmtree(root, ignore_errors=True)
            root.mkdir()
            texts.append(describe(run_case(case, program, root), str(root)))
        return case, texts[0], texts[1]

    differences = 0
    try:
        with ThreadPoolExecutor(args.jobs) as pool:
            for case, rust, blood in pool.map(compare, enumerate(chosen)):
                if args.keep:
                    args.keep.mkdir(parents=True, exist_ok=True)
                    for side, lines in (("rust", rust), ("blood", blood)):
                        (args.keep / f"{case.name.replace('/', '')}.{side}.txt").write_text("\n".join(lines))
                if rust == blood:
                    print(f"{'BAD ' if '=== failures' in rust else 'ok  '} {case.name}", flush=True)
                    differences += "=== failures" in rust
                    continue
                differences += 1
                print(f"DIFF {case.name}")
                for line in list(difflib.unified_diff(rust, blood, "rust", "blood", lineterm="", n=1))[: args.lines]:
                    print("    " + line[:400], flush=True)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"{len(chosen)} cases, {differences} differences")
    return 1 if differences else 0


if __name__ == "__main__":
    sys.exit(main())
