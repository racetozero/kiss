"""Sources for entity, requirement and architecture diagrams."""

from kinds import kind, label


@kind(
    [
        "erDiagram",
        "erDiagram x",
        "erDiagram\nA",
        "erDiagram\n}",
        "erDiagram\n {",
        "erDiagram\nA {",
        "erDiagram\nA B {",
        "erDiagram\nA {\nint\n}",
        "erDiagram\nA {\n\"x\"\n}",
        "erDiagram\nA {\nint id XX\n}",
        "erDiagram\nA {\nint id PK,FK, UK \"a comment\"\nstring é日 \"\n}",
        'erDiagram\nA { int id PK "c" string name "x"y FK float }\nA {int z}',
        "erDiagram\nA ||--|| B",
        "erDiagram\n||--|| B",
        "erDiagram\nA ||-- B",
        "erDiagram\nA |x--|| B",
        "erDiagram\nA ||--x| B",
        "erDiagram\nA B |o..o{ C D : \"x\"",
        "erDiagram\nA ||--|| A : self\nB }|--|{ C :",
    ]
)
def er(r):
    names = r.sample(["CUSTOMER", "ORDER", "LINE-ITEM", "A", "日本", "DELIVERY_ADDRESS", "x1", "PRODUCT", "B"], r.randint(1, 9))
    lines = ["erDiagram"]
    for n in names:
        if r.random() < 0.5:
            rows = ["%s %s%s%s" % (r.choice(["int", "string", "日付"]), r.choice(["id", "name", "a_long_attribute_name"]), r.choice(["", " PK", " FK, UK", " PK,FK"]), r.choice(["", ' "note"'])) for _ in range(r.randint(0, 4))]
            lines += ["%s {" % n] + ["  " + row for row in rows] + ["}"] if r.random() < 0.8 else ["%s { %s }" % (n, " ".join(rows).replace(",", " "))]
    for _ in range(r.randint(0, 8)):
        lines.append("%s %s%s%s %s%s" % (r.choice(names), r.choice(["||", "|o", "}|", "}o"]), r.choice(["--", ".."]), r.choice(["||", "o|", "|{", "o{"]), r.choice(names), r.choice(["", " : has", ' : "places many of them"', " : 日本"])))
    return "\n".join(lines)


@kind(
    [
        "requirementDiagram",
        "requirementDiagram x",
        "requirementDiagram\nrequirement a {\nid: 1\n}",
        "requirementDiagram\nrequirement a {\ntext: 1\n}",
        "requirementDiagram\nelement a b {\ndocref: 1\n}",
        "requirementDiagram\nrequirement a {\nid: 1\ntext: x",
        "requirementDiagram\nrequirement {\nid: 1",
        "requirementDiagram\nfoo bar {\na - satisfies -> b\na - x -> b",
        "requirementDiagram\na - b",
        "requirementDiagram\n - copies -> b",
        "requirementDiagram\na - COPIES -> b\nnothing",
        "requirementDiagram\nrequirement exactly_twenty_cells {\nid:\ntext:\nrisk: HIGH\nverifymethod: Test\nid: 2\n}",
    ]
)
def requirement(r):
    lines, names = ["requirementDiagram"], []
    for i in range(r.randint(1, 4)):
        names.append(r.choice(["req%d", "test_req_with_a_long_name_%d", "日本%d"]) % i)
        if r.random() < 0.6:
            lines += [r.choice(["requirement", "functionalRequirement", "designConstraint", "performanceRequirement"]) + " " + names[-1] + " {", "  id: %d" % i, "  text: " + label(r) + " " + label(r)]
            if r.random() < 0.6:
                lines.append("  risk: " + r.choice(["low", "High", "none"]))
            if r.random() < 0.6:
                lines.append("  verifymethod: " + r.choice(["test", "Analysis", "x"]))
        else:
            lines += ["element " + names[-1] + " {", "  type: " + label(r)] + (["  docref: " + label(r)] if r.random() < 0.5 else [])
        lines.append("}")
    for _ in range(r.randint(0, 4)):
        lines.append("%s - %s -> %s" % (r.choice(names), r.choice(["contains", "copies", "satisfies", "traces"]), r.choice(names)))
    return "\n".join(lines)


@kind(
    [
        "architecture-beta",
        "architecture-beta\nwhat",
        "architecture-beta\ngroup",
        "architecture-beta\ngroup g(cloud)[G]",
        "architecture-beta\nservice a\nservice b\na -- b\na --> b",
        "architecture-beta\nservice a\n:R -- L:a",
        "architecture-beta\nservice a\na:R -- L:",
        "architecture-beta\nservice a\na:x -- L:a",
        "architecture-beta\nservice a\na:L -- q:a",
        "architecture-beta\nservice a\n--> a",
        "architecture-beta\nservice a\na -->",
        "architecture-beta\ngroup g\nservice a in g\nservice b\nservice c in nowhere\njunction j\na:R -- L:j\nb:R -- L:a\nc:R -- L:b\ng:T -- B:b\nb:T -- B:g",
        "architecture-beta\ngroup g[One]\ngroup g[Two and longer]\nservice a[x] in g\nservice a[longer label] in g\nservice b in g\na:R -- L:b",
        "architecture-beta\nservice __start__g\ngroup g\nservice x in g\n__start__g --> x",
    ]
)
def architecture(r):
    lines, groups, services = [r.choice(["architecture-beta", "architecture"])], [], []
    for i in range(r.randint(0, 3)):
        groups.append("g%d" % i)
        lines.append("  group g%d(cloud)[%s]" % (i, label(r)))
    for i in range(r.randint(1, 8)):
        services.append("s%d" % i)
        lines.append("  service s%d%s%s" % (i, r.choice(["", "(database)", "(disk)[%s]" % label(r)]), " in " + r.choice(groups) if groups and r.random() < 0.7 else ""))
    ends = services + (groups if r.random() < 0.3 else []) + (["gone"] if r.random() < 0.2 else [])
    for _ in range(r.randint(0, 9)):
        lines.append("  %s:%s -- %s:%s" % (r.choice(ends), r.choice("LRTB"), r.choice("LRTB"), r.choice(ends)) if r.random() < 0.7 else "  %s --> %s" % (r.choice(ends), r.choice(ends)))
    return "\n".join(lines)
