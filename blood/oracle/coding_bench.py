#!/usr/bin/env python3
"""Compare the time and the memory of session files between the two oracle programs.

    python3 blood/oracle/coding_bench.py WORK_DIR [ROUNDS]

WORK_DIR is the one of `coding_check.sh`; set CARGO_TARGET_DIR as for that script. The rounds of the
two programs alternate, and the table has the best and the median round of each.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import statistics
import subprocess
import sys
from pathlib import Path

USAGE = {"input": 900, "output": 40, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 940, "cost": {"input": 0.1, "output": 0.2, "cacheRead": 0, "cacheWrite": 0, "total": 0.3}}


def session(path: Path, entries: int, size: int, compact_every: int) -> None:
    """A session with prompts, answers with thinking and a tool call, and tool results."""
    words = "The quick brown fox jumps over the lazy dog.\nfn main() { println!(\"\\t{x}\"); } // é "
    text = (words * (size // len(words) + 1))[:size]
    lines = [{"type": "session", "version": 3, "id": path.stem, "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "/work"}]
    above = None
    for n in range(entries):
        base = {"id": f"{n:08x}", "parentId": above, "timestamp": "2026-01-01T00:00:00.000Z"}
        above = base["id"]
        if compact_every and n % compact_every == compact_every - 1:
            lines.append({"type": "compaction"} | base | {"summary": text, "tokensBefore": 5, "retainedTail": []})
            continue
        match n % 3:
            case 0:
                message = {"role": "user", "content": text, "timestamp": n}
            case 1:
                blocks = [{"type": "thinking", "thinking": text[: size // 4]}, {"type": "text", "text": text}, {"type": "toolCall", "id": f"c{n}", "name": "read", "arguments": {"path": "a.rs", "limit": 5}}]
                message = {"role": "assistant", "content": blocks, "api": "a", "provider": "p", "model": "m", "usage": USAGE, "stopReason": "toolUse", "timestamp": n}
            case _:
                message = {"role": "toolResult", "toolCallId": f"c{n - 1}", "toolName": "read", "content": [{"type": "text", "text": text}], "isError": False, "timestamp": n}
        lines.append({"type": "message"} | base | {"message": message})
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(line, separators=(",", ":"), ensure_ascii=False) + "\n" for line in lines))


def main() -> None:
    work = Path(sys.argv[1]).resolve()
    rounds = int(sys.argv[2]) if len(sys.argv) > 2 else 5
    target = Path(os.environ.get("CARGO_TARGET_DIR", Path(__file__).parent / "rust-coding/target"))
    programs = {"rust": target / "release/coding-oracle", "blood": work / "coding-cases"}
    data = work / "bench"
    shutil.rmtree(data, ignore_errors=True)
    session(data / "long/--work--/long.jsonl", 12_000, 2_000, 400)
    session(data / "flat/--work--/flat.jsonl", 3_000, 2_000, 0)
    for n in range(1000):
        session(data / f"many/--work--/s{n:04}.jsonl", 6, 1_000, 0)
    session(data / "many/--work--/large.jsonl", 5_000, 2_000, 0)
    runs = [("open", data / "long/--work--/long.jsonl"), ("page", data / "long/--work--/long.jsonl"), ("open", data / "flat/--work--/flat.jsonl"), ("list", data / "many"), ("append", data / "append"), ("hold", data / "long/--work--/long.jsonl"), ("hold", data / "flat/--work--/flat.jsonl")]
    for what, path in runs:
        times: dict[str, list[float]] = {name: [] for name in programs}
        memory: dict[str, list[float]] = {name: [] for name in programs}
        for _ in range(rounds):
            for name, program in programs.items():
                shutil.rmtree(data / "append", ignore_errors=True)
                (data / "append").mkdir(parents=True)
                done = subprocess.run(["/usr/bin/time", "-l", program, "bench", what, path], capture_output=True, text=True, check=True, env={"HOME": str(work / "home"), "PATH": "/usr/bin:/bin"})
                times[name].append(float(re.findall(r"([\d.]+) ms", done.stdout)[-1]))
                memory[name].append(int(re.findall(r"(\d+)\s+peak memory footprint", done.stderr)[0]) / 2**20)
        cells = [f"{name}: {min(times[name]):9.2f} / {statistics.median(times[name]):9.2f} ms, peak {min(memory[name]):7.1f} MiB" for name in programs]
        print(f"{what:7} {path.name:13} {'   '.join(cells)}", flush=True)


if __name__ == "__main__":
    main()
