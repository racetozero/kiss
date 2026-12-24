"""Mermaid sources for the oracle: every diagram text in the crate's sources and tests, some written by
hand, and seeded random ones for each kind."""

import functools
import glob
import os
import re

import kinds
import kinds_boxes  # noqa: F401
import kinds_charts  # noqa: F401
import kinds_lines  # noqa: F401
import kinds_tables  # noqa: F401

CRATE = os.path.expanduser("~/.cargo/registry/src/*/mermaid-text-0.58.0/")
WIDTHS = [24, 40, 60, 80, 120, 200]

KINDS = {
    "graph": "flowchart",
    "flowchart": "flowchart",
    "sequencediagram": "sequence",
    "statediagram": "state",
    "statediagram-v2": "state",
    "pie": "pie",
    "erdiagram": "er",
    "classdiagram": "class",
    "journey": "journey",
    "gantt": "gantt",
    "timeline": "timeline",
    "gitgraph": "gitgraph",
    "mindmap": "mindmap",
    "quadrantchart": "quadrant",
    "requirementdiagram": "requirement",
    "sankey-beta": "sankey",
    "sankey": "sankey",
    "xychart-beta": "xychart",
    "xychart": "xychart",
    "block-beta": "block",
    "block": "block",
    "architecture-beta": "architecture",
    "architecture": "architecture",
    "packet-beta": "packet",
    "packet": "packet",
}


def unescape(text):
    text = re.sub(r"\\\r?\n\s*", "", text)
    simple = {"n": "\n", "t": "\t", "r": "\r", "0": "", "\\": "\\", '"': '"', "'": "'"}

    def one(m):
        if m[1]:
            return chr(int(m[1], 16))
        if m[2]:
            return chr(int(m[2], 16))
        return simple.get(m[3], m[3])

    return re.sub(r"\\(?:u\{([0-9a-fA-F]+)\}|x([0-9a-fA-F]{2})|(.))", one, text, flags=re.S)


def literals(rust):
    """The string literals of a Rust source file."""
    pattern = r"""//[^\n]*|'(?:\\.[^']*|[^\\'])'|(r(\#*)"(.*?)"\2)|"((?:[^"\\]|\\.)*)\""""
    for m in re.finditer(pattern, rust, re.S):
        if m[1]:
            yield m[3]
        elif m[4] is not None:
            yield unescape(m[4])


def kind_of(source):
    for line in source.split("\n"):
        line = line.strip()
        if line and not line.startswith("%%"):
            return KINDS.get(re.split(r"[\s]", line)[0].lower())
    return None


@functools.cache
def crate_sources():
    out = {}
    files = glob.glob(CRATE + "src/**/*.rs", recursive=True) + glob.glob(CRATE + "tests/*.rs") + glob.glob(CRATE + "examples/*.rs")
    texts = []
    for f in sorted(files):
        texts += literals(open(f, encoding="utf-8").read())
    for f in sorted(glob.glob(CRATE + "tests/regression_corpus/sources/*")):
        texts.append(open(f, encoding="utf-8").read())
    for text in texts:
        kind = kind_of(text)
        if kind and "\0" not in text and text not in out.setdefault(kind, []):
            out[kind].append(text)
    return out


label = kinds.label


