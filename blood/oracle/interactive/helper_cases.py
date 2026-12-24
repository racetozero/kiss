"""Cases with other programs around kiss: the microphone, speech services, the clipboard, and the
terminals that kiss reports to.

Everything outside is played. `ffmpeg`, `whisper-cli`, `cmux`, `herdr` and `wl-paste` are small
scripts in the directory of the case, which note their arguments in the file `calls`. The speech
services are a server on the loopback interface. The Rust program connects to their names without a
proxy, so those cases run only where /etc/hosts gives these names the address 127.0.0.1 and port 443
is free, as in a container of its own:

    docker run --network none --add-host api.deepgram.com:127.0.0.1 --add-host api.elevenlabs.io:127.0.0.1 ...
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable
from pathlib import Path

from cases import CASES, END
from driver import Case, Session, Steps
from harness import USAGE, frame, text

PATH = {"PATH": "$ROOT/bin:/usr/bin:/bin", "ORACLE": "$ROOT"}
NOTE = '#!/bin/sh\nprintf "%s" "$(basename "$0")" >>"$ORACLE/calls"; for a in "$@"; do printf " <%s>" "$a" >>"$ORACLE/calls"; done; echo >>"$ORACLE/calls"\n'

# ----- the microphone and whisper.cpp ----------------------------------------------

# Sends 8000 bytes, waits for `q`, and sends 100 more.
FFMPEG = NOTE + '[ "$1" = -version ] && exit 0\nhead -c 8000 /dev/zero | tr "\\0" a\nread line\nprintf "asked: %s\\n" "$line" >>"$ORACLE/calls"\nhead -c 100 /dev/zero | tr "\\0" b\n'
# Its directory has a random name, so it notes the names of the files only.
WHISPER = '''#!/bin/sh
[ "$1" = --help ] && exit 0
wav=$4 out=${10}
echo "whisper-cli $1 $2 $3 $(basename "$wav") $5 $6 $7 $8 $9 $(basename "$out") $(cksum <"$wav") $(ls "$(dirname "$wav")")" >>"$ORACLE/calls"
printf "  what was said\\n" >"$out.txt"
'''
LOCAL: dict[str, str | bytes] = {"bin/ffmpeg": FFMPEG, "bin/whisper-cli": WHISPER, "model.bin": "x"}
MODEL = {**PATH, "KISS_VOICE_MODEL": "$ROOT/model.bin"}


def heard(s: Session, count: int = 1) -> None:
    """Waits until the microphone has started and had time to send."""
    calls = s.root / "calls"
    end = time.monotonic() + 10
    while time.monotonic() < end and (not calls.exists() or calls.read_text().count("<s16le>") < count):
        s.read(0.02)
    s.settle(0.3)


def understood(s: Session) -> None:
    """Waits for the end of a dictation, whatever it is."""
    s.until(lambda screen: any(end in screen for end in ("inserted into draft", "no speech detected", "voice: ")), 12)


def set_voice(s: Session, line: str) -> None:
    """Both programs first start ffmpeg and whisper-cli to see that they exist. macOS checks a new
    script when it starts, so that took up to 280 ms, in which the screen shows nothing new."""
    s.enter(line)
    s.settle(1.0)


def dictate(s: Session) -> None:
    set_voice(s, "/voice tap")
    s.snap("on")
    s.key("space")
    heard(s)
    s.snap("records")
    s.key("space")
    understood(s)
    s.snap("text")


def voice(name: str, files: dict[str, str | bytes], env: dict[str, str] = MODEL, settings: dict[str, object] | None = None, script: Callable[[Session], None] = dictate) -> None:
    def whole(s: Session) -> None:
        s.ready()
        script(s)
        s.quit()

    if settings:
        files = {**files, "home/.kiss/agent/settings.json": json.dumps(settings)}
    CASES.append(Case(f"voice {name}", whole, files=files, env=env, keeps=["calls"]))


def changed(old: str, new: str, source: str = FFMPEG) -> str:
    assert old in source
    return source.replace(old, new)


voice("tap", LOCAL)
voice("language", LOCAL, settings={"voiceLanguage": "de"})
voice("input", LOCAL, {**MODEL, "KISS_VOICE_INPUT": "a device"})
voice("no ffmpeg", {"bin/whisper-cli": WHISPER, "model.bin": "x"}, script=lambda s: (set_voice(s, "/voice tap"), s.key("space"), s.snap("refused")) and None)
voice("no whisper", {"bin/ffmpeg": FFMPEG, "model.bin": "x"}, script=lambda s: (set_voice(s, "/voice tap"), s.key("space"), s.snap("refused")) and None)
voice("no model file", {"bin/ffmpeg": FFMPEG, "bin/whisper-cli": WHISPER}, script=lambda s: (set_voice(s, "/voice tap"), s.key("space"), s.snap("refused")) and None)
voice("no model", LOCAL, PATH, script=lambda s: (set_voice(s, "/voice tap"), s.key("space"), s.snap("refused"), set_voice(s, "/voice local"), s.snap("command")) and None)
voice("microphone ends", {**LOCAL, "bin/ffmpeg": changed("read line", "exit 7")}, script=lambda s: (set_voice(s, "/voice tap"), s.key("space"), s.settle(0.6), s.snap("failed")) and None)
voice("microphone dies", {**LOCAL, "bin/ffmpeg": changed("read line", "kill -9 $$")}, script=lambda s: (set_voice(s, "/voice tap"), s.key("space"), s.settle(0.6), s.snap("failed")) and None)
voice("microphone fails at the end", {**LOCAL, "bin/ffmpeg": FFMPEG + "exit 3\n"})
voice("microphone does not stop", {**LOCAL, "bin/ffmpeg": changed("read line", "exec sleep 20")})
voice("nothing recorded", {**LOCAL, "bin/ffmpeg": changed("head -c 8000", "head -c 200")})
voice("too long", {**LOCAL, "bin/ffmpeg": changed("head -c 8000", "head -c 3900000")}, script=lambda s: (set_voice(s, "/voice tap"), s.key("space"), s.settle(1.0), s.snap("failed")) and None)
voice("whisper fails", {**LOCAL, "bin/whisper-cli": WHISPER.replace('printf "  what', 'echo "  no such model  " >&2; exit 5; printf "  what')})
voice("whisper writes nothing", {**LOCAL, "bin/whisper-cli": WHISPER.replace('printf "  what was said\\n" >"$out.txt"', "true")})
voice("whisper hears silence", {**LOCAL, "bin/whisper-cli": WHISPER.replace("  what was said", " ")})


def cancelled(s: Session) -> None:
    set_voice(s, "/voice tap")
    s.key("space")
    heard(s)
    s.key("escape")
    s.snap("cancelled")
    s.type(" typed")
    s.snap("typing")
    s.key("ctrl+c")
    set_voice(s, "/voice off")
    s.type(" ")
    s.snap("off")


voice("cancelled", LOCAL, script=cancelled)


def held(s: Session) -> None:
    set_voice(s, "/voice hold")
    # A terminal with key events: Space goes down, repeats, and comes up.
    s.write(b"\x1b[32;1:1u")
    heard(s)
    s.write(b"\x1b[32;1:2u\x1b[32;1:2u")
    s.settle()
    s.snap("records")
    s.write(b"\x1b[32;1:3u")
    understood(s)
    s.snap("text")


voice("hold", LOCAL, script=held)

# ----- speech services ----------------------------------------------------------------


class Speech:
    """A WebSocket server with TLS for one connection. It notes what it gets, and answers with the
    messages of the case: some after the first audio, and the rest after the last message."""

    def __init__(self, during: list[object], after: list[object], refuses: str = "") -> None:
        self.during, self.after, self.refuses = during, after, refuses
        self.log: list[str] = []
        self.listener = socket.create_server(("127.0.0.1", 443))
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()

    def serve(self) -> None:
        try:
            raw, _ = self.listener.accept()
            raw.settimeout(15)
            with certificate().wrap_socket(raw, server_side=True) as c:
                self.talk(c)
        except OSError as error:
            self.log.append(f"connection: {type(error).__name__}")

    def talk(self, c: ssl.SSLSocket) -> None:
        head = b""
        while b"\r\n\r\n" not in head:
            head += c.recv(4096) or b"\r\n\r\n"
        lines = head.decode().split("\r\n")
        fields = {k.lower(): v.strip() for k, _, v in (line.partition(":") for line in lines[1:]) if k}
        self.log += [lines[0], *(f"{k}: {fields[k]}" for k in ("host", "authorization", "xi-api-key", "sec-websocket-version", "upgrade") if k in fields)]
        if self.refuses:
            c.sendall(f"HTTP/1.1 {self.refuses}\r\ncontent-length: 0\r\n\r\n".encode())
            return
        accept = base64.b64encode(hashlib.sha1((fields["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
        c.sendall(f"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {accept}\r\n\r\n".encode())
        waits = [*self.during]
        while message := self.message(c):
            opcode, data = message
            if opcode == 8:
                # Only the Blood program says goodbye in every case, so the log leaves that out.
                try:
                    c.unwrap()
                except OSError:
                    pass
                return
            is_last = opcode == 1 and (b"Finalize" in data or b'"commit":true' in data)
            self.log.append(f"{opcode} {len(data)} {hashlib.sha256(data).hexdigest()[:12]} {data[:70]!r}")
            for reply in [*waits, *(self.after if is_last else [])]:
                self.send(c, reply)
            waits = []

    @staticmethod
    def send(c: ssl.SSLSocket, reply: object) -> None:
        if isinstance(reply, float):
            time.sleep(reply)
            return
        opcode, data = (8, struct.pack(">H", 1000)) if reply is None else (2, reply) if isinstance(reply, bytes) else (1, (reply if isinstance(reply, str) else json.dumps(reply)).encode())
        size = bytes([len(data)]) if len(data) < 126 else bytes([126]) + struct.pack(">H", len(data))
        c.sendall(bytes([0x80 | opcode]) + size + data)

    @staticmethod
    def message(c: ssl.SSLSocket) -> tuple[int, bytes] | None:
        def exactly(n: int) -> bytes:
            data = b""
            while len(data) < n:
                piece = c.recv(n - len(data))
                if not piece:
                    raise EOFError
                data += piece
            return data

        try:
            first, size = exactly(2)
            size &= 127
            if size == 126:
                size = struct.unpack(">H", exactly(2))[0]
            elif size == 127:
                size = struct.unpack(">Q", exactly(8))[0]
            mask = exactly(4)
            return first & 15, bytes(b ^ mask[i % 4] for i, b in enumerate(exactly(size)))
        except (EOFError, OSError):
            return None

    def close(self) -> None:
        self.listener.close()
        self.thread.join(5)


ONE_AT_A_TIME = threading.Lock()
KEYS = Path(tempfile.gettempdir()) / f"kiss-speech-{os.getpid()}"


def certificate() -> ssl.SSLContext:
    if not KEYS.exists():
        KEYS.mkdir()
        (KEYS / "ext").write_text("subjectAltName=DNS:api.deepgram.com,DNS:api.elevenlabs.io\nbasicConstraints=CA:FALSE\n")

        def openssl(*words: str) -> None:
            subprocess.run(["/usr/bin/openssl", *words], cwd=KEYS, check=True, capture_output=True)

        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out", "ca.pem", "-days", "5", "-subj", "/CN=oracle", "-addext", "keyUsage=critical,keyCertSign")
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "other.key", "-out", "other.pem", "-days", "5", "-subj", "/CN=somebody else")
        openssl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "leaf.key", "-out", "leaf.csr", "-subj", "/CN=leaf")
        openssl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "5", "-extfile", "ext", "-out", "leaf.pem")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(KEYS / "leaf.pem", KEYS / "leaf.key")
    return context


def cloud(name: str, backend: str, during: list[object], after: list[object], refuses: str = "", language: str = "en", trusts: bool = True) -> None:
    def script(s: Session) -> None:
        s.ready()
        with ONE_AT_A_TIME:
            server = Speech(during, after, refuses)
            try:
                set_voice(s, "/voice tap")
                s.key("space")
                if refuses or not trusts:
                    s.settle(1.0)
                    s.snap("refused")
                else:
                    heard(s)
                    s.settle(0.5)
                    s.snap("records")
                    s.key("space")
                    understood(s)
                    s.snap("text")
            finally:
                server.close()
        s.pictures.append(("service", server.log))
        s.quit()

    env = {**PATH, "DEEPGRAM_API_KEY": "dg-key", "ELEVENLABS_API_KEY": "el-key", "SSL_CERT_FILE": str(KEYS / ("ca.pem" if trusts else "other.pem"))}
    settings = json.dumps({"voiceBackend": backend, "voiceLanguage": language})
    CASES.append(Case(f"speech {backend} {name}", script, files={"bin/ffmpeg": FFMPEG, "home/.kiss/agent/settings.json": settings}, env=env, keeps=["calls"], size=(300, 30)))


def results(words: str, is_final: bool) -> dict[str, object]:
    return {"type": "Results", "is_final": is_final, "channel": {"alternatives": [{"transcript": words}]}}


if sys.platform != "darwin" and "api.deepgram.com" in Path("/etc/hosts").read_text():
    certificate()
    cloud("final", "deepgram", [{"type": "Metadata"}, results("hello", False), results("hello there", True), b"\x00", results("general", False)], [results("general  ", True), 0.2, results("kenobi", True), None], language="auto")
    cloud("nothing final", "deepgram", [results("half", False)], [])
    cloud("silence", "deepgram", [], [])
    cloud("odd shapes", "deepgram", [{"type": "Results"}, {"type": "Results", "channel": {"alternatives": []}}, {"type": "Results", "is_final": 1, "channel": {"alternatives": [{"transcript": 5}]}}, [], 5, results("ok", True)], [None])
    cloud("error", "deepgram", [{"type": "Error", "message": "quota"}], [])
    cloud("no json", "deepgram", ["nonsense"], [])
    cloud("leaves early", "deepgram", [None], [])
    cloud("unauthorized", "deepgram", [], [], refuses="401 Unauthorized")
    cloud("untrusted", "deepgram", [], [], trusts=False)
    cloud("final", "elevenlabs", [{"message_type": "session_started"}, {"message_type": "partial_transcript", "text": "un"}, {"message_type": "committed_transcript", "text": "un"}], [{"message_type": "committed_transcript", "text": " deux "}, None], language="fr CA")
    cloud("error", "elevenlabs", [{"message_type": "auth_error", "error": {"code": 5}}], [])
    cloud("auto", "elevenlabs", [], [{"message_type": "committed_transcript", "text": "x"}, None], language="auto")

# ----- the clipboard, on Linux only: a test must never read the one of the user -------------

PIXEL = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==")


def pastes(name: str, wl_paste: str, env: dict[str, str]) -> None:
    def script(s: Session) -> None:
        s.ready()
        s.write(b"\x16")
        s.settle(0.6)
        s.snap("ctrl+v")
        s.paste("")
        s.settle(0.6)
        s.snap("empty paste")
        s.enter("look")
        s.until("hello")
        s.quit()

    # Wide, so that an error stays on one row.
    CASES.append(Case(f"clipboard {name}", script, files={"bin/wl-paste": NOTE + wl_paste, "shot.png": PIXEL}, env={**PATH, **env}, size=(240, 40), model={"input": ["text", "image"]}))


if sys.platform != "darwin":
    # Only the picture itself: the Rust program tries the protocol of Wayland first and then asks this
    # program for a PNG. The Blood one asks for the types as well.
    wayland = {"WAYLAND_DISPLAY": "wayland-9"}
    picture = 'case "$*" in *image/png*) cat "$ORACLE/shot.png";; *) exit 1;; esac\n'
    pastes("image", picture, wayland)
    pastes("nothing", "exit 1\n", wayland)
    pastes("broken image", 'case "$*" in *image/png*) echo no picture;; *) exit 1;; esac\n', wayland)

# ----- terminals that kiss reports to ----------------------------------------------------


def slow() -> list[Steps]:
    return [Steps("", pieces=[frame({"content": "Part one. "}), frame({"content": "Part two."}) + frame({}, "stop", USAGE) + END]), text("again")]  # type: ignore[list-item]


def wait_for(s: Session, found: Callable[[], bool]) -> None:
    end = time.monotonic() + 8
    while not found() and time.monotonic() < end:
        s.read(0.03)


def one_prompt(s: Session, seen: Callable[[], str]) -> None:
    """A prompt with a pause in its answer, so that each state stays long enough to be reported."""
    s.ready()
    wait_for(s, lambda: "idle" in seen())
    s.enter("start")
    s.until("Part one.")
    wait_for(s, lambda: "working" in seen())
    s.settle(0.5)
    before = seen().count("idle")
    s.go()
    s.until("Part two.")
    wait_for(s, lambda: seen().count("idle") > before)
    s.settle(0.5)
    s.key("shift+tab")
    s.settle(0.8)
    s.quit()


def calls_of(s: Session) -> str:
    path = s.root / "calls"
    return path.read_text() if path.exists() else ""


CMUX = {**PATH, "CMUX_WORKSPACE_ID": "work 1", "CMUX_SURFACE_ID": "surface-2"}
for name, extra, args in (("cmux", "", []), ("cmux without resume", '[ "$1" = surface ] && exit 1\nexit 0\n', []), ("cmux with options", "", ["--no-tools", "--system-prompt", "Be 'brief'\nplease", "--no-skills"])):
    CASES.append(Case(f"host {name}", lambda s: one_prompt(s, lambda: calls_of(s)), args=["--model", "mock/mock-2", *args], replies=slow(), files={"bin/cmux": NOTE + extra}, env=CMUX, keeps=["calls"]))  # type: ignore[arg-type]

HERDR = {**PATH, "HERDR_ENV": "1", "HERDR_PANE_ID": "pane 7", "HERDR_SOCKET_PATH": "$ROOT/h.sock"}
CASES.append(Case("host herdr program", lambda s: one_prompt(s, lambda: calls_of(s)), args=["--model", "mock/mock-2"], replies=slow(), files={"bin/herdr": NOTE}, env=HERDR, keeps=["calls"]))  # type: ignore[arg-type]
CASES.append(Case("host herdr other program", lambda s: one_prompt(s, lambda: calls_of(s)), args=["--model", "mock/mock-2"], replies=slow(), files={"bin/other": NOTE}, env={**HERDR, "HERDR_BIN_PATH": "$ROOT/bin/other"}, keeps=["calls"]))  # type: ignore[arg-type]


def socket_host(answer: str) -> Callable[[Session], None]:
    def script(s: Session) -> None:
        log: list[str] = []
        place = str(s.root / "h.sock")

        def serve(listener: socket.socket) -> None:
            while True:
                try:
                    c, _ = listener.accept()
                    c.settimeout(5)
                    log.append(c.makefile().readline().strip())
                    c.sendall(answer.encode())
                    c.close()
                except OSError:
                    return

        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(place)
            listener.listen(8)
            threading.Thread(target=serve, args=(listener,), daemon=True).start()
            one_prompt(s, lambda: "\n".join(log))
        # A refused report is sent again after two seconds, so its number of copies depends on the time.
        s.pictures.append(("reports", log if '"result"' in answer else sorted(set(re.sub(r'"seq":\d+', "", line) for line in log))))

    return script


for name, answer in {"accepts": '{"id":"kiss","result":{}}\n', "refuses": '{"id":"kiss","error":{"message":"no"}}\n'}.items():
    CASES.append(Case(f"host herdr socket {name}", socket_host(answer), args=["--model", "mock/mock-2"], replies=slow(), files={"bin/herdr": NOTE}, env=HERDR, keeps=["calls"]))  # type: ignore[arg-type]


def resume_host(s: Session) -> None:
    """The signed reports of OSC 7577. The number of the process, the time and the signature differ
    from run to run, so the signature is checked here and only the rest is kept."""
    one_prompt(s, lambda: "idle working idle idle")
    reports = []
    for body, mac in re.findall(r"\x1b\]7577;(.*?):mac=([0-9a-f]{64})\x1b\\", s.raw.decode(errors="replace")):
        right = hashlib.sha256(f"{body}:secret".encode()).hexdigest() == mac
        fields = dict(pair.partition("=")[::2] for pair in body.split(":"))
        shown = {k: " ".join(base64.b64decode(part).decode() for part in v.split(",")) if k in ("argv", "cwd") else v for k, v in fields.items() if k not in ("pid", "time")}
        reports.append(f"{right} {sorted(shown.items())}")
    s.pictures.append(("reports", reports))


for name, args in {"": [], " with options": ["--tools", "read,bash"], " with a line break": ["--system-prompt", "a\nb"]}.items():
    CASES.append(Case(f"host resume{name}", resume_host, args=["--model", "mock/mock-2", *args], replies=slow(), env={"OSC7577_TOKEN": "secret"}))  # type: ignore[arg-type]
CASES.append(Case("host resume keeps its token", lambda s: (s.ready(), s.enter("!echo token=$OSC7577_TOKEN."), s.until("token=."), s.snap(), s.quit()) and None, env={"OSC7577_TOKEN": "secret"}))
