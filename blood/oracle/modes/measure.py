#!/usr/bin/env python3
"""Measure one short `-p` run of two builds of kiss.

    python3 blood/oracle/modes/measure.py RUST_KISS BLOOD_KISS [RUNS]

The builds take turns, so a busy machine slows both. Each run has its own home directory, and its
provider is a server on the loopback interface that answers at once. Prints the median and the best
wall time, the median processor time and the median of the largest memory.
"""

from __future__ import annotations

import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from harness import Provider, catalog, text  # noqa: E402


def measure(program: str, root: Path) -> tuple[float, float, float]:
    """Milliseconds of wall time and of processor time, and megabytes."""
    for name in ("work", "home", "tmp"):
        (root / name).mkdir(parents=True)
    provider = Provider([text("hel", "lo")])
    (root / "models.json").write_text(catalog(provider.port, {}))
    env = {"HOME": str(root / "home"), "PATH": "/usr/bin:/bin", "TMPDIR": str(root / "tmp"), "KISS_MODELS_FILE": str(root / "models.json")}
    started = time.perf_counter()
    process = subprocess.Popen([program, "--model", "mock/mock-1", "-p", "say hi"], cwd=root / "work", env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    _, status, usage = os.wait4(process.pid, 0)
    wall = time.perf_counter() - started
    process.returncode = os.waitstatus_to_exitcode(status)
    provider.close()
    shutil.rmtree(root)
    if process.returncode:
        sys.exit(f"{program} ended with exit code {process.returncode}; run it by hand with --model and a catalog to see why")
    # Linux counts the memory in kilobytes, macOS in bytes.
    unit = 1e6 if sys.platform == "darwin" else 1e3
    return wall * 1000, (usage.ru_utime + usage.ru_stime) * 1000, usage.ru_maxrss / unit


def main() -> None:
    programs = {"rust": str(Path(sys.argv[1]).resolve()), "blood": str(Path(sys.argv[2]).resolve())}
    runs = int(sys.argv[3]) if len(sys.argv) > 3 else 20
    results: dict[str, list[tuple[float, float, float]]] = {name: [] for name in programs}
    work = Path(tempfile.mkdtemp(prefix="kiss-measure-")).resolve()
    try:
        for _ in range(runs):
            for name, program in programs.items():
                results[name].append(measure(program, work / "run"))
    finally:
        shutil.rmtree(work, ignore_errors=True)
    for name, rows in results.items():
        wall, cpu, memory = zip(*rows)
        print(f"{name:5} wall {statistics.median(wall):6.1f} ms (best {min(wall):6.1f})  cpu {statistics.median(cpu):6.1f} ms  memory {statistics.median(memory):6.1f} MB")


if __name__ == "__main__":
    main()
