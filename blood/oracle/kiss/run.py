"""Runs the Rust and the Blood `kiss` on the same command lines and compares everything they leave.

Usage: python3 oracle/kiss/run.py RUST_KISS BLOOD_KISS [-k TEXT] [--seed N] [-v]

Each case gets a home directory of its own with the same files for both programs. The standard
output, the standard error, the exit code, the files afterwards, and the requests that a local
server saw must be equal. Nothing leaves the machine: both programs run under `sandbox-exec`, which
refuses every connection that is not local, every write to the real home directory, the Keychain
tool and the programs that open a browser or a notification. The hosts of the providers and of
GitHub are played by a local proxy with a certificate of its own, and `open`, `gcloud` and the
update commands are scripts. Linux has no `sandbox-exec`, so there it runs only in a container, which
should have no network (`docker run --network none`).
"""

import argparse
import difflib
import http.server
import json
import os
import pty
import random
import re
import select
import shutil
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Callable

import cases
from cases import Reply

HERE = Path(__file__).resolve().parent
REAL_HOME = Path.home()
SANDBOX = f"""(version 1)
(allow default)
(deny network-outbound (remote ip "*:*"))
(allow network-outbound (remote ip "localhost:*"))
(deny file-write* (subpath "{REAL_HOME}"))
(deny process-exec (literal "/usr/bin/security") (literal "/usr/bin/open") (literal "/usr/bin/osascript"))
"""
LIMIT = 60.0


class World:
    """The local proxy: it ends the TLS of every host with a certificate of its own."""

    def __init__(self, folder: Path) -> None:
        self.folder = folder
        self.routes: Callable[[str, str, str, bytes, int], Reply | None] = lambda *_: None
        self.seen: list[str] = []
        self.count = 0
        self.lock = threading.Lock()
        self.make_certificates()
        self.server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), self.handler())
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def make_certificates(self) -> None:
        def openssl(*words: str) -> None:
            subprocess.run(["/usr/bin/openssl", *words], cwd=self.folder, check=True, capture_output=True)

        hosts = sorted(set(cases.HOSTS))
        names = ",".join(f"DNS:{host}" for host in hosts)
        (self.folder / "leaf.ext").write_text(f"subjectAltName={names}\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\nkeyUsage=digitalSignature\n")
        (self.folder / "ca.cnf").write_text("[req]\ndistinguished_name=dn\nx509_extensions=v3\nprompt=no\n[dn]\nCN=kiss oracle\n[v3]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n")
        openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "ca.key")
        openssl("req", "-x509", "-new", "-key", "ca.key", "-sha256", "-days", "30", "-config", "ca.cnf", "-out", "ca.pem")
        openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", "leaf.key")
        openssl("req", "-new", "-key", "leaf.key", "-subj", "/CN=leaf", "-out", "leaf.csr")
        openssl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "30", "-sha256", "-extfile", "leaf.ext", "-out", "leaf.pem")
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(self.folder / "leaf.pem", self.folder / "leaf.key")
        self.tls.set_alpn_protocols(["http/1.1"])

    def handler(self) -> type:
        world = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            host = ""

            def log_message(self, *_: object) -> None:
                pass

            def do_CONNECT(self) -> None:
                name = self.path.split(":")[0]
                if name not in cases.HOSTS:
                    self.send_response(403)
                    self.send_header("content-length", "0")
                    self.end_headers()
                    self.close_connection = True
                    return
                self.send_response(200)
                self.end_headers()
                try:
                    self.connection = world.tls.wrap_socket(self.connection, server_side=True)
                except (ssl.SSLError, OSError):
                    self.close_connection = True
                    return
                self.rfile = self.connection.makefile("rb", self.rbufsize)
                self.wfile = self.connection.makefile("wb", 0)
                self.host = name

            def answer(self) -> None:
                size = int(self.headers.get("content-length") or 0)
                body = self.rfile.read(size)
                path = self.path
                host = self.host or self.headers.get("host", "").split(":")[0]
                if path.startswith("http://"):
                    host, path = path[7:].split("/", 1)[0].split(":")[0], "/" + path[7:].partition("/")[2]
                with world.lock:
                    index = world.count
                    world.count += 1
                    kept = [f"{name}: {self.headers[name]}" for name in ("user-agent", "accept", "content-type", "authorization", "x-api-key", "x-github-api-version", "upgrade") if self.headers.get(name)]
                    world.seen.append(f"{self.command} {host}{path} [{', '.join(kept)}] {body.decode(errors='replace')}")
                    reply = world.routes(self.command, host, path, body, index) or Reply(404, b"nothing here", {})
                self.send_response(reply.status)
                for name, value in reply.headers.items():
                    self.send_header(name, value)
                self.send_header("content-length", str(len(reply.body)))
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(reply.body)

            do_GET = do_POST = do_HEAD = do_PUT = answer

        return Handler

    def reset(self, routes: Callable[[str, str, str, bytes, int], Reply | None] | None) -> None:
        with self.lock:
            self.routes = routes or (lambda *_: None)
            self.seen = []
            self.count = 0


