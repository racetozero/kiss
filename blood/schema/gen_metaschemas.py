"""Writes metaschemas.blood from the meta-schemas that the crate `referencing` bundles.

    uv run python schema/gen_metaschemas.py ~/.cargo/registry/src/*/referencing-0.64.1/metaschemas

Titles, descriptions and defaults change no answer, so they are left out.
"""

import json
import sys
from pathlib import Path

DRAFTS: list[tuple[str, str, list[str]]] = [
    ("D4", "http://json-schema.org/draft-04/schema", ["draft4.json"]),
    ("D6", "http://json-schema.org/draft-06/schema", ["draft6.json"]),
    ("D7", "http://json-schema.org/draft-07/schema", ["draft7.json"]),
    (
        "D2019",
        "https://json-schema.org/draft/2019-09/",
        ["schema", "applicator", "content", "core", "format", "meta-data", "validation"],
    ),
    (
        "D2020",
        "https://json-schema.org/draft/2020-12/",
        [
            "schema",
            "core",
            "applicator",
            "unevaluated",
            "validation",
            "meta-data",
            "format-annotation",
            "format-assertion",
            "content",
        ],
    ),
]


def without_notes(value: object, holds_names: bool = False) -> object:
    if isinstance(value, dict):
        return {
            key: without_notes(child, key in ("properties", "definitions", "$defs"))
            for key, child in value.items()
            if holds_names or key not in ("title", "description", "default", "$comment")
        }
    if isinstance(value, list):
        return [without_notes(child) for child in value]
    return value


def main() -> None:
    root: Path = Path(sys.argv[1])
    out: list[str] = [
        "/// The meta-schemas of every draft. Written by gen_metaschemas.py; do not edit.",
        "namespace schema",
        "",
        "/// The address and the text of each document that describes `draft`, the main one first.",
        "fn meta_schemas(draft: Draft) -> Vec<(str, str)> {",
        "    match draft {",
    ]
    for draft, base, names in DRAFTS:
        rows: list[str] = []
        for name in names:
            if name.endswith(".json"):
                path, uri = root / name, base
            else:
                year: str = base.rstrip("/").rsplit("/", 1)[1]
                part: str = name if name == "schema" else f"meta/{name}"
                path, uri = root / f"draft{year}" / f"{part}.json", base + part
            text: str = json.dumps(without_notes(json.loads(path.read_text())), separators=(",", ":"))
            quoted: str = text.replace("\\", "\\\\").replace('"', '\\"').replace("$", "$$")
            rows.append(f'            ("{uri}", "{quoted}"),')
        # A schema of an unknown draft is read as the newest one.
        out += [f"        .{draft}{' | .Unknown' if draft == 'D2020' else ''} => [", *rows, "        ]"]
    out += ["    }", "}", ""]
    Path(__file__).with_name("metaschemas.blood").write_text("\n".join(out))


main()