def flowchart(r):
    names = ["n%d" % i for i in range(r.randint(1, 9))]
    shapes = ["%s", "[%s]", "(%s)", "{%s}", "((%s))", "([%s])", "[[%s]]", "[(%s)]", "{{%s}}", ">%s]", "[/%s/]", "[\\%s\\]", "[/%s\\]", "[\\%s/]", "(((%s)))", '["%s"]']
    arrows = ["-->", "---", "-.->", "==>", "--o", "--x", "<-->", "-.-", "===", "-- %s -->", "-->|%s|", "-. %s .->", "== %s ==>", '-->|"%s"|', "---|%s|"]
    plain = r.random() < 0.4

    def node(n):
        shape = "%s" if r.random() < 0.6 else ("[%s]" if plain else r.choice(shapes))
        text = label(r) if r.random() < 0.8 else "a<br/>" + label(r)
        return n if shape == "%s" else n + shape % text

    def arrow():
        a = r.choice(arrows[:1] if plain and r.random() < 0.6 else arrows)
        return a % r.choice(["yes", "no", "on error", "retry the request", "日本"]) if "%s" in a else a

    def edges(count, names, indent):
        out = []
        for _ in range(count):
            line = node(r.choice(names))
            for _ in range(r.randint(1, 2) if r.random() < 0.8 else 0):
                line += " " + arrow() + " " + node(r.choice(names))
                if r.random() < 0.08:
                    line += " & " + node(r.choice(names))
            out.append(indent + line)
        return out

    lines = [r.choice(["graph", "flowchart"]) + " " + r.choice(["LR", "TD", "TB", "RL", "BT", "LR", "TD"])]
    lines += edges(r.randint(1, 10), names, "  ")
    if r.random() < 0.45:
        for s in range(r.randint(1, 3)):
            lines.append("  subgraph s%d%s" % (s, r.choice(["", "[%s]" % label(r)])))
            if r.random() < 0.4:
                lines.append("    direction " + r.choice(["LR", "TB", "RL", "BT"]))
            lines += edges(r.randint(1, 3), r.sample(names, r.randint(1, len(names))) + ["m%d" % s], "    ")
            if r.random() < 0.35:
                lines.append("    subgraph i%d" % s)
                lines += edges(r.randint(1, 2), ["p%d" % s, "q%d" % s, r.choice(names)], "      ")
                lines.append("    end")
            lines.append("  end")
        lines += edges(r.randint(0, 2), names + ["m0"], "  ")
    if r.random() < 0.1:
        lines.append('  click n0 "https://example.com/a"')
    if r.random() < 0.1:
        lines.append("  style n0 fill:#fff")
    return "\n".join(lines)


def state(r):
    names = ["Idle", "Busy", "Done", "Error", "Größe", "s1", "s2"][: r.randint(1, 7)]

    def block(names, depth, scope):
        out = []
        for _ in range(r.randint(1, 5)):
            kind = r.random()
            end = lambda star: "[*]" if r.random() < 0.2 else (r.choice(["<<choice>>", "Busy:::hot"]) if r.random() < 0.06 else r.choice(names))
            if kind < 0.65:
                out.append(end(0) + " --> " + end(1) + (r.choice([" : go", ": on failure", " : a longer label here"]) if r.random() < 0.4 else ""))
            elif kind < 0.72:
                out.append('state "%s" as %s' % (label(r), r.choice(names)))
            elif kind < 0.78:
                out.append("%s : %s" % (r.choice(names), label(r)))
            elif kind < 0.84:
                out.append("state f%d%d %s" % (depth, r.randint(0, 1), r.choice(["<<fork>>", "<<join>>", "<<choice>>"])))
                names = names + [out[-1].split()[1]]
            elif kind < 0.90:
                out.append("note %s %s : %s" % (r.choice(["left of", "right of", "over"]), r.choice(names), label(r)))
            elif depth < 2:
                name = "%sC%d" % (scope, len(out))
                out.append("state %s {" % (name if r.random() < 0.7 else '"%s" as %s' % (label(r), name)))
                if r.random() < 0.4:
                    out.append("  direction " + r.choice(["LR", "TB", "RL", "BT"]))
                out += ["  " + line for line in block([name.lower() + "a", name.lower() + "b", r.choice(names)], depth + 1, name)]
                out.append("}")
                names = names + [name]
        return out

    lines = [r.choice(["stateDiagram-v2", "stateDiagram-v2", "stateDiagram"])]
    if r.random() < 0.6:
        lines.append("  direction " + r.choice(["LR", "TB", "RL", "BT", "TB"]))
    return "\n".join(lines + ["  " + line for line in block(names, 0, "")])