def scripts(folder: Path) -> Path:
    """The programs that kiss can start. Each writes its arguments to `$KISS_ORACLE_CALLS`."""
    folder.mkdir()
    note = 'printf "%s" "$(basename "$0")" >>"$KISS_ORACLE_CALLS"; for a in "$@"; do printf " <%s>" "$a" >>"$KISS_ORACLE_CALLS"; done; printf "\\n" >>"$KISS_ORACLE_CALLS"\n'
    browser = 'exec /usr/bin/python3 -B "$KISS_ORACLE_BROWSER" "$1" >/dev/null 2>&1\n'
    bodies = {
        "open": browser,
        "xdg-open": browser,
        "gcloud": "echo gcloud-token\n",
        "az": "exit 1\n",
        "updater": 'echo "updating to $1"; echo "careful" >&2; exit "${KISS_ORACLE_EXIT:-0}"\n',
    }
    for name, body in bodies.items():
        path = folder / name
        path.write_text("#!/bin/sh\n" + (note if body != browser else "") + body)
        path.chmod(0o755)
    return folder


def run_plain(argv: list[str], env: dict[str, str], cwd: Path, stdin: bytes) -> tuple[bytes, bytes, int | str]:
    try:
        done = subprocess.run(argv, env=env, cwd=cwd, input=stdin, capture_output=True, timeout=LIMIT)
        return done.stdout, done.stderr, done.returncode
    except subprocess.TimeoutExpired as late:
        return late.stdout or b"", late.stderr or b"", "timeout"


def run_terminal(argv: list[str], env: dict[str, str], cwd: Path, talk: list[tuple[str, bytes]]) -> tuple[bytes, bytes, int | str]:
    """Runs on a terminal of its own and answers each prompt of `talk` when it shows."""
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execve(argv[0], argv, env)
    out = b""
    seen = 0
    todo = list(talk)
    end = time.monotonic() + LIMIT
    status: int | str = "timeout"
    while time.monotonic() < end:
        if select.select([master], [], [], 0.05)[0]:
            try:
                piece = os.read(master, 65536)
            except OSError:
                piece = b""
            if not piece:
                break
            out += piece
        if todo and todo[0][0].encode() in out[seen:]:
            prompt, answer = todo.pop(0)
            seen = out.index(prompt.encode(), seen) + len(prompt.encode())
            # The terminal mode changes just after the prompt.
            time.sleep(0.15)
            os.write(master, answer)
    if time.monotonic() >= end:
        os.kill(pid, 9)
    _, code = os.waitpid(pid, 0)
    os.close(master)
    if time.monotonic() < end:
        status = os.waitstatus_to_exitcode(code)
    return out, b"", status


