#!/usr/bin/env python3
"""Feeds damaged and extreme input to the Blood packages and reports every trap.

    (cd blood && blood build oracle.fuzz.main -o build/fuzz)
    python3 blood/oracle/fuzz/fuzz.py blood/build/fuzz [--groups A,B] [--seed N] [--count N] [--jobs N]
    python3 blood/oracle/fuzz/fuzz.py blood/build/fuzz --case GROUP:SEED:NUMBER

A trap ends a Blood program and the program cannot catch it, so this script starts the program again
after the case that ended it. A case that runs for more than LIMIT seconds counts as a fault too. The
exit code is 1 when there was any. All files are in a temporary directory. On macOS the program runs
under `sandbox-exec`, which refuses writes anywhere else and connections to other machines.
"""

from __future__ import annotations

import argparse
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
LIMIT = 30.0
SANDBOX = """(version 1)(allow default)
(deny network-outbound (remote ip))
(allow network-outbound (remote ip "localhost:*"))
(deny file-write*)
(allow file-write* (subpath "WORK") (literal "/dev/null"))
(deny process-exec (literal "/usr/bin/security") (literal "/usr/bin/osascript") (literal "/usr/bin/open"))
"""
# Cases for each group in a run with `--count 1000`; slow groups get fewer.
WEIGHT = {
    "markdown": 4, "diagram": 10, "latex": 20, "code": 1, "width": 10, "terminal": 2, "command-line": 10, "typed": 20, "pattern": 20, "deep": 0.6, "edit": 10,
    "script": 5, "image": 0.5, "record": 40, "session": 1, "project": 0.5, "stream": 4, "tool": 5,
}


@dataclass(frozen=True)
class Fault:
    group: str
    seed: int
    number: int
    text: str

    @property
    def place(self) -> str:
        """What two faults with the same cause have in common."""
        if self.text.startswith("no end"):
            return f"{self.group}: no end"
        frames = re.findall(r"([\w/.-]+\.blood:\d+(?::\d+)?)", self.text)
        own = [f for f in frames if "oracle/fuzz" not in f]
        return f"{self.text.strip().splitlines()[0][:160]} @ {(own or frames or ['?'])[0]}"


def corpus(folder: Path, seed: int) -> None:
    """Writes the documents that the cases damage. The generators are those of the other oracles."""
    sys.path[:0] = [str(HERE.parent / "diagrams"), str(HERE.parent / "workflow")]
    made = folder / "made"
    subprocess.run([sys.executable, HERE.parent / "ai_cases.py", made / "ai", str(seed), "120", "200"], check=True, capture_output=True)
    subprocess.run([sys.executable, HERE.parent / "coding_cases.py", made / "coding", str(seed), "1"], check=True, capture_output=True)
    scripts = subprocess.run([sys.executable, HERE.parent / "workflow" / "cases.py", "300", str(seed)], check=True, capture_output=True, text=True).stdout

    def write(name: str, texts: list[str]) -> None:
        (folder / f"{name}.txt").write_bytes(b"\0".join(t.encode(errors="replace").replace(b"\0", b" ") for t in texts if t.strip()))

    r = random.Random(seed)
    documents = [p.read_text() for p in [*ROOT.glob("*.md"), *ROOT.glob("docs/*.md"), *ROOT.glob("crates/*/*.md")]]
    pieces = [piece for text in documents for piece in re.split(r"\n(?=## )", text)]
    write("markdown", pieces)
    write("edit", pieces)
    from kinds import HAND, RANDOM  # noqa: PLC0415
    import kinds_boxes, kinds_charts, kinds_lines, kinds_tables  # noqa: E401, F401, PLC0415

    graphs = ["graph TD\nA[Start] --> B{Choice}\nB -->|yes| C\nB -->|no| D\nsubgraph s\nC --> D\nend\n", "stateDiagram-v2\n[*] --> A\nA --> B: go\nstate B {\n[*] --> C\n}\nB --> [*]\n"]
    write("diagram", graphs * 5 + [t for texts in HAND.values() for t in texts] + [f(r) for f in RANDOM.values() for _ in range(20)])
    code = [*ROOT.glob("scripts/*"), *ROOT.glob("crates/*/ts/*.ts"), *ROOT.glob("crates/*/package.json"), *ROOT.glob("*.toml"), *ROOT.glob(".github/workflows/*.yml"), *ROOT.glob("crates/kiss-core-wasm/test/*"), *ROOT.glob("crates/kiss-ai/src/*.rs")]
    write("code", [p.read_text(errors="replace") for p in code if p.is_file()] + documents[:3])
    write("script", [re.sub(r"^[^\n]*\n", "", s) for s in scripts.split("\n=== ")])
    write("typed", [line for name in ("inputs.jsonl", "headers.jsonl") for line in (made / "coding" / name).read_text().splitlines()[:400]] + ["/loop 15m check", "/review a \"b c\" $1", "file:///tmp/a%20b '/x y'", "---\nname: a\nx: {a: [1, *b]}\n---\nx"])
    write("session", [p.read_text(errors="replace") for p in sorted((made / "coding" / "foreign").rglob("*.jsonl"))[:300]])
    replies = [line for name in ("streams", "rest", "bedrock", "sockets") for line in (made / "ai" / f"{name}.jsonl").read_text().splitlines()]
    write("stream", replies)
    shutil.rmtree(made)


