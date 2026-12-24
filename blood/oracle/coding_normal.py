#!/usr/bin/env python3
"""Copy a tree of oracle results with random ids and the time of the run replaced by stable names.

    python3 blood/oracle/coding_normal.py FROM_DIR TO_DIR

The names count from the first appearance in each case, so two trees are equal only when the same
ids are in the same places.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

UUID = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
PATTERN = re.compile(
    rf"(?P<file>\d{{4}}-\d\d-\d\d-\d\d-\d\d-\d\d)_(?={UUID})"
    rf"|(?P<uuid>{UUID})"
    r"|(?P<stamp>20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z)"
    r'|(?P<ms>"timestamp":1[789]\d{11})'
    r'|(?P<id>"[0-9a-f]{8}")'
)


def normal(text: str, names: dict[str, str], root: str) -> str:
    def name(match: re.Match[str]) -> str:
        kind = match.lastgroup or ""
        if kind in ("file", "stamp", "ms"):
            return kind.upper() + ("_" if kind == "file" else "")
        return names.setdefault(match.group(), f"<{kind}{len(names)}>")

    return PATTERN.sub(name, text.replace(root, "ROOT"))


def main() -> None:
    source, target = Path(sys.argv[1]), Path(sys.argv[2])
    out: list[str] = []
    names: dict[str, str] = {}
    # What the program printed, one case after the other, with fresh names in each.
    for case in (source / "stdout").read_text(errors="surrogateescape").split("case ")[1:]:
        number = case.split("\n", 1)[0]
        names = {}
        out.append(normal(f"case {case}", names, str(source)))
        folder = source / "files" / number
        texts: list[tuple[str, str]] = []
        for path in folder.rglob("*"):
            if path.is_file():
                texts.append((path.relative_to(folder).as_posix(), path.read_text(errors="surrogateescape")))
        # The names of the files are random too: sort by what is in them. A file comes after the one
        # that it was forked from, so that forks with the same entries have an order too.
        while texts:
            own = {uuid for name, _ in texts for uuid in re.findall(UUID, name)}
            waits = {name: any(uuid in own and uuid not in name for uuid in re.findall(UUID, text.split("\n", 1)[0])) for name, text in texts}
            name, text = min(texts, key=lambda item: (waits[item[0]], normal(item[1], dict(names), str(source))))
            texts.remove((name, text))
            out.append(f"--- {normal(name, names, str(source))}\n{normal(text, names, str(source))}\n")
    target.write_text("".join(out), errors="surrogateescape")


if __name__ == "__main__":
    main()