def tree(root: Path) -> dict[str, str]:
    found = {}
    for path in sorted(root.rglob("*")):
        name = str(path.relative_to(root))
        if path.is_symlink():
            found[name] = f"-> {os.readlink(path)}"
        elif path.is_dir():
            found[name] = f"directory {path.stat().st_mode & 0o777:o}"
        else:
            found[name] = f"{path.stat().st_mode & 0o777:o} {path.read_bytes().decode(errors='backslashreplace')}"
    return found


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("-k", default="", help="only the cases whose name has this text")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("-v", action="store_true", help="print the output of the Rust program")
    options = parser.parse_args()
    is_mac = sys.platform == "darwin"
    if not is_mac and not Path("/.dockerenv").exists():
        parser.error("this system has no sandbox-exec. Run the oracle in a Docker container without a network")
    programs = {"rust": options.rust.resolve(), "blood": options.blood.resolve()}
    top = Path(tempfile.mkdtemp(prefix="kiss-oracle-")).resolve()
    differences = 0
    ran = 0
    try:
        world = World(top)
        cases.PORT = world.port
        shims = scripts(top / "shims")
        (top / "sandbox").write_text(SANDBOX)
        (top / "roots").mkdir()
        # Not the name that `openssl rehash` gives, and with text around the certificate.
        (top / "roots" / "company.txt").write_text("The root of the company\n" + (top / "ca.pem").read_text() + "end\n")
        (top / "roots" / "broken.pem").write_text("-----BEGIN CERTIFICATE-----\n")
        for case in cases.all_cases(random.Random(options.seed)):
            if options.k not in case.name:
                continue
            ran += 1
            results = {}
            for side, program in programs.items():
                root = top / "run"
                shutil.rmtree(root, ignore_errors=True)
                home, work, temp = root / "home", root / "work", root / "tmp"
                for folder in (home, work, temp):
                    folder.mkdir(parents=True)
                binary = root / "kiss"
                shutil.copy2(program, binary)
                case.setup(home, work)
                calls = root / "calls"
                calls.write_text("")
                env = {
                    "HOME": str(home), "PATH": f"{shims}:/usr/bin:/bin", "PYTHONPYCACHEPREFIX": str(top / "pycache"), "TMPDIR": str(temp), "TERM": "xterm", "LANG": "en_US.UTF-8",
                    "HTTPS_PROXY": f"http://127.0.0.1:{world.port}", "SSL_CERT_FILE": str(top / "ca.pem"),
                    "KISS_ORACLE_CALLS": str(calls), "KISS_ORACLE_BROWSER": str(HERE / "browser.py"), "NO_PROXY": "127.0.0.1,localhost",
                }
                if not is_mac:
                    env["DISPLAY"] = ":0"
                for name, value in case.env.items():
                    env[name] = value.replace("{PORT}", str(world.port)).replace("{HOME}", str(home)).replace("{WORK}", str(work)).replace("{TOP}", str(top))
                    if value == "{UNSET}":
                        del env[name]
                world.reset(case.routes)
                args = [a.replace("{HOME}", str(home)).replace("{WORK}", str(work)) for a in case.args]
                argv = [*(["/usr/bin/sandbox-exec", "-f", str(top / "sandbox")] if is_mac else []), str(binary), *args]
                if case.lost_directory:
                    argv = ["/bin/sh", "-c", 'mkdir gone && cd gone && rmdir ../gone && exec "$@"', "sh", *argv]
                stdout, stderr, code = run_terminal(argv, env, work, case.talk) if case.talk is not None else run_plain(argv, env, work, case.stdin)
                if case.waits_for_calls:
                    # The browser can write its line after the program has ended.
                    until = time.monotonic() + 10
                    before = ""
                    while time.monotonic() < until and not (before and calls.read_text() == before):
                        before = calls.read_text()
                        time.sleep(0.3)
                files = tree(home) | {f"work/{k}": v for k, v in tree(work).items()} | {f"tmp/{k}": v for k, v in tree(temp).items()}
                files["binary"] = "same" if binary.read_bytes() == program.read_bytes() else binary.read_bytes()[:200].decode(errors="replace")
                files["calls"] = calls.read_text()
                requests = sorted(world.seen) if case.unordered else world.seen
                shown = {"stdout": stdout.decode(errors="backslashreplace"), "stderr": stderr.decode(errors="backslashreplace"), "code": str(code), "requests": "\n".join(requests)}
                shown |= {f"file {k}": v for k, v in files.items()}
                results[side] = {k: normal(v, root, world.port, case) for k, v in shown.items()}
                results[side] = {normal(k, root, world.port, case): v for k, v in results[side].items()}
            if options.v:
                print(f"--- {case.name}\n{results['rust']['stdout']}{results['rust']['stderr']}[{results['rust']['code']}]\n{results['rust']['requests']}")
            wrong = [k for k in sorted(set(results["rust"]) | set(results["blood"])) if results["rust"].get(k) != results["blood"].get(k)]
            if wrong:
                differences += 1
                print(f"DIFF {case.name}: kiss {' '.join(case.args)}")
                for k in wrong:
                    sides = [str(results[side].get(k)).splitlines() for side in ("rust", "blood")]
                    print(f"  {k}")
                    for line in difflib.unified_diff(*sides, "rust", "blood", lineterm="", n=0):
                        if not line.startswith(("---", "+++", "@@")):
                            print(f"    {line!r}")
    finally:
        shutil.rmtree(top, ignore_errors=True)
    print(f"{ran} cases, {differences} differences")
    sys.exit(1 if differences else 0)


def normal(text: str, root: Path, port: int, case: "cases.Case") -> str:
    """Replaces what differs from run to run: places, ports, times and random text."""
    text = text.replace(str(root), "<ROOT>").replace(f"/private{root}", "<ROOT>").replace(str(port), "<PORT>")
    text = re.sub(r"\b1[789]\d{11}\b", "<MS>", text)
    text = re.sub(r"· \d+ ms\b *", "· <N> ms", text)
    text = re.sub(r"(code_challenge|state|code_verifier|nonce|challenge|uuid|verifier)([=\"]:? ?\"?)[A-Za-z0-9_-]{16,}", r"\1\2<RANDOM>", text)
    text = re.sub(r"127\.0\.0\.1(:|%3A)\d{4,5}", r"127.0.0.1\1<PORT>", text)
    for pattern, new in case.normal:
        text = re.sub(pattern, new, text)
    return text


if __name__ == "__main__":
    main()
