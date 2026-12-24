"""Builds random directory trees full of ignore files and compares the walk and the ranking of both
oracle programs on each of them.

Usage: trees.py RUST_ORACLE BLOOD_ORACLE [TREES] [SEED]
"""

import os
import random
import shutil
import subprocess
import sys
import tempfile

NAMES = """a b ab abc foo bar foo.rs bar.rs main.rs lib.c test.txt build target node_modules src Docs docs
x.log .env .hidden .github a-b a_b foo.bar.baz {x} [z] a]b öl.rs Straße.md ΣΑΣ.txt İx.txt bang! #hash
sp\\ ace back\\slash star* q? 1.txt 22.txt 日本.rs Makefile README.md""".replace("\\ ", "\x00").split()
NAMES = [name.replace("\x00", " ") for name in NAMES]
PIECES = """* ** ? foo bar a b ab src docs target *.rs *.log *.txt .* [a-c] [!a]* [^f]* [[:digit:]]* [[:upper:]]* [[:nope:]]a
[z-a] [a [] []] [/a]b [a-] [-a]* [é-ü]* {a,b} {foo,bar}.rs {a,{b,c}} {,a} {} {a a} foo{.rs,.txt,} \\*  \\[z] \\{x}
a\\ foo\\/ öl* *ß* {**/foo,bar} {a,**} a?b *a* f*o*.rs main.rs build node_modules * *.{rs,md} [0-9].txt ?? \\#hash bang!
**/* a/** Σ* [[:alpha:][:digit:]]*.txt [a-\\]b""".split()
LINES = ["", "#comment", "!", "/", "!/", "**", "**/", "/**", "!**", "   ", "foo ", "foo\\ ", "sp ace", "\\!bang", "\\#hash", "a\r", "\\", "foo\\", "*\\"]
CONFIGS = [
    "[core]\n\texcludesfile = {path}\n",
    '[core]\n  excludesFile="{path}"\n',
    "[core]\nEXCLUDESFILE={path}   \n",
    "[core]\n excludesfile = {path} trailing\n excludesfile = {path}\n",
    "[core]\n excludesfile =\n   {path}\n",
    '[core]\n excludesfile = " {path} "\n',
    "[core]\r\n excludesfile = {path}\r\n",
    "[core]\n excludesfile = ~/ignored\n",
    "[user]\n name = x\n",
]
QUERIES = ["", "a", "foo", "foo.rs", "main", "SRC", "rs", "öl", "ÖL", "ß", "σας", "ΣΑΣ", "Σ", "ΑΣ.T", "ΑΣ T", "ΣΑΣΑ", "Σ1Σ", "İX", "i̇", "日", "o", "22", "a/b", "x.log", ".e", "docs/", "fb", "straße", "{x"]


def pattern(rng: random.Random) -> str:
    if rng.random() < 0.15:
        return rng.choice(LINES)
    text = "/".join(rng.choice(PIECES) for _ in range(rng.choice([1, 1, 1, 1, 2, 2, 3])))
    if rng.random() < 0.15:
        text = rng.choice(NAMES)
    if rng.random() < 0.2:
        text = "/" + text
    if rng.random() < 0.2:
        text += "/"
    if rng.random() < 0.25:
        text = "!" + text
    return text


def rules(rng: random.Random) -> bytes:
    ending = rng.choice(["\n", "\n", "\n", "\r\n"])
    text = ending.join(pattern(rng) for _ in range(rng.randrange(1, 7)))
    raw = text.encode() + (b"\n" if rng.random() < 0.8 else b"")
    if rng.random() < 0.05:
        raw = b"\xef\xbb\xbf" + raw
    if rng.random() < 0.05:
        raw = b"a\xff\n" + raw
    return raw


def write(path: str, data: bytes) -> None:
    if not os.path.lexists(path):
        with open(path, "wb") as file:
            file.write(data)


