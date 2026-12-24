"""Runs both binaries on terminals of several sizes, on pipes and with the color variables, and
compares streams, bytes and exit codes. Every line here ends in a help screen, the version or an
error, so kiss never starts a session. HOME is an empty temporary directory.

Usage: terminal.py KISS_BINARY BLOOD_BINARY
"""

import fcntl
import os
import pty
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios

LINES = """--help | -h | --version | -V | --verison | mcp | mcp --help | mcp add --help | mcp add -h
provider | provider add --help | login --help | login -h | auth --help | logout --help
cache-usage --help | doctor --sumary | mcp ad | mcp add n --scope usr | mcp add n --url u -- c
--provider x | login --browser --device-auth | login --base-url u --browser --entra-id
provider add x | provider add x --base-url u --model m --api z | --model | -z | -pz | --resume=x
login --timeout | mcp add n --timeout-ms x | --modle x hi | hi -q | mcp -- list | auth a b c
auth login --nope | auth logout --help | auth login --help | mcp help | help --nope""".replace("\n", " | ").split(" | ")

SIZES = [(80, 24), (40, 10), (132, 50), (10, 5), (300, 60), (0, 0)]
ENVIRONMENTS: list[dict[str, str]] = [
    {},
    {"TERM": "xterm-256color"},
    {"TERM": "dumb"},
    {"TERM": "dumb", "CI": ""},
    {"TERM": "xterm", "NO_COLOR": "1"},
    {"TERM": "xterm", "NO_COLOR": ""},
    {"TERM": "xterm", "CLICOLOR": "0"},
    {"TERM": "dumb", "CLICOLOR": "1"},
    {"CLICOLOR_FORCE": "1", "COLUMNS": "60"},
    {"COLUMNS": "35"},
    {"COLUMNS": "x"},
]


def on_terminal(argv: list[str], env: dict[str, str], size: tuple[int, int], which: str) -> tuple[bytes, bytes, int]:
    """Runs with the streams named in `which` (`o`, `e`, `i`) on a terminal and the others on pipes."""
    master, slave = pty.openpty()
    mode = termios.tcgetattr(slave)
    mode[1] &= ~termios.OPOST
    termios.tcsetattr(slave, termios.TCSANOW, mode)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", size[1], size[0], 0, 0))
    child = subprocess.Popen(
        argv,
        env=env,
        executable=argv[0],
        stdin=slave if "i" in which else subprocess.DEVNULL,
        stdout=slave if "o" in which else subprocess.PIPE,
        stderr=slave if "e" in which else subprocess.PIPE,
    )
    # The slave side stays open here: macOS drops unread output when its last holder closes it.
    received = {"terminal": b"", "pipe": b""}
    sources = {master: "terminal", **{pipe.fileno(): "pipe" for pipe in (child.stdout, child.stderr) if pipe}}
    waited = 0
    while True:
        ended = child.poll() is not None
        ready, _, _ = select.select(list(sources), [], [], 0 if ended else 0.005)
        for source in ready:
            data = os.read(source, 65536)
            received[sources[source]] += data
            if not data:
                del sources[source]
        if ended and not ready:
            break
        waited += not ready
        if waited > 4000:
            child.kill()
            raise SystemExit(f"{argv} did not end")
    os.close(slave)
    os.close(master)
    return received["terminal"], received["pipe"], child.returncode


def main() -> None:
    home = tempfile.mkdtemp()
    # Usage lines show the program's name, so both binaries need the same one.
    paths: list[str] = []
    for index, binary in enumerate(sys.argv[1:3]):
        os.mkdir(f"{home}/{index}")
        os.symlink(os.path.abspath(binary), f"{home}/{index}/kiss")
        paths.append(f"{home}/{index}/kiss")
    count = failed = 0
    try:
        for line in LINES:
            for extra in ENVIRONMENTS:
                env = {"HOME": home, "PATH": "/usr/bin:/bin", "KISS_CODING_AGENT_DIR": f"{home}/kiss", **extra}
                runs = [("", (80, 24))]
                runs += [("oei", size) for size in SIZES] if extra.get("TERM") == "xterm-256color" else [("oei", (70, 20))]
                runs += [("o", (50, 20)), ("e", (50, 20)), ("i", (50, 20))]
                for which, size in runs:
                    answers = [on_terminal([path, *line.split()], env, size, which) for path in paths]
                    count += 1
                    if answers[0] != answers[1]:
                        failed += 1
                        if failed <= 5:
                            print(f"DIFFERENT: kiss {line} env={extra} terminal={which} size={size}\n  rust  {answers[0]}\n  blood {answers[1]}")
    finally:
        shutil.rmtree(home)
    print(f"binary cases: {count}\n{failed} differences")
    raise SystemExit(1 if failed else 0)


main()
