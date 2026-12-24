"""Sources for the kinds that plot numbers or cells."""

from kinds import kind, label
from kinds_lines import number


@kind(
    [
        "quadrantChart",
        "quadrantChart x",
        "quadrantChart\nx-axis  --> High\ny-axis Low -->",
        "quadrantChart\n: [0.1, 0.2]",
        "quadrantChart\na: [0.1, 0.2",
        "quadrantChart\na: [0.1 0.2]",
        "quadrantChart\na: [x , 0.2]",
        "quadrantChart\na: [0.1,  y]",
        "quadrantChart\na: [1.1, 0]",
        "quadrantChart\na: [NaN, 0]",
        "quadrantChart\na: [0, -inf]",
        "quadrantChart\na: [0, 0]\nb: [1, 1]\nc: [0.5, 0.5]\nd: [0, 1]\ne: [1, 0]\nf: [-0, 0.4999]",
        "quadrantChart\ntitle T\nx-axis only\ny-axis only\nquadrant-1 " + "long " * 12 + "\nquadrant-2 " + "long " * 12 + "\n" + "name " * 20 + ": [0.4, 0.4]",
    ]
)
def quadrant(r):
    lines = ["quadrantChart"] + (["title " + label(r)] if r.random() < 0.7 else [])
    for axis in ["x-axis", "y-axis"]:
        if r.random() < 0.7:
            lines.append("%s %s" % (axis, r.choice(["Low Reach --> High Reach", label(r), "日本 --> 高い"])))
    for q in range(1, 5):
        if r.random() < 0.6:
            lines.append("quadrant-%d %s" % (q, label(r)))
    for _ in range(r.randint(0, 9)):
        lines.append("%s: [%s, %s]" % (label(r), r.choice(["0.3", "%.4f" % r.random(), "0.125", "1", "0"]), "%.3f" % r.random()))
    return "\n".join(lines)


@kind(
    [
        "sankey-beta",
        "sankey-beta\na,b",
        "sankey-beta\na,b,c",
        "sankey-beta\na,b,0",
        "sankey-beta\na,b,-1.5e3",
        "sankey-beta\na,b,inf",
        "sankey-beta\n,b,1",
        'sankey-beta\na,"",1',
        "sankey-beta\n\"a,%%b\" , 'c' ,1 %% x\n\"q,1,2",
        "sankey-beta\na,b,1e300\nb,c,0.04",
        "%% c\nsankey x\na\t,b\x07c,3",
    ]
)
def sankey(r):
    names = ["Coal", "Gas", "Electric power", "日本", "Homes", '"Industry, heavy"', "'Losses'"]
    return "\n".join(["sankey-beta", ""] + ["%s,%s,%s" % (r.choice(names), r.choice(names + [label(r).replace(",", "")]), number(r)) for _ in range(r.randint(1, 10))])