def fill(rng: random.Random, directory: str, depth: int, base: str) -> None:
    for name in rng.sample(NAMES, rng.randrange(1, 9)):
        path = os.path.join(directory, name)
        kind = rng.random()
        if kind < 0.4 and depth > 0 and not os.path.lexists(path):
            os.makedirs(path, exist_ok=True)
            fill(rng, path, depth - 1, base)
        elif kind < 0.45 and not os.path.lexists(path):
            os.symlink(rng.choice([base, "nowhere", ".", directory]), path)
        else:
            write(path, b"")
    if rng.random() < 0.3:
        write(os.path.join(directory, ".gitignore"), rules(rng))
    if rng.random() < 0.15:
        write(os.path.join(directory, ".ignore"), rules(rng))
    if rng.random() < 0.02:
        os.makedirs(os.path.join(directory, ".ignore"), exist_ok=True) if not os.path.lexists(os.path.join(directory, ".ignore")) else None
    chance = rng.random()
    if chance < 0.12:
        os.makedirs(os.path.join(directory, ".git/info"), exist_ok=True)
        if rng.random() < 0.6:
            write(os.path.join(directory, ".git/info/exclude"), rules(rng))
    elif chance < 0.16:
        os.makedirs(os.path.join(directory, ".jj"), exist_ok=True)
    elif chance < 0.2:
        real = os.path.join(base, "real" + str(rng.randrange(10**6)))
        os.makedirs(os.path.join(real, "info"), exist_ok=True)
        write(os.path.join(real, "info/exclude"), rules(rng))
        write(os.path.join(real, "commondir"), rng.choice([b".\n", b"", real.encode() + b"\n", b"../" + os.path.basename(real).encode()]))
        write(os.path.join(directory, ".git"), rng.choice([b"gitdir: " + real.encode() + b"\n", b"gitdir: " + real.encode(), b"nothing\n", b""]))
    elif chance < 0.22:
        os.symlink("nowhere", os.path.join(directory, ".git"))


def run(program: str, args: list[str], cwd: str, env: dict[str, str], stdin: str = "") -> bytes:
    done = subprocess.run([program, *args], cwd=cwd, env=env, input=stdin.encode(), capture_output=True, check=False)
    return done.stdout + done.stderr


def main() -> None:
    programs = [os.path.abspath(path) for path in sys.argv[1:3]]
    trees = int(sys.argv[3]) if len(sys.argv) > 3 else 300
    seed = int(sys.argv[4]) if len(sys.argv) > 4 else 1
    walks = searches = failed = 0
    for tree in range(trees):
        rng = random.Random(seed * 1_000_003 + tree)
        # The parent has no repository of its own.
        base = os.path.realpath(tempfile.mkdtemp(prefix="kiss-walk-"))
        home = os.path.join(base, "home")
        work = os.path.join(base, "work")
        os.makedirs(os.path.join(home, ".config/git"))
        os.makedirs(work)
        fill(rng, work, 4, base)
        env = {"HOME": home, "PATH": "/usr/bin:/bin"}
        if rng.random() < 0.6:
            write(os.path.join(home, "ignored"), rules(rng))
            place = rng.choice([".gitconfig", ".config/git/config", "global"])
            write(os.path.join(home, place), rng.choice(CONFIGS).format(path=os.path.join(home, "ignored")).encode())
            if place == "global":
                env["GIT_CONFIG_GLOBAL"] = os.path.join(home, "global")
        if rng.random() < 0.4:
            write(os.path.join(home, ".config/git/ignore"), rules(rng))
        if rng.random() < 0.2:
            env["XDG_CONFIG_HOME"] = os.path.join(home, ".config")
        directories = [path for path, _, _ in os.walk(work) if "/.git" not in path]
        link = os.path.join(base, "link")
        os.symlink(rng.choice(directories), link)
        roots = [work, link, "/nonexistent", os.path.join(home, ".config"), *rng.sample(directories, min(4, len(directories)))]
        # A directory that can be entered but not listed.
        locked = rng.choice(directories)
        if rng.random() < 0.2:
            os.chmod(locked, 0o311)
        for root in roots:
            for cwd in {rng.choice(directories), "/", root if os.path.isdir(root) else base}:
                answers = [run(program, ["walk", root], cwd, env) for program in programs]
                walks += 1
                if answers[0] != answers[1]:
                    failed += 1
                    if failed <= 3:
                        only = [sorted(set(a.splitlines()) - set(b.splitlines()))[:8] for a, b in (answers, answers[::-1])]
                        print(f"DIFFERENT walk of {root} from {cwd} (tree {tree}): only rust {only[0]}, only blood {only[1]}")
        answers = [run(program, ["search", work], work, env, "\n".join(QUERIES)) for program in programs]
        searches += len(QUERIES)
        if answers[0] != answers[1]:
            failed += 1
            if failed <= 6:
                pairs = zip(answers[0].splitlines(), answers[1].splitlines(), strict=False)
                print(f"DIFFERENT search (tree {tree}): {next((pair for pair in pairs if pair[0] != pair[1]), None)}")
        os.chmod(locked, 0o755)
        if failed and os.environ.get("KEEP"):
            print(f"kept {base}")
            break
        shutil.rmtree(base)
    print(f"walk cases: {walks}\nsearch cases: {searches}\n{failed} differences")
    raise SystemExit(1 if failed else 0)


main()
