"""Writes `../width_table.blood`, `../latex_table.blood` and `../escape_table.blood` from the Rust crates.

Run `python3 gen/tables.py` in `blood/diagrams`. The crates come from the cargo registry, so build
`blood/oracle/rust-diagrams` once before.
"""

import glob
import os
import re
import subprocess

REGISTRY = os.path.expanduser("~/.cargo/registry/src/*/")
HERE = os.path.dirname(os.path.abspath(__file__))


def crate(path):
    return open(glob.glob(REGISTRY + path)[0], encoding="utf-8").read()


def write(name, text):
    with open(os.path.join(HERE, "..", name), "w", encoding="utf-8") as f:
        f.write("/// Written by `gen/tables.py`; do not edit.\nnamespace diagrams\n\n" + text)


def numbers(source, name):
    body = re.search(r"static %s\b[^=]*= (.*?);\n" % name, source, re.S).group(1)
    body = re.sub(r"//.*", "", body)
    return [int(n, 16) for n in re.findall(r"0x([0-9A-Fa-f]+)", body)]


def const(name, kind, values):
    rows = [", ".join(map(str, values[i : i + 16])) for i in range(0, len(values), 16)]
    return "priv const %s: [%s; %d] = [\n    %s\n]\n" % (name, kind, len(values), ",\n    ".join(rows))


def width():
    t = crate("unicode-width-0.2.3/src/gen/tables.rs")
    # The rows that exist only for the `cjk` feature come last.
    out = [
        const("WIDTH_ROOT", "u8", numbers(t, "WIDTH_ROOT")),
        const("WIDTH_MIDDLE", "u8", numbers(t, "WIDTH_MIDDLE")[: 16 * 64]),
        const("WIDTH_LEAVES", "u8", numbers(t, "WIDTH_LEAVES")[: 165 * 32]),
        const("EMOJI_PRESENTATION", "u8", numbers(t, "EMOJI_PRESENTATION_LEAVES")),
    ]
    raw = numbers(t, "NON_TRANSPARENT_ZERO_WIDTHS")
    ranges = [raw[i] | raw[i + 1] << 8 | raw[i + 2] << 16 for i in range(0, len(raw), 3)]
    out.append("/// Pairs of first and last code point, sorted.\n" + const("NON_TRANSPARENT", "u32", ranges))
    props = crate("unicode-width-0.2.3/src/gen/props.rs")
    for leaf, name in [("TEXT_PRESENTATION", "TEXT_PRESENTATION"), ("EMOJI_MODIFIER", "EMOJI_MODIFIER_BASE")]:
        ranges = []
        for high, n in re.findall(r"0x([0-9A-F]+) => &%s_LEAF_(\d+)" % leaf, props):
            ranges += [int(high, 16) << 8 | low for low in numbers(t, "%s_LEAF_%s" % (leaf, n))]
        out.append("/// Pairs of first and last code point, sorted.\n" + const(name, "u32", ranges))
    write("width_table.blood", "\n".join(out))


def unescape(text):
    return re.sub(r"\\(?:u\{([0-9A-Fa-f]+)\}|(.))", lambda m: chr(int(m[1], 16)) if m[1] else m[2], text)


def latex():
    source = crate("mdwright-latex-0.1.3/src/registry.rs")
    table = re.search(r"const COMMANDS: .*?= &\[(.*?)\n\];", source, re.S).group(1)
    atoms = {"Symbol", "Greek", "BinaryOperator", "Relation", "Arrow", "Delimiter", "LargeOperator", "Function"}
    seen, symbols, silent, environments = set(), [], [], []
    for kind, args in re.findall(r"CommandEntry::(\w+)\((.*?)\n?\s*\),", table, re.S):
        texts = re.findall(r'"((?:[^"\\]|\\.)*)"', args)
        category = re.search(r"CommandCategory::(\w+)", args).group(1)
        name = texts[0]
        if name in seen:
            continue
        seen.add(name)
        if kind == "direct":
            assert category in atoms, name
            symbols.append((name, unescape(texts[1]), texts[2] != name))
        elif kind == "no_output" and name.isalpha():
            silent.append(name)
        elif kind == "parsed" and category == "Environment":
            environments.append(name)
    print(len(symbols), "symbols; silent:", silent, "environments:", environments)
    escape = lambda s: s.replace("\\", "\\\\").replace('"', '\\"').replace("$", "$$")
    rows = ["    Symbol { name: \"%s\", text: \"%s\", alias: %s }" % (n, escape(t), str(a).lower()) for n, t, a in sorted(symbols)]
    out = "/// TeX commands with one Unicode form, sorted by name. `alias` marks a second name for another command.\n"
    out += "priv const SYMBOLS: [Symbol; %d] = [\n%s\n]\n" % (len(rows), ",\n".join(rows))
    for name in ["SUPERSCRIPTS", "SUBSCRIPTS"]:
        body = re.search(r"const %s: .*?= &\[(.*?)\n\];" % name, source, re.S).group(1)
        pairs, known = [], set()
        for a, b in re.findall(r"\('(.)', '(.)'", body):
            if a not in known:
                known.add(a)
                pairs += [ord(a), ord(b)]
        assert len(pairs) == 2 * body.count("\n  "), name
        out += "\n/// Pairs of a character and its small form.\n" + const(name, "u32", pairs)
    write("latex_table.blood", out)


def escapes():
    oracle = os.path.join(HERE, "../../oracle/rust-diagrams/target/release/diagrams-oracle")
    ranges = lambda mode: subprocess.run([oracle, mode], capture_output=True, check=True, text=True).stdout.split()
    out = "/// Characters above ASCII that Rust's `{:?}` escapes: pairs of first and last, sorted.\n" + const("ESCAPED", "u32", ranges("escapes"))
    out += "\n/// Upper case letters without a lower case form, and the opposite: pairs of first and last, sorted.\n"
    write("escape_table.blood", out + const("ODD_CASE", "u32", ranges("odd-case")))


width()
latex()
escapes()
