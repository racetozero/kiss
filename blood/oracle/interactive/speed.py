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
import socket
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


def wait_for(s: Session, wanted: bytes, limit: float = 10.0, at: int = 0) -> float:
    """Reads until the output of the program from `at` on has `wanted`, and answers when."""
    end = time.perf_counter() + limit
    while s.raw.find(wanted, at) < 0:
        if time.perf_counter() > end:
            raise RuntimeError(f"the program never wrote {wanted!r}")
        # What was searched needs no second look, but for a start of the text at its end.
        at = max(at, len(s.raw) - len(wanted))
        s.read(0.01)
    return time.perf_counter()


def echo_time(s: Session, data: bytes, wanted: bytes) -> float:
    """The milliseconds from an input to its place on the screen."""
    size, started = len(s.raw), time.perf_counter()
    s.write(data)
    return (wait_for(s, wanted, at=size) - started) * 1000


def measure_stalled(program: Path) -> dict[str, float]:
    """The check of `scripts/check_interactive_latency.py`, with a home of its own: the start, a key
    and a paste while the model list of Cursor never comes."""
    root = Path(tempfile.mkdtemp(prefix="ks-", dir="/tmp")).resolve()
    for folder in ("work", "home", "tmp"):
        (root / folder).mkdir()
    out: dict[str, float] = {}
    with socket.create_server(("127.0.0.1", 0)) as server:
        env = {
            "CURSOR_ACCESS_TOKEN": "local-test-token", "KISS_CURSOR_URL": f"http://127.0.0.1:{server.getsockname()[1]}", "KISS_CURSOR_TRANSPORT": "http1",
            "KISS_MODELS_FILE": str(root / "none.json"),
        }
        case = Case("stalled", lambda _: None, args=["--no-session", "--no-approve", "--provider", "cursor", "--model", "cursor/auto"], env=env, size=(160, 40))
        provider = Provider([])
        started = time.perf_counter()
        s = Session(program, case, root, provider)
        try:
            out["first frame ms"] = (wait_for(s, b"Loading the session.") - started) * 1000
            server.settimeout(5)
            connection, _ = server.accept()
            with connection:
                out["typing ms"] = echo_time(s, b"latency-probe", b"latency-probe")
                out["paste of 16 KiB ms"] = echo_time(s, b"\x1b[200~" + b"p" * 16_384 + b"paste-end\x1b[201~", b"Pasted text #1 16393 chars")
                out["quit ms"] = (time.perf_counter() - started) * 1000
                s.write(b"\x03")
                s.finish()
                out["quit ms"] = (time.perf_counter() - started) * 1000 - out["quit ms"]
        finally:
            s.close()
            provider.close()
            shutil.rmtree(root, ignore_errors=True)
    return out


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
    s.paints = False
    try:
        out["first frame ms"] = (wait_for(s, b"Loading the session.") - started) * 1000
        # The placeholder of the editor is at the end of the first frame that has the conversation.
        out["session shown ms"] = (wait_for(s, b"/ commands, $ skills", 60) - started) * 1000
        s.settle(0.3)
        delays: list[float] = []
        for char in "typed":
            delays.append(echo_time(s, char.encode(), char.encode()))
            s.settle(0.05)
        out["typing ms"] = statistics.median(delays)
        out["start cpu ms"], _, out["start MiB"] = usage(s.pid)

        time.sleep(1)
        cpu, wakeups, _ = usage(s.pid)
        time.sleep(5)
        after, more, _ = usage(s.pid)
        out["idle cpu ms/s"], out["idle wakeups/s"] = (after - cpu) / 5, (more - wakeups) / 5

        if not history:
            size, cpu = len(s.raw), usage(s.pid)[0]
            s.write(b"\r")
            wait_for(s, b"\x1b]7501;state=done", 60, size)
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
    parts = {
        "while the model list never comes": measure_stalled,
        "a new session": lambda program: measure(program, 0),
        "a session with 2,000 messages": lambda program: measure(program, 2000),
    }
    for title, part in parts.items():
        results: list[list[dict[str, float]]] = [[] for _ in args.programs]
        for _ in range(args.runs):
            for i, program in enumerate(args.programs):
                results[i].append(part(program.resolve()))
        print(title)
        for key in results[0][0]:
            print(f"  {key:20}" + "".join(f"{statistics.median(r[key] for r in result):12.2f}" for result in results))


if __name__ == "__main__":
    main()
