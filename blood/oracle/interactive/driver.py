"""Runs kiss in a terminal of its own, types a script into it, and keeps pictures of the screen.

The program never reaches anything of the user: its home, its working directory and its temporary
files are in a new directory, the provider is a scripted server on the loopback interface, and a
sandbox refuses every other network address, the pasteboard, the keychain tool, `osascript` and
`open`. Linux has no such sandbox, so there the driver runs only in a container.
"""

from __future__ import annotations

import errno
import fcntl
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent.parent / "modes"))

from harness import Reply, catalog, text  # noqa: E402

from screen import Screen  # noqa: E402

LIMIT = 10.0
TITLE_PROMPT = "Write a one-line title for this task"
SPINNER = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
SANDBOX = """(version 1)(allow default)
(deny process-exec (literal "/usr/bin/security") (literal "/usr/bin/osascript") (literal "/usr/bin/open"))
(deny mach-lookup (global-name "com.apple.pasteboard.1"))
(deny network-outbound (remote ip))
(allow network-outbound (remote ip "localhost:*"))
(deny file-write* (subpath "HOME/.kiss"))
"""

KEYS: dict[str, bytes] = {
    "enter": b"\r", "escape": b"\x1b", "tab": b"\t", "shift+tab": b"\x1b[Z", "backspace": b"\x7f", "delete": b"\x1b[3~",
    "up": b"\x1b[A", "down": b"\x1b[B", "right": b"\x1b[C", "left": b"\x1b[D", "home": b"\x1b[H", "end": b"\x1b[F",
    "pageup": b"\x1b[5~", "pagedown": b"\x1b[6~", "ctrl+enter": b"\x1b[13;5u", "shift+enter": b"\x1b[13;2u", "alt+enter": b"\x1b\r",
    "ctrl+left": b"\x1b[1;5D", "ctrl+right": b"\x1b[1;5C", "alt+left": b"\x1b[1;3D", "alt+right": b"\x1b[1;3C", "alt+up": b"\x1b[1;3A",
    "space": b" ", "ctrl+shift+p": b"\x1b[112;6u",
}


def key_bytes(name: str) -> bytes:
    if name in KEYS:
        return KEYS[name]
    if len(name) == 1:
        return name.encode()
    if name.startswith("ctrl+") and len(name) == 6:
        return bytes([ord(name[5]) & 31])
    if name.startswith("alt+") and len(name) == 5:
        return b"\x1b" + name[4].encode()
    raise ValueError(f"{name!r} is no key. Use one of {sorted(KEYS)}, ctrl+LETTER or alt+LETTER")


@dataclass
class Steps(Reply):
    """An answer in pieces. The script lets each piece after the first go with `Session.go`, unless
    they come by themselves with a `pause` between them."""

    pieces: list[str] = field(default_factory=list)
    pause: float | None = None


class Provider:
    """The model of a case. The request for a title comes at any time, so it has an answer of its own,
    which comes after a quick answer to the prompt: the order of the two is part of the session."""

    def __init__(self, replies: list[Reply]) -> None:
        self.replies = replies
        self.requests: list[str] = []
        self.titles: list[str] = []
        self.lock = threading.Lock()
        self.gate = threading.Semaphore(0)
        self.stopped = threading.Event()
        provider = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self) -> None:  # noqa: N802
                body = self.rfile.read(int(self.headers.get("content-length", "0"))).decode()
                with provider.lock:
                    is_title = TITLE_PROMPT in body
                    reply = text("Say hello") if is_title else provider.replies[min(len(provider.requests), len(provider.replies) - 1)]
                    (provider.titles if is_title else provider.requests).append(body)
                provider.stopped.wait(0.3 if is_title else reply.delay)
                try:
                    self.send_response(reply.status)
                    self.send_header("content-type", "text/event-stream" if reply.status == 200 else "application/json")
                    self.send_header("connection", "close")
                    for name, value in reply.headers.items():
                        self.send_header(name, value)
                    self.end_headers()
                    self.wfile.write(reply.body.encode())
                    for i, piece in enumerate(reply.pieces if isinstance(reply, Steps) else []):
                        if reply.pause is not None:
                            time.sleep(reply.pause)
                        elif i > 0:
                            provider.gate.acquire(timeout=60)
                        self.wfile.write(piece.encode())
                        self.wfile.flush()
                    self.wfile.flush()
                    if reply.hangs:
                        provider.stopped.wait(LIMIT)
                except OSError:
                    pass
                self.close_connection = True

            def do_GET(self) -> None:  # noqa: N802
                self.send_error(404)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port: int = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, args=(0.05,), daemon=True).start()

    def close(self) -> None:
        self.stopped.set()
        self.gate.release(100)
        self.server.shutdown()
        self.server.server_close()


