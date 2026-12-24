#!/usr/bin/env python3
"""Measure the interactive mode of kiss builds: the start, typing, streaming, idling and memory.

    python3 blood/oracle/interactive/speed.py KISS... [--runs N]

Every program runs in the same closed-off setup as the cases of `run.py`. The times are medians, and
the programs take turns, so that other work on the machine disturbs them alike. macOS only.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import shutil
import statistics
import sys
import tempfile
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from cases import END, MARKDOWN  # noqa: E402
from driver import Case, Provider, Session, Steps  # noqa: E402
from harness import USAGE, catalog, frame  # noqa: E402

LIBC = ctypes.CDLL("/usr/lib/libSystem.dylib")


class Usage(ctypes.Structure):
    """`struct rusage_info_v2`"""

    _fields_ = [("id", ctypes.c_uint8 * 16)] + [
        (name, ctypes.c_uint64)
        for name in ("user", "system", "idle_wakeups", "wakeups", "pageins", "wired", "resident", "footprint", "start", "exit", "c1", "c2", "c3", "c4", "c5", "c6", "read", "written")
    ]


class Timebase(ctypes.Structure):
    _fields_ = [("numerator", ctypes.c_uint32), ("denominator", ctypes.c_uint32)]


TIMEBASE = Timebase()
LIBC.mach_timebase_info(ctypes.byref(TIMEBASE))


def usage(pid: int) -> tuple[float, int, float]:
    """The processor time in milliseconds, the wakeups, and the memory in MiB."""
    u = Usage()
    if LIBC.proc_pid_rusage(pid, 2, ctypes.byref(u)) != 0:
        return 0.0, 0, 0.0
    return (u.user + u.system) * TIMEBASE.numerator / TIMEBASE.denominator / 1e6, u.wakeups + u.idle_wakeups, u.footprint / 2**20


def wait_for(s: Session, wanted: bytes, limit: float = 10.0) -> float:
    """Reads until the output of the program has `wanted`, and answers when."""
    at = max(0, len(s.raw) - len(wanted))
    end = time.perf_counter() + limit
    while wanted not in s.raw[at:]:
        if time.perf_counter() > end:
            raise RuntimeError(f"the program never wrote {wanted!r}")
        s.read(0.01)
    return time.perf_counter()


def long_history(root: Path, messages: int) -> Path:
    """A session file with many answers, as a long day of work leaves it."""
    path = root / "long.jsonl"
    lines: list[dict[str, object]] = [{"type": "session", "version": 3, "id": str(uuid.uuid4()), "timestamp": "2026-01-01T00:00:00.000Z", "cwd": str(root / "work")}]
    parent: str | None = None
    for i in range(messages):
        entry = f"{i:08x}"
        content = f"{i} " + MARKDOWN
        message: dict[str, object] = {"role": "user", "content": content, "timestamp": 1}
        if i % 2:
            usage_ = {"input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}}
            message = {"role": "assistant", "content": [{"type": "text", "text": content}], "api": "openai-completions", "provider": "mock", "model": "mock-1", "usage": usage_, "stopReason": "stop", "timestamp": 1}
        lines.append({"type": "message", "id": entry, "parentId": parent, "timestamp": "2026-01-01T00:00:00.000Z", "message": message})
        parent = entry
    path.write_text("".join(json.dumps(line) + "\n" for line in lines))
    return path


def measure(program: Path, history: int) -> dict[str, float]:
    root = Path(tempfile.mkdtemp(prefix="ks-", dir="/tmp")).resolve()
    for folder in ("work", "home", "tmp"):
        (root / folder).mkdir()
    # An answer of about 60 KiB in small pieces, as fast as a quick model sends them.
    long_text = MARKDOWN * 40
    pieces = [frame({"content": long_text[i:i + 24]}) for i in range(0, len(long_text), 24)]
    provider = Provider([Steps("", pieces=[*pieces, frame({}, "stop", USAGE) + END], pause=0.002)])
    (root / "models.json").write_text(catalog(provider.port, {}))
    args = ["--model", "mock/mock-1"]
    if history:
        args += ["--session", str(long_history(root, history))]
    out: dict[str, float] = {}
    started = time.perf_counter()
    s = Session(program, Case("speed", lambda _: None, args=args, size=(160, 40)), root, provider)
    try:
        out["first frame ms"] = (wait_for(s, b"Loading the session.") - started) * 1000
        # The placeholder of the editor is at the end of the first frame that has the conversation.
        out["session shown ms"] = (wait_for(s, b"/ commands, $ skills", 60) - started) * 1000
        s.settle(0.3)
        delays: list[float] = []
        for char in "typed":
            at = time.perf_counter()
            s.write(char.encode())
            delays.append((wait_for(s, char.encode()) - at) * 1000)
            s.settle(0.05)
        out["typing ms"] = statistics.median(delays)
        out["start cpu ms"], _, out["start MiB"] = usage(s.pid)

        cpu, wakeups, _ = usage(s.pid)
        s.settle(3.0, 3.0)
        after, more, _ = usage(s.pid)
        out["idle cpu ms/s"], out["idle wakeups/s"] = (after - cpu) / 3, (more - wakeups) / 3

        if not history:
            size, cpu = len(s.raw), usage(s.pid)[0]
            s.write(b"\r")
            wait_for(s, b"\x1b]7501;state=done", 60)
            out["stream cpu ms"] = usage(s.pid)[0] - cpu
            out["stream KiB written"] = (len(s.raw) - size) / 1024
            out["after stream MiB"] = usage(s.pid)[2]
    finally:
        s.close()
        provider.close()
        shutil.rmtree(root, ignore_errors=True)
    return out


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("programs", type=Path, nargs="+")
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    for title, history in (("a new session", 0), ("a session with 2,000 messages", 2000)):
        results: list[list[dict[str, float]]] = [[] for _ in args.programs]
        for _ in range(args.runs):
            for i, program in enumerate(args.programs):
                results[i].append(measure(program.resolve(), history))
        print(title)
        for key in results[0][0]:
            print(f"  {key:20}" + "".join(f"{statistics.median(r[key] for r in result):12.2f}" for result in results))


if __name__ == "__main__":
    main()
