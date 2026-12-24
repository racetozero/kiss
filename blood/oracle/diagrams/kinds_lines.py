"""Sources for the kinds that are drawn line by line."""

from kinds import kind, label


def number(r):
    return r.choice(["1", "10", "42.5", "0.001", "3.14159265", "100000", "1e3", "7.", ".5", "1000000000000000000", "0.125", str(r.randint(1, 500)), "%.3f" % (r.random() * 100)])


@kind(
    [
        "pie",
        "pie title",
        "pie showData title X\n\"a\" : 1",
        "pie foo",
        "pie\nx",
        'pie\n"a',
        'pie\n"a" 1',
        'pie\n"a" : x',
        'pie\n"a" : 0',
        'pie\n"a" : -0.0000001',
        'pie\n"a" : -1e22',
        'pie\n"a" : inf',
        'pie\n"a" : -nan',
        'pie showData\n"a" : 1e300\n"b" : 1e-9\n"c" : 123456789012345680',
        'pie showData\n"a" : 49\n"b" : 351\n"c": 0.0000005',
    ]
)
def pie(r):
    lines = [r.choice(["pie", "pie showData", "pie title Some pets", "pie showData title 日本 pets", "PIE ShowData"])]
    return "\n".join(lines + ['  "%s" : %s' % (label(r), number(r)) for _ in range(r.randint(1, 8))])


@kind(
    [
        "journey",
        "journey x",
        "journey\nx",
        "journey\n: 5: Me",
        "journey\nx: y: Me",
        "journey\nx: 6: Me",
        "journey\nx: -2147483648: Me",
        "journey\nx: -2147483649: Me",
        "journey\nx: +3",
        "journey\nx: 3:",
        "journey\nx: 3: , ,",
        "journey\nx: 3: a:b, c",
        "journey\nsection One\ntitle Late\nsection Two\nx: 1: a",
    ]
)
def journey(r):
    lines = ["journey"] + (["title " + label(r)] if r.random() < 0.7 else [])
    for _ in range(r.randint(1, 4)):
        if r.random() < 0.7:
            lines.append("section " + label(r))
        lines += ["  %s: %d: %s" % (label(r), r.randint(1, 5), r.choice(["Me", "Me, Cat", "日本, x"])) for _ in range(r.randint(0, 4))]
    return "\n".join(lines)


@kind(["timeline", "timeline x", "timeline\n: x", "timeline\n2001", "timeline\n2001 :", "timeline\ntitle T\nsection S\naccTitle: x\n2001 : a : b :: c", "timeline\nsection S\nsection " + "long " * 20])
def timeline(r):
    lines = ["timeline"] + (["title " + label(r)] if r.random() < 0.7 else [])
    for _ in range(r.randint(1, 4)):
        if r.random() < 0.6:
            lines.append("section " + label(r))
        lines += ["  %s : %s" % (r.choice(["2001", "Q1 2020", "日本", "x"]), " : ".join(label(r) for _ in range(r.randint(1, 4)))) for _ in range(r.randint(0, 4))]
    return "\n".join(lines)


@kind(
    [
        "mindmap",
        "mindmap x",
        "mindmap\n a b(c)",
        "mindmap\n()",
        "mindmap\nroot((R))\n  A\n B\n   C\nother\n  D",
        "mindmap\n\troot\n\t\tid)cloud(\n\t\tid))bang((\n\t\tid{{hex}}\n  ::icon(x)\n\t\t\t(((x)))",
        "mindmap\nr\n" + "\n".join(" " * i + "x%d" % i for i in range(1, 40)),
    ]
)
def mindmap(r):
    lines = ["mindmap", "  " + r.choice(["root((%s))", "%s", "id[%s]"]) % label(r)]
    depth = 1
    for _ in range(r.randint(0, 14)):
        depth = r.randint(1, min(depth + 1, 6))
        lines.append("  " * (depth + 1) + r.choice(["%s", "%s", "[%s]", "a(%s)", "b))%s((", "{{%s}}", "a b[%s]"]) % label(r))
    return "\n".join(lines)