@kind(
    [
        "xychart-beta",
        "xychart-beta horizontal\nbar [1, 2]",
        "xychart-beta\nx-axis [a, b]\nbar [1]",
        "xychart-beta\nx-axis [a, b]\nline [1]",
        "xychart-beta\nx-axis a",
        "xychart-beta\nx-axis [a",
        "xychart-beta\nx-axis ][",
        "xychart-beta\ny-axis \"a 1 --> 2",
        "xychart-beta\ny-axis 1 --> x",
        "xychart-beta\ny-axis y --> 1",
        "xychart-beta\ny-axis 2 --> 1.5",
        "xychart-beta\nbar 1",
        "xychart-beta\nbar [1, x]",
        "xychart-beta\nbar []\nline []\nx-axis []",
        "xychart-beta\ny-axis \"\" 0 --> 1\nx-axis 5 --> 9.5\nbar [0.5]",
        "xychart-beta\ny-axis -5 --> 1e18\nbar [1, 2, 1e18, -9, 5e17]",
        "xychart-beta\nx-axis [a, b, c]\ny-axis 0 --> 3\nline [NaN, inf, -inf]",
    ]
)
def xychart(r):
    n = r.randint(1, 14)
    lines = ["xychart-beta"] + (['title "%s"' % label(r)] if r.random() < 0.7 else [])
    lines.append(r.choice(["x-axis [%s]" % ", ".join(r.choice(["jan", "feb", "日", '"long name"']) for _ in range(n)), "x-axis 1 --> 10", 'x-axis "Name" 0.5 --> 99.25', ""]))
    low, high = r.choice([(0, 100), (-50, 50), (0, 1), (4000, 11000), (0.5, 2.25)])
    if r.random() < 0.9:
        lines.append("y-axis %s%s --> %s" % (r.choice(["", '"Revenue" ']), low, high))
    values = lambda: "[%s]" % ", ".join("%.2f" % r.uniform(low - 1, high + 1) for _ in range(n))
    if r.random() < 0.7:
        lines.append("bar " + values())
    if r.random() < 0.7:
        lines.append("line " + values())
    return "\n".join(line for line in lines if line)


@kind(
    [
        "block-beta",
        "block-beta\ncolumns 0",
        "block-beta\ncolumns x",
        "block-beta\ncolumns 18446744073709551616",
        "block-beta\ncolumns 100000\na b c",
        "block-beta\na --> b",
        "block-beta\n--> b",
        "block-beta\na -->",
        "block-beta\na -->|x",
        "block-beta\na -->|x| ",
        "block-beta\ncolumns 3\na:2 b\nc:9 d\nblock:x\ne\nend\nf[\"q\" r[s]t u:0 :v\na --> b\nb --> a\na --> c\nc -->|up| a\na --> a\nf --> zz",
        "block-beta\ncolumns 2\na[日本語] b\na --> b\na c\nb --> c",
    ]
)
def block(r):
    lines, names = ["block-beta"], []
    if r.random() < 0.8:
        lines.append("  columns %d" % r.randint(1, 6))
    for i in range(r.randint(1, 5)):
        row = []
        for k in range(r.randint(1, 4)):
            names.append(r.choice(["a", "b", "n"]) + str(len(names)))
            row.append(names[-1] + r.choice(["", '["%s"]' % label(r), "[%s]" % label(r)]) + r.choice(["", "", ":2", ":3"]))
        lines.append("  " + " ".join(row))
    for _ in range(r.randint(0, 7)):
        lines.append("  %s -->%s %s" % (r.choice(names), r.choice(["", "", "|yes|"]), r.choice(names)))
    return "\n".join(lines)


@kind(
    [
        "packet-beta",
        "packet-beta\ntitle X",
        "packet-beta\n0: \"a",
        "packet-beta\n0: 'a",
        "packet-beta\n0-x: a",
        "packet-beta\n0x-4: a",
        "packet-beta\n0x: a",
        "packet-beta\n4294967296: a",
        "packet-beta\n5-3: a",
        "packet-beta\n0-5: a\n3-9: b",
        "packet-beta\n+1: a\n100-140: \"Late\"\n0: 'one'",
        "packet\ntitle\tT\n0-15: \"Source Port\"\n16-31: \"Destination Port\"\n32-63: \"Sequence Number\"\n64-127: Long\n129: x",
    ]
)
def packet(r):
    lines, bit = [r.choice(["packet-beta", "packet"])] + (["title " + label(r)] if r.random() < 0.5 else []), r.choice([0, 0, 3])
    for _ in range(r.randint(1, 10)):
        size = r.choice([1, 4, 8, 16, 32, 40, r.randint(1, 20)])
        lines.append(('%d-%d: "%s"' % (bit, bit + size - 1, label(r))) if size > 1 or r.random() < 0.5 else '%d: "%s"' % (bit, label(r)))
        bit += size + r.choice([0, 0, 0, 5])
    return "\n".join(lines)