HAND = {
    "state": [
        "stateDiagram-v2\n[*] --> A\nA --> [*]",
        "stateDiagram-v2\n[*] --> [*]",
        "stateDiagram-v2",
        "stateDiagram-v2\nA --> B\n}",
        "stateDiagram-v2\nstate X {\nA --> B",
        "stateDiagram-v2\nstate {\n}",
        'stateDiagram-v2\nstate "Q" {\n}',
        "stateDiagram-v2\nwhat is this",
        "stateDiagram-v2\nstate X {\n[*] --> A\nA --> [*]\n}\n[*] --> X\nX --> [*]\nX --> Y : done",
        "stateDiagram-v2\nstate X {\nstate Y {\n[*] --> A\n}\n}\nX --> Y\nY --> Z",
        "stateDiagram-v2\ndirection LR\nstate f <<fork>>\nA --> f\nf --> B\nf --> C\nstate j <<join>>\nB --> j\nC --> j\nj --> [*]",
        "stateDiagram-v2\nA --> B\nnote right of A\nfirst\nsecond\nend note\nB --> C",
        'stateDiagram-v2\nstate "a\\nb" as x\nx --> y : l1\ny:::cls --> z\nclick x "https://a.b"',
    ],
    "flowchart": [
        "graph LR\n  A --> B",
        "graph TD\nA",
        "graph",
        "graph XX\nA-->B",
        "graph  LR\nA-->B",
        "flowchart LR\n  A[/] --> B[\\]",
        "graph LR; A-->B; B-->C",
        "graph TD\nA-->A",
        "graph LR\nA-->A",
        "graph RL\nA[x]-->A\nA-->B",
        "graph BT\nA-->A\nB-->A",
        "graph LR\nA-->B\nA-->B\nA-->B",
        "graph TD\nA-->|one|B\nA-->|two|B\nB-->|three|A",
        "graph LR\nA-->|one|B\nA-->|two|B\nB-->|three|A",
        "graph LR\nsubgraph A\nx-->y\nend\nA-->z",
        "graph LR\nsubgraph one\ndirection TB\na-->|long label|b\na-->|other|b\nend\nsubgraph two\nc-->d\nend\none-->two\nb-->c",
        "graph TD\nsubgraph\na\nend",
        "graph TD\nend\nA-->B",
        "graph TD\nsubgraph X\nA-->B",
        "graph LR\nA[a\"b] --> B[\"x;y\"]",
        "graph LR\nA(\"open\nB-->C",
        "graph LR\nA-->",
        "graph LR\n-->B",
        "graph LR\nA & B --> C & D",
        "graph LR\nA & --> C",
        "graph TD\n%% comment (\nA-->B %% trailing",
        "graph LR\nA:::red-->B:::blue:::green\nclassDef red fill:#f00",
        "graph LR\nA-->|a|b|c|B",
        "graph LR\nA-- text -->B-- more text -->C",
        'graph LR\nclick A "https://x.y"\nA[e\u0301x]-->B[👩‍👩‍👧]',
        "",
        "   \n\n%% only a comment",
        "this is not mermaid",
        "GRAPH lr\nA-->B",
        "graph LR\n" + "\n".join("A%d --> A%d" % (i, i + 1) for i in range(30)),
        "graph TD\n" + "\n".join("R --> A%d" % i for i in range(20)),
        "graph LR\n" + "\n".join("A%d --> B%d" % (i, j) for i in range(5) for j in range(5)),
        "graph LR\nA[one two three four five six seven eight nine ten eleven twelve thirteen]-->B[Supercalifragilisticexpialidocious and more]\nB-->C[the end of the line]",
    ],
}

HAND.update(kinds.HAND)
RANDOM = {"flowchart": flowchart, "state": state, **kinds.RANDOM}


def sources(kind, r, count):
    out = HAND.get(kind, []) + crate_sources().get(kind, [])
    if kind in RANDOM:
        out = out + [RANDOM[kind](r) for _ in range(count)]
    return out


def group(kind):
    return lambda r, count: [("mermaid", w, s) for s in sources(kind, r, count) for w in WIDTHS]


GROUPS = {kind: group(kind) for kind in dict.fromkeys(list(HAND) + list(RANDOM))}