@kind(
    [
        "gantt",
        "gantt x",
        "gantt\ntitle T",
        "gantt\ntitle T\nsection S",
        "gantt\nx",
        "gantt\n: 3d",
        "gantt\nx:",
        "gantt\nx: done",
        "gantt\nx: 3",
        "gantt\nx: ad",
        "gantt\nx: 0d",
        "gantt\nx: 9223372036854775808d",
        "gantt\nx: a b, 3d",
        "gantt\nx: 2024-02-30, 3d",
        "gantt\nx: a-b, 2024-02-30, 3d",
        "gantt\nx: a, 2024-02-30, 3d",
        "gantt\nx: a, b, 3d",
        "gantt\nx: a, b, c, 3d",
        "gantt\nx: after q, 3d",
        "gantt\nx: a, 2024-01-01, 3d\ny: a, 2w",
        "gantt\ndateFormat DD-MM",
        "gantt\nx: 3d\ny: 36h",
        "gantt\naxisFormat %b %d\nx: 0000-01-01, 1d\ny: 9999-12-31, 9d",
        "gantt\nx: 2024-01-01, +5d\ny: crit, After x, 1d",
    ]
)
def gantt(r):
    lines = ["gantt"] + (["title " + label(r)] if r.random() < 0.7 else []) + ["dateFormat YYYY-MM-DD"]
    if r.random() < 0.5:
        lines.append("axisFormat " + r.choice(["%b %d", "%Y-%m-%d", "%m/%d", "%d", "%H"]))
    ids, count = [], 0
    for _ in range(r.randint(1, 4)):
        if r.random() < 0.7:
            lines.append("section " + label(r))
        for k in range(r.randint(1, 4)):
            count += 1
            tag = r.choice(["", "", "done, ", "crit, active, "])
            name = "t%d" % count if r.random() < 0.7 else ""
            fixed = k == 0 or not ids or r.random() < 0.4
            start = "2024-%02d-%02d" % (r.randint(1, 12), r.randint(1, 28)) if fixed else r.choice(["", "after " + r.choice(ids)])
            lines.append("  %s :%s%s%s%s" % (label(r), tag, name + ", " if name else "", start + ", " if start else "", r.choice(["3d", "2w", "30h", "1d", "%dd" % r.randint(1, 200)])))
            if name:
                ids.append(name)
    return "\n".join(lines)


@kind(
    [
        "gitGraph",
        "gitGraph LR:\ncommit",
        "gitgraph\ncommit",
        "gitGraph\nbranch",
        "gitGraph\ncheckout",
        "gitGraph\nmerge",
        "gitGraph\ncheckout x",
        "gitGraph\nmerge x",
        "gitGraph\nbranch dev\ncheckout main\nmerge dev",
        "gitGraph\ncherry-pick",
        'gitGraph\ncommit id: "a"\ncherry-pick id: "b"',
        'gitGraph\ncommit id: "a" tag: "v1"\nbranch dev\ncommit\nbranch dev\ncherry-pick id:"a"\nmerge main\nmerge dev',
        "gitGraph\nbranch a\nbranch b\nbranch c\ncommit\ncheckout main\nmerge c\ncheckout b\nmerge c",
    ]
)
def gitgraph(r):
    lines, branches, used = ["gitGraph", "commit"], ["main"], {"main"}
    current = "main"
    for _ in range(r.randint(1, 14)):
        k = r.random()
        if k < 0.5:
            lines.append(r.choice(["commit", 'commit id: "%s"' % label(r), 'commit tag: "v1.0"', 'commit id: "x%d" tag: "日本"' % len(lines)]))
            used.add(current)
        elif k < 0.65:
            current = r.choice(["dev", "feature/long-name", "日本", "b%d" % len(branches)])
            lines.append("branch " + current)
            branches.append(current)
        elif k < 0.8:
            current = r.choice(branches)
            lines.append("checkout " + current)
        elif k < 0.95:
            lines.append("merge " + r.choice(sorted(used)))
            used.add(current)
        else:
            lines.append('cherry-pick id: "c0"')
            used.add(current)
    return "\n".join(lines)
