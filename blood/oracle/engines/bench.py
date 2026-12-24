"""Times grep and find in the Blood and Rust engine programs on the same trees.

    uv run python oracle/engines/bench.py WORK_DIR TREE...

WORK_DIR is the one that compare.sh filled. Each request runs `ROUNDS` times in one process, and the
two programs take turns. The start of the process is measured with an empty input and taken off.
"""

import json
import statistics
import subprocess
import sys
import time

ROUNDS: int = 10
TURNS: int = 5
CASES: list[tuple[str, str, dict[str, object]]] = [
    ("grep literal, all", "grep", {"pattern": "needle", "literal": True, "limit": 1_000_000}),
    ("grep literal, rare", "grep", {"pattern": "zzzyzzy_absent"}),
    ("grep literal, 100", "grep", {"pattern": "return"}),
    ("grep ignore case", "grep", {"pattern": "zzzyzzy_absent", "ignoreCase": True}),
    ("grep regex, rare", "grep", {"pattern": r"\bzz[a-f]+_\w{12}\("}),
    ("grep line end", "grep", {"pattern": r"zzzq.*;$"}),
    ("grep in *.rs", "grep", {"pattern": r"fn \w+_absent\(", "glob": "*.rs"}),
    ("find *.rs", "find", {"pattern": "*.rs", "limit": 1_000_000}),
    ("find src/**/m*", "find", {"pattern": "**/src/**/m*"}),
]


def seconds(program: str, lines: str) -> float:
    started: float = time.perf_counter()
    subprocess.run([program], input=lines.encode(), stdout=subprocess.DEVNULL, check=True)
    return time.perf_counter() - started


def main() -> None:
    work: str = sys.argv[1]
    programs: dict[str, str] = {
        "rust": f"{work}/target/release/engines-oracle",
        "blood": f"{work}/engines",
    }
    print(f"{'milliseconds for each call':40} {'rust':>9} {'blood':>9} {'ratio':>7}")
    for tree in sys.argv[2:]:
        print(tree)
        for name, tool, args in CASES:
            request: str = json.dumps({"op": "tool", "tool": tool, "cwd": tree, "args": args}) + "\n"
            taken: dict[str, list[float]] = {"rust": [], "blood": []}
            for _ in range(TURNS):
                for who, program in programs.items():
                    empty: float = seconds(program, "")
                    taken[who].append((seconds(program, request * ROUNDS) - empty) / ROUNDS * 1000)
            rust: float = statistics.median(taken["rust"])
            blood: float = statistics.median(taken["blood"])
            print(f"  {name:38} {rust:9.2f} {blood:9.2f} {blood / rust:7.2f}")


main()
