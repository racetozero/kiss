"""Check that the terminal comes back however a program that uses `tui.Terminal` ends.

Usage, from blood/: blood build oracle.terminal.main -o build/terminal && python3 oracle/tui_terminal.py build/terminal
"""

import fcntl
import os
import pty
import select
import signal
import struct
import sys
import termios
import time

ENTER: bytes = b"\x1b[?2004h\x1b[?1004h\x1b[>3u\x1b[1 q\x1b[?25l\x1b]0;\xf0\x9f\x92\x8b kiss\x07\x1b]9;4;0;0\x1b\\"
RESTORE: bytes = (
    b"\x1b]7501;state=clear\x1b\\\x1b]9;4;0;0\x1b\\\x1b]0;\x07\x1b[?2004l\x1b[?1004l\x1b[<1u\x1b[0 q\x1b[?25h\x1b[0m\r\n"
)
# Cooked mode is back before a crash writes the sequence, so the line discipline adds a carriage return.
RESTORE_COOKED: bytes = RESTORE.replace(b"\r\n", b"\r\r\n")
CRASHED: bytes = b"\x1b]7501;state=error:app=kiss\x1b\\"
FIRST: bytes = b"\x1b[?2026h\r\x1b[2Ksize 80 30\x1b[0m\r\n\x1b[2Kprompt \x1b[0m\x1b[?2026l\x1b[8G\x1b[1 q\x1b[?25h"
SECOND: bytes = b"\x1b[?2026h\r\x1b[2Kkey alt+left\x1b[0m\x1b[?2026l\x1b[?25l"


def read_until(master: int, wanted: bytes, seen: bytes, seconds: float) -> bytes:
    end: float = time.monotonic() + seconds
    while wanted not in seen and time.monotonic() < end:
        if select.select([master], [], [], 0.05)[0]:
            try:
                chunk: bytes = os.read(master, 65536)
            except OSError:
                break
            if not chunk:
                break
            seen += chunk
    return seen


def run(program: str, how: str, send: int | None) -> tuple[bytes, bool, bool, int]:
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 80, 0, 0))
    before: list = termios.tcgetattr(slave)
    report, answer = os.pipe()
    keeper: int = os.fork()
    if keeper == 0:
        # A session leader outlives the program, or macOS takes the terminal away before it is read.
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
        for fd in range(3):
            os.dup2(slave, fd)
        os.environ.pop("TERM_PROGRAM", None)
        pid: int = os.fork()
        if pid == 0:
            os.execv(program, [program, how])
        os.write(answer, f"{pid}\n".encode())
        status: int = os.waitpid(pid, 0)[1]
        os.write(answer, repr((status, termios.tcgetattr(0))).encode())
        time.sleep(5)
        os._exit(0)
    pid = int(os.read(report, 100))
    seen: bytes = read_until(master, FIRST, b"", 5)
    raw: bool = not termios.tcgetattr(slave)[3] & (termios.ICANON | termios.ECHO | termios.ISIG)
    os.write(master, b"\x1b[1;3D")
    seen = read_until(master, SECOND, seen, 5)
    if send is not None:
        os.kill(pid, send)
    seen = read_until(master, b"\0never", seen, 1)
    status, after = eval(os.read(report, 4096))
    os.kill(keeper, signal.SIGKILL)
    os.waitpid(keeper, 0)
    os.close(master)
    os.close(slave)
    # The kernel sets PENDIN by itself when a program leaves raw mode.
    after[3] &= ~termios.PENDIN
    before[3] &= ~termios.PENDIN
    return seen, raw, before == after, status


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit("give the program, for example: python3 oracle/tui_terminal.py build/terminal")
    failed: bool = False
    for how, send, tail in [
        ("exit", None, RESTORE),
        ("trap", None, RESTORE_COOKED + CRASHED),
        ("wait", signal.SIGTERM, RESTORE_COOKED + CRASHED),
        ("wait", signal.SIGHUP, RESTORE_COOKED + CRASHED),
    ]:
        seen, raw, same, status = run(sys.argv[1], how, send)
        # The Blood runtime prints the first line of a trap before it restores the terminal.
        start: bytes = ENTER + FIRST + SECOND
        good: bool = raw and same and seen.startswith(start) and seen.count(tail) == 1 and seen.count(b"\x1b[?2004l") == 1
        failed |= not good
        name: str = how if send is None else f"{how} {send.name}"
        print(f"{name}: {'ok' if good else f'FAILED raw={raw} cooked={same} {seen!r}'} (wait status {status})")
    sys.exit(failed)


if __name__ == "__main__":
    main()