@dataclass
class Case:
    name: str
    script: Callable[["Session"], None]
    args: list[str] = field(default_factory=lambda: ["--model", "mock/mock-1"])
    replies: list[Reply] = field(default_factory=lambda: [text("hello")])
    # Files by their path below the root. The working directory is `work`, the home `home`.
    files: dict[str, str | bytes] = field(default_factory=dict)
    env: dict[str, str] = field(default_factory=dict)
    size: tuple[int, int] = (100, 30)
    # Whether the case also runs in other sizes and with the light theme.
    varies: bool = False
    # More members of the first model in the catalog.
    model: dict[str, object] = field(default_factory=dict)
    # Files below the root that must also be equal afterwards.
    keeps: list[str] = field(default_factory=list)


class Session:
    """A running program with its screen."""

    def __init__(self, program: Path, case: Case, root: Path, provider: Provider) -> None:
        self.root = root
        self.provider = provider
        self.screen = Screen(*case.size)
        self.pictures: list[tuple[str, list[str]]] = []
        self.failures: list[str] = []
        self.status: int | None = None
        self.raw = bytearray()
        self.pending = b""
        # A measurement needs no screen.
        self.paints = True
        self.started = time.monotonic()
        env = {
            "HOME": str(root / "home"), "PATH": "/usr/bin:/bin", "TMPDIR": str(root / "tmp"), "KISS_MODELS_FILE": str(root / "models.json"),
            "TERM": "xterm-256color", "COLORTERM": "truecolor", "LANG": "en_US.UTF-8", "SHELL": "/bin/sh",
            **{name: value.replace("$ROOT", str(root)) for name, value in case.env.items()},
        }
        args = [arg.replace("$ROOT", str(root)) for arg in case.args]
        command = [str(program), *args]
        if sys.platform == "darwin":
            command = ["/usr/bin/sandbox-exec", "-p", SANDBOX.replace("HOME", str(Path.home())), *command]
        elif not Path("/.dockerenv").exists() and os.environ.get("CI") != "true":
            raise SystemExit("this system has no sandbox-exec. Run the oracle in a Docker container without a network")
        self.pid, self.master = pty.fork()
        if self.pid == 0:
            try:
                fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", case.size[1], case.size[0], 0, 0))
                os.chdir(root / "work")
                os.execve(command[0], command, env)
            finally:
                os._exit(127)
        self.resize(*case.size)

    def resize(self, width: int, height: int) -> None:
        fcntl.ioctl(self.master, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))
        self.screen.resize(width, height)

    def read(self, seconds: float) -> bool:
        """Takes what the program wrote within `seconds`. Answers whether there was something."""
        if not select.select([self.master], [], [], max(0.0, seconds))[0]:
            return False
        try:
            data = os.read(self.master, 65536)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            data = b""
        if not data:
            if self.status is None:
                self.status = os.waitpid(self.pid, 0)[1]
            return False
        self.raw += data
        if not self.paints:
            return True
        self.pending += data
        # A character can be cut at the end of a read.
        decoded = self.pending.decode(errors="ignore")
        keep = len(self.pending) - len(decoded.encode()) if len(self.pending) - len(decoded.encode()) < 4 else 0
        self.pending = self.pending[len(self.pending) - keep:] if keep else b""
        self.screen.feed(decoded)
        return True

    def settle(self, quiet: float = 0.15, limit: float = LIMIT) -> None:
        """Waits until the program has written nothing for a while. A program that works turns its
        spinner without a rest, so then this waits only a moment."""
        started = time.monotonic()
        while time.monotonic() < started + limit and self.status is None:
            if not self.read(quiet):
                return
            # The kernel hands a frame over in parts, so a picture may only be taken between two of them.
            in_frame = self.raw.rfind(b"\x1b[?2026h") > self.raw.rfind(b"\x1b[?2026l")
            if time.monotonic() > started + 0.4 and not in_frame and any(c in SPINNER for c in self.screen.title):
                return

    def until(self, wanted: str | Callable[[str], bool], limit: float = LIMIT) -> None:
        """Waits until the screen has a text."""
        end = time.monotonic() + limit
        while not (wanted in self.screen.text() if isinstance(wanted, str) else wanted(self.screen.text())):
            if time.monotonic() > end or self.status is not None:
                self.failures.append(f"the screen never showed {wanted!r}")
                return
            self.read(0.02)

    def without(self, text: str, limit: float = LIMIT) -> None:
        self.until(lambda screen: text not in screen, limit)

    def ready(self) -> None:
        """Waits until the session is there, which is when the program reports its status."""
        end = time.monotonic() + LIMIT
        while b"\x1b]7501;state=" not in self.raw and self.status is None:
            if time.monotonic() > end:
                self.failures.append("the session never started")
                break
            self.read(0.02)
        self.settle()

    def write(self, data: bytes) -> None:
        """Gives the program input, a part at a time, because a terminal holds little."""
        rest = memoryview(data)
        while rest:
            try:
                rest = rest[os.write(self.master, rest[:1024]):]
            except OSError:
                # The program has ended.
                self.read(0.1)
                return
            self.read(0)

    def type(self, text: str) -> None:
        self.write(text.encode())
        self.settle()

    def key(self, *names: str) -> None:
        for name in names:
            self.write(key_bytes(name))
            # An Escape that the program reads together with the next key means Alt and that key. On a
            # machine that stalls, a short silence does not show that it was read.
            self.settle(0.8 if name == "escape" else 0.15)

    def paste(self, text: str) -> None:
        self.write(b"\x1b[200~" + text.encode() + b"\x1b[201~")
        self.settle()

    def enter(self, text: str) -> None:
        """Types a line and sends it."""
        self.type(text)
        self.key("enter")

    def snap(self, name: str = "", busy: bool = False) -> None:
        """Keeps a picture, of a program that rests, or with `busy` of one that works."""
        if not busy:
            end = time.monotonic() + LIMIT
            while any(c in SPINNER for c in self.screen.title) and time.monotonic() < end:
                self.read(0.05)
        self.settle()
        self.pictures.append((name or f"picture {len(self.pictures) + 1}", self.screen.picture()))

    def go(self) -> None:
        """Lets the next piece of an answer out."""
        self.provider.gate.release()

    def quit(self) -> None:
        """Closes what is open, drops the draft and leaves."""
        self.key("escape", "ctrl+c")
        self.write(b"\x04")
        self.finish()

    def finish(self) -> None:
        """Waits for the end, and keeps what the program says after it gave the terminal back."""
        end = time.monotonic() + 5
        while self.status is None and time.monotonic() < end:
            self.read(0.1)
        if self.status is None:
            self.failures.append("the program did not end")
        self.pictures.append(("goodbye", self.raw.decode(errors="replace").rpartition("\x1b[?2004l")[2].split("\n")))

    def close(self) -> None:
        if self.status is None:
            os.kill(self.pid, signal.SIGKILL)
        # macOS keeps a process that ends until somebody reads what it wrote or closes the terminal.
        os.close(self.master)
        if self.status is None:
            os.waitpid(self.pid, 0)


@dataclass
class Outcome:
    pictures: list[tuple[str, list[str]]]
    port: int


def run_case(case: Case, program: Path, root: Path) -> Outcome:
    for folder in ("work", "home", "tmp"):
        (root / folder).mkdir()
    for name, content in case.files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content if isinstance(content, bytes) else content.replace("$ROOT", str(root)).encode())
        if name.startswith("bin/"):
            path.chmod(0o755)
    provider = Provider(case.replies)
    (root / "models.json").write_text(catalog(provider.port, case.model))
    session = Session(program, case, root, provider)
    try:
        case.script(session)
    finally:
        session.close()
        provider.close()
    pictures = [*session.pictures]
    if session.failures:
        pictures.append(("failures", [*session.failures, *session.screen.picture()]))
    pictures.append(("status", [f"exit {session.status}", *session.screen.unknown]))
    pictures += [(f"request {i}", re.split(r"(?<=[,}])", body)) for i, body in enumerate([*provider.requests, *provider.titles])]
    for pattern in case.keeps:
        for path in sorted((root).glob(pattern)):
            pictures.append((f"file {path.relative_to(root)}", path.read_text(errors="replace").split("\n")))
    return Outcome(pictures, provider.port)
