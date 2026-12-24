"""Hand-written and random sources for the kinds with their own layout."""

HAND, RANDOM = {}, {}

WORDS = ["A", "Start", "Load data", "Check", "Save to disk", "End", "Retry later", "Größe", "日本語", "x", "User input", "A very long label that goes on and on for a while", "cache, store and log", "ok?"]


def label(r):
    return r.choice(WORDS)


def kind(hand):
    def add(f):
        HAND[f.__name__.strip("_")] = hand
        RANDOM[f.__name__.strip("_")] = f
        return f

    return add


@kind(
    [
        "sequenceDiagram",
        "sequenceDiagram\nA->>B: hi\nend",
        "sequenceDiagram\nA->>B: hi\nloop x",
        "sequenceDiagram\nrect rgba(1,2,3,0.5)\nloop x\nA->>B: x",
        "sequenceDiagram\nloop x\nelse y\nend",
        "sequenceDiagram\nrect rgb(1,2,3)\nelse y\nend",
        "sequenceDiagram\nelse y",
        "sequenceDiagram\nA->>B: hi\ndeactivate B",
        "sequenceDiagram\nactivate C\nA->>B: hi\nactivate B\nB-->>A: x\ndeactivate B",
        "sequenceDiagram\nend note",
        'sequenceDiagram\nwhat "is" this\té́ ​',
        "sequenceDiagram\nbox Team\nA->>B: x",
        "sequenceDiagram\nparticipant A as \nA->>A: self",
        "sequenceDiagram\nA->>+B: a\nB->>+B: b\nB-->>-B: c\nB-->>-A: d\nnote over A,Zed: gone\nnote left of A: at the left edge of everything",
        "sequenceDiagram\nweb-xhr->>api: x\nA<<-->>B: both\nA-xB: lost\nA-)B: async",
        "sequenceDiagram\nloop empty\nend\nA->>B: x\nopt none\nend",
    ]
)
def sequence(r):
    names = r.sample(["Alice", "Bob", "Carol", "db", "日本", "A long name here", "x"], r.randint(1, 5))
    lines = ["sequenceDiagram"]
    if r.random() < 0.3:
        lines.append(r.choice(["autonumber", "autonumber 5", "autonumber off"]))
    if r.random() < 0.2:
        lines.append("box %s" % r.choice(["Team", "rgb(1,2,3) Team", "#abc", "Aqua Group", '"Quoted one"', "rgba(1,2,3,0.5)"]))
        lines += ["participant " + n for n in names[:2]] + ["end"]
    for n in names:
        if r.random() < 0.4:
            lines.append(r.choice(["participant", "actor"]) + " " + (n if r.random() < 0.5 else "%s as %s" % (n, label(r))))
    who = lambda: r.choice(names)
    on = []

    def body(depth):
        out = []
        for _ in range(r.randint(1, 5)):
            k = r.random()
            if k < 0.6:
                a, b = who(), who()
                mark = ""
                if r.random() < 0.15:
                    mark = "+"
                    on.append(b)
                elif a in on and r.random() < 0.6:
                    mark = "-"
                    on.remove(a)
                out.append("%s%s%s%s%s" % (a, r.choice(["->>", "-->>", "->", "-->", "-x", "-)", "<<->>", "--x"]), mark, b, r.choice(["", ": hi", ": " + label(r), ": a<br/>b", ":"])))
            elif k < 0.75:
                out.append("Note %s: %s" % (r.choice(["left of %s", "right of %s", "over %s", "over %s," + who()]) % who(), r.choice([label(r), "one<br>two", "A very long note that has to be wrapped because it does not fit into the space"])))
            elif k < 0.83:
                a = who()
                if a in on and r.random() < 0.7:
                    on.remove(a)
                    out.append("deactivate " + a)
                else:
                    on.append(a)
                    out.append("activate " + a)
            elif depth < 3:
                kind = r.choice(["loop", "alt", "opt", "par", "critical", "break", "rect rgb(%d, 200, 30)" % r.randint(0, 255), "rect rgba(0,0,0,%s)" % r.choice(["0.1", "50%", "200"]), "rect #1a2b3c", "rect pink"])
                out.append(kind + ("" if kind.startswith("rect") else " " + r.choice(["", label(r)])))
                out += ["  " + line for line in body(depth + 1)]
                part = {"alt": "else", "par": "and", "critical": "option"}.get(kind)
                while part and r.random() < 0.5:
                    out.append(part + " " + r.choice(["", label(r)]))
                    out += ["  " + line for line in body(depth + 1)]
                out.append("end")
        return out

    return "\n".join(lines + body(0))