def run(program: Path, group: str, folder: Path, work: Path, seed: int, start: int, count: int) -> tuple[int, Fault | None]:
    """Runs cases until the end or the first fault, and answers how many ended well."""
    shutil.rmtree(work, ignore_errors=True)
    (work / "tmp").mkdir(parents=True)
    command = [str(program), group, str(folder), str(work), str(seed), str(start), str(count)]
    if sys.platform == "darwin":
        command = ["/usr/bin/sandbox-exec", "-p", SANDBOX.replace("WORK", str(work.resolve())), *command]
    env = {"PATH": "/usr/bin:/bin", "HOME": str(work), "TMPDIR": str(work / "tmp"), "LANG": "en_US.UTF-8"}
    process = subprocess.Popen(command, env=env, cwd=work, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    seen: list[str] = []
    beat = [time.monotonic(), float(start)]

    def read() -> None:
        assert process.stderr
        for raw in process.stderr:
            line = raw.decode(errors="replace").rstrip("\n")
            if line.isdigit():
                beat[:] = [time.monotonic(), float(line)]
                seen.clear()
            else:
                seen.append(line)

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    while process.poll() is None:
        time.sleep(0.02)
        if time.monotonic() - beat[0] > LIMIT:
            process.kill()
            process.wait()
            reader.join(5)
            return int(beat[1]) - start, Fault(group, seed, int(beat[1]), f"no end after {LIMIT:.0f} s")
    reader.join(5)
    number = int(beat[1])
    if process.returncode == 0:
        return count, None
    return number - start, Fault(group, seed, number, "\n".join(seen) or f"exit {process.returncode}")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("program", type=Path)
    parser.add_argument("--groups", default=",".join(WEIGHT), help="names with commas between them")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--count", type=int, default=1000, help="cases of a group with weight 1")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--case", help="GROUP:SEED:NUMBER of one case, whose output is shown")
    parser.add_argument("--faults", type=int, default=40, help="a group stops after this many faults")
    parser.add_argument("--corpus", type=Path, help="keep the corpus here and use it again")
    args = parser.parse_args()
    # The machine of a CI job is thrown away after it, like a container.
    if sys.platform != "darwin" and not Path("/.dockerenv").exists() and os.environ.get("CI") != "true":
        parser.error("this system has no sandbox-exec. Run the fuzz program in a Docker container")
    wrong = set(args.groups.split(",")) - set(WEIGHT)
    if wrong:
        parser.error(f"unknown groups {sorted(wrong)}. Use some of {', '.join(WEIGHT)}")
    top = Path(tempfile.mkdtemp(prefix="kiss-fuzz-")).resolve()
    folder = args.corpus or top / "corpus"
    try:
        if not (folder / "stream.txt").exists():
            folder.mkdir(parents=True, exist_ok=True)
            corpus(folder, args.seed)
        program = args.program.resolve()
        if args.case:
            group, seed, number = args.case.split(":")
            _, fault = run(program, group, folder, top / "work", int(seed), int(number), 1)
            print(fault.text if fault else "no fault")
            return 1 if fault else 0

        def whole(job: tuple[str, int, int]) -> tuple[str, int, list[Fault], float]:
            group, start, count = job
            faults: list[Fault] = []
            done, began = 0, time.monotonic()
            while done < count and len(faults) < args.faults:
                good, fault = run(program, group, folder, top / f"work-{group}-{start}", args.seed, start + done, count - done)
                done += good + (1 if fault else 0)
                if fault:
                    faults.append(fault)
            return group, done, faults, time.monotonic() - began

        parts = 4
        jobs = [(g, i * 10**9, max(1, int(args.count * WEIGHT[g] / parts))) for i in range(parts) for g in args.groups.split(",")]
        totals: dict[str, int] = defaultdict(int)
        places: dict[str, list[Fault]] = defaultdict(list)
        with ThreadPoolExecutor(args.jobs) as pool:
            for group, done, faults, seconds in pool.map(whole, jobs):
                totals[group] += done
                print(f"{group}: {done} cases, {len(faults)} faults, {seconds:.0f} s", flush=True)
                for fault in faults:
                    places[fault.place].append(fault)
        for place, faults in sorted(places.items(), key=lambda item: -len(item[1])):
            first = faults[0]
            print(f"\n{len(faults)} x {place}\n  --case {first.group}:{first.seed}:{first.number}")
            print("  " + "\n  ".join(first.text.splitlines()[:12]))
        print(f"\n{sum(totals.values())} cases, {sum(map(len, places.values()))} faults at {len(places)} places")
        return 1 if places else 0
    finally:
        shutil.rmtree(top, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
