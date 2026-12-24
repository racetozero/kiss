"""Sources for the kinds that place boxes."""

from kinds import kind, label


@kind(
    [
        "classDiagram",
        "classDiagram x",
        "classDiagram\n}",
        "classDiagram\nclass A {",
        "classDiagram\nclass {\n}",
        "classDiagram\nA <|-- B",
        "classDiagram\ndirection LR",
        "classDiagram\nnote for A",
        "classDiagram\nlink A x",
        "classDiagram\nclick A x",
        "classDiagram\nnamespace X {",
        "classDiagram\nA : +int x",
        "classDiagram\nA~T~ --> B",
        "classDiagram\nclass A~T~",
        "classDiagram\nA -- B",
        "classDiagram\nA --- B",
        "classDiagram\nA --> B C",
        "classDiagram\nwhat é́",
        'classDiagram\nA "1"-->"*" B : has "x"',
        'classDiagram\nA "1" --> "*" B : has',
        'classDiagram\nA "1"-- B',
        "classDiagram\n<<interface>>\nclass A\n<<interface>>\nclass B {\n<<my own>>\n+x\n<<>>\n}",
        "classDiagram\nclass A {\n+\n}",
        "classDiagram\nclass A {\nf(\n}",
        "classDiagram\nclass A {\n)f(\n}",
        "classDiagram\nclass A {\n(x)\n}",
        "classDiagram\nclass A {\n$\n}",
        "classDiagram\nclass A {\n+int x$\nx Int*\n#f(a, b) : String$\n~String g()*\n-void h() int\n name\n日本 éx\n𝐀 𝐁\nx ǅy\n}",
        "classDiagram\nA --> A : self",
        "classDiagram\nA --> B\nB --> C\nC --> A",
        "classDiagram\nA --> B\nB --> C\nC --> D\nA --> D : long\nA --> C",
    ]
)
def class_(r):
    names = r.sample(["Animal", "Dog", "Cat", "Vehicle", "日本", "A_very_long_class_name", "X", "Shape"], r.randint(1, 7))
    lines = ["classDiagram"]
    for n in names:
        if r.random() < 0.6:
            members = [r.choice(["+int age", "+String name", "-secret", "+eat() void", "#run(int speed) bool", "~static()$", "abstractOne()*", "name String", "+List items$", "-日本() 語"]) for _ in range(r.randint(0, 4))]
            if members or r.random() < 0.5:
                if r.random() < 0.3:
                    members.insert(0, r.choice(["<<interface>>", "<<abstract>>", "<<Service>>"]))
                lines += ["class %s {" % n] + ["  " + m for m in members] + ["}"]
            else:
                lines.append("class " + n)
    arrows = ["<|--", "--|>", "*--", "--*", "o--", "--o", "-->", "<--", "--", "..>", "<..", "<|..", "..|>", '"1"-->"*"']
    for _ in range(r.randint(0, 8)):
        lines.append("%s %s %s%s" % (r.choice(names), r.choice(arrows), r.choice(names), r.choice(["", "", " : uses", " : " + label(r)])))
    return "\n".join(lines)
