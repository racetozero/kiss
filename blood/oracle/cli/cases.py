"""Prints NUL-ended command line cases for both oracle programs: `COLUMNS`, then argv, joined by \\x1f.

Usage: cases.py COUNT [SEED]. COUNT random lines follow the fixed ones.
"""

import random
import sys

COMMANDS: list[list[str]] = [
    [],
    ["acp"],
    ["cache-usage"],
    ["doctor"],
    ["update"],
    ["mcp"],
    ["provider"],
    ["login"],
    ["logout"],
    ["auth"],
    *[["mcp", name] for name in "list get add update remove enable disable login logout test".split()],
    *[["provider", name] for name in "list add remove".split()],
]

ROOT_FLAGS = """--print --mode --rpc-listen --export --provider --model --api-key --thinking --models
--list-models --continue --resume --session --fork --session-dir --no-session
--experimental-context-file --name --tools --exclude-tools --no-tools --no-mcp --skill --no-skills
--prompt-template --no-prompt-templates --theme --no-themes --no-context-files --system-prompt
--append-system-prompt --approve --no-approve --verbose --help --version""".split()
SERVER_FLAGS = """--scope --url --env --header --cwd --description --auth --auth-provider --bearer-token
--bearer-token-env --oauth-scope --client-id --client-secret --client-credentials --redirect-uri
--oauth-client-name --auth-server-metadata-url --client-metadata-url --oauth-client-registration
--timeout-ms""".split()
ADD_FLAGS = """--base-url --api --model --name --model-name --api-key-env --auth-provider --no-auth
--header --reasoning --context-window --max-tokens""".split()
LOGIN_FLAGS = """--device-auth --device-code --no-browser --browser --api-key --base-url --entra-id
--add-account --account-label""".split()
OTHER_FLAGS = "--json --summary --session --provider --yes --scope --no-browser".split()
SHORTS = "p c r n t x C a h V y z q é".split()
VALUES = """hi fix a b 5 0 -1 -5 007 +7 18446744073709551615 18446744073709551616 99999999999999999999x
user project usr auto dcr cimd cim codex responses chat-completions completions chat azure-openai-responses
azure openai-codex import login logout mcp provider list help http://x KEY=VALUE = - ö 日本語""".split() + [
    "",
    "two words",
    'q"uote\\',
    "tab\there",
    "line\nbreak",
    "\x1b[31mred\x1b[0m",
    "\x1b]0;t\x07x",
    "bell\x07",
    "\x7f",
]
WIDTHS = ["", "100", "80", "40", "20", "120", "200", "1", "0", "7", "+90", "abc", "-1", "1000", "18446744073709551615", "18446744073709551616"]
BAD_BYTES = [b"\xff", b"--model=\xff", b"--\xff", b"-\xff", b"-p\xffx", b"--mode\xc3", b"-n\xff", b"a\xe2\x82b", b"--scope=\xff", b"--oauth-client-registration=\xff", b"--timeout-ms=\xff"]


def emit(columns: str, argv: list[bytes]) -> None:
    sys.stdout.buffer.write(b"\x1f".join([columns.encode(), *argv]) + b"\0")


def flags_for(command: list[str]) -> list[str]:
    if command[1:] and command[1] in ("add", "update"):
        return SERVER_FLAGS if command[0] == "mcp" else ADD_FLAGS
    if command == ["login"]:
        return LOGIN_FLAGS
    return OTHER_FLAGS if command else ROOT_FLAGS


def misspell(rng: random.Random, word: str) -> str:
    at = rng.randrange(2, len(word) + 1)
    letter = rng.choice("abcdefghijklmnopqrstuvwxyz-")
    kind = rng.randrange(5)
    if kind == 0:
        return word[: at - 1] + word[at:]
    if kind == 1:
        return word[:at] + letter + word[at:]
    if kind == 2:
        return word[: at - 1] + letter + word[at:]
    if kind == 3:
        return word[:at]
    return word[: at - 2] + word[at - 1 : at] + word[at - 2 : at - 1] + word[at:]


def token(rng: random.Random, flags: list[str]) -> bytes:
    kind = rng.randrange(100)
    if kind < 40:
        text = rng.choice(flags)
    elif kind < 47:
        text = rng.choice(flags) + "=" + rng.choice(VALUES)
    elif kind < 54:
        text = misspell(rng, rng.choice(flags))
    elif kind < 57:
        text = misspell(rng, rng.choice(rng.choice(COMMANDS[1:])))
    elif kind < 65:
        text = "-" + "".join(rng.choice(SHORTS) for _ in range(rng.randrange(1, 4)))
        text += rng.choice(["", "", "=v", "val"])
    elif kind < 69:
        text = "--"
    elif kind < 72:
        text = rng.choice(rng.choice(COMMANDS[1:]))
    elif kind < 73:
        return rng.choice(BAD_BYTES)
    else:
        text = rng.choice(VALUES)
    return text.encode()


def main() -> None:
    count = int(sys.argv[1])
    rng = random.Random(int(sys.argv[2]) if len(sys.argv) > 2 else 1)
    for command in COMMANDS:
        for flag in ("--help", "-h"):
            for columns in [*map(str, range(1, 221)), *WIDTHS]:
                emit(columns, [b"kiss", *[word.encode() for word in command], flag.encode()])
        for flag in [*ROOT_FLAGS, *SERVER_FLAGS, *ADD_FLAGS, *LOGIN_FLAGS, *OTHER_FLAGS, *["-" + short for short in SHORTS]]:
            for tail in ([], [flag], ["x"], ["x", flag, "y"], ["--", "x"]):
                emit("", [b"kiss", *[word.encode() for word in [*command, flag, *tail]]])
            emit("", [b"kiss", *[word.encode() for word in command], flag.encode() + b"=x"])
        emit("", [b"kiss", *[word.encode() for word in command]])
    for name in (b"/usr/bin/kiss", b"other", b"", b"..", b"a/", b"\xff"):
        for command in ([], ["mcp"], ["mcp", "add"]):
            emit("", [name, *[word.encode() for word in command], b"--nope"])
            emit("", [name, *[word.encode() for word in command], b"--help"])
    for raw in BAD_BYTES:
        for command in ([], ["mcp", "add", "n"], ["login"], ["auth"], ["mcp"]):
            emit("", [b"kiss", *[word.encode() for word in command], raw])
    for _ in range(count):
        command = rng.choice(COMMANDS)
        argv = [b"kiss"]
        if rng.random() < 0.15:
            argv += [token(rng, ROOT_FLAGS) for _ in range(rng.randrange(1, 3))]
        argv += [word.encode() for word in command]
        argv += [token(rng, flags_for(command)) for _ in range(rng.randrange(0, 7))]
        emit(rng.choice(WIDTHS), argv)


main()
