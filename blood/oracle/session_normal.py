#!/usr/bin/env python3
"""Join what one side of the session oracle did into one text, with stable names for random things.

    python3 blood/oracle/session_normal.py SIDE_DIR CASES TARGET

SIDE_DIR has `stdout` of the program, `files/N/` with the sessions and the working directory of case
N, and `requests.jsonl` of the provider. Ids get names in the order in which they appear in a case,
so two texts are equal only when the same ids are in the same places.
"""

from __future__ import annotations

import itertools
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from coding_normal import UUID, normal  # noqa: E402

# Things that depend on the time of the run, beside what coding_normal knows.
TIMES = [
    (re.compile(r"127\.0\.0\.1:\d+"), "HOST"),
    (re.compile(r"kiss-context-[^/\"\\ ]+"), "CONTEXT_DIR"),
    (re.compile(r'\\?"(startedAt|endedAt)\\?":\d+'), r'"\1":T'),
    (re.compile(r'\\?"(loopSeconds|runSeconds|checksSeconds)\\?":[\d.e-]+'), r'"\1":S'),
    (re.compile(r'"commit":"[0-9a-f]{7}"'), '"commit":"HASH"'),
    (re.compile(r"\b(run|checks|loop) \d+s\b"), r"\1 Ns"),
    (re.compile(r"Git: committed [0-9a-f]{7}"), "Git: committed HASH"),
    (re.compile(r'\\"timestamp\\":1[789]\d{11}'), r'\\"timestamp\\":MS'),
]


TOOL_END = '{"type":"tool_execution_end"'
QUEUE = '{"type":"queue_update"'


def round_costs(line: str) -> str:
    """A cost that was read back from the file may differ in the last digit, because `serde_json`
    rounds so, and the builds read a message back at different times. This is for the context
    and the totals after an operation, for the tail that a compaction keeps, and for a forked file."""
    return re.sub(r'(?<=":)\d+\.\d+(e-\d+)?', lambda m: f"{float(m[0]):.12g}", line)


def main() -> None:
    side, cases, target = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    root = str((side / "files").resolve())
    # The folder of the sessions of a project has its path as its name.
    folder_name = re.sub(r"[/\\:]", "-", root)
    requests: dict[int, list[dict[str, object]]] = {}
    for line in (side / "requests.jsonl").read_text().splitlines():
        entry = json.loads(line)
        requests.setdefault(entry["case"], []).append(entry)
    outputs = (side / "stdout").read_text(errors="surrogateescape").split("=== case ")[1:]
    count = len(cases.read_text().splitlines())
    out: list[str] = [f"{len(outputs)} of {count} cases\n"]
    for text in outputs:
        number = int(text.split("\n", 1)[0].split(" ", 1)[0])
        names: dict[str, str] = {}

        def clean(raw: str) -> str:
            raw = raw.replace(folder_name, "ROOT_NAME")
            for pattern, name in TIMES:
                raw = pattern.sub(name, raw)
            return normal(raw, names, root)

        lines: list[str] = []
        for is_open, group in itertools.groupby(text.split("\n"), lambda line: line.startswith((TOOL_END, QUEUE))):
            block = list(group)
            # Tools that run at the same time end in any order.
            ends = iter(sorted(line for line in block if line.startswith(TOOL_END)))
            lines += [next(ends) if line.startswith(TOOL_END) else line for line in block] if is_open else block
        out.append(clean("=== case " + "\n".join(round_costs(line) if line.startswith(("context ", "after ")) else line for line in lines)))
        texts: list[tuple[str, str]] = []
        folder = side / "files" / str(number)
        for path in folder.rglob("*"):
            if path.is_file() and ".git" not in path.parts:
                content = path.read_text(errors="surrogateescape")
                if '"parentSession":' in content.split("\n", 1)[0]:
                    content = round_costs(content)
                elif '{"type":"compaction"' in content:
                    content = "\n".join(round_costs(line) if line.startswith('{"type":"compaction"') else line for line in content.split("\n"))
                texts.append((path.relative_to(folder).as_posix(), content))
        # The names of session files are random, so their content gives the order. A session comes
        # after the one that it names as its parent.
        while texts:
            own = {uuid for name, _ in texts for uuid in re.findall(UUID, name)}

            def order(item: tuple[str, str]) -> tuple[bool, str, str]:
                name, content = item
                waits = any(uuid in own and uuid not in name for uuid in re.findall(UUID, content.split("\n", 1)[0]))
                return waits, normal(name, dict(names), root), normal(content, dict(names), root)

            item = min(texts, key=order)
            texts.remove(item)
            out.append(f"--- {clean(item[0])}\n{clean(item[1])}\n")
        # Children ask beside their parent, so the order of all requests is not fixed.
        for entry in sorted(requests.get(number, []), key=lambda e: (str(e["who"]), int(str(e["nth"])))):
            out.append(clean(f"request {entry['who']} {entry['nth']} {entry['path']} {entry['key']}\n{entry['body']}\n"))
    target.write_text("".join(out), errors="surrogateescape")


if __name__ == "__main__":
    main()
