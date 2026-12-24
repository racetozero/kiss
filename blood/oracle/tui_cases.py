"""Write the input cases of the `tui` oracles, one file per group, into the directory given.

Usage: python3 oracle/tui_cases.py OUT_DIR [MARKDOWN_FILE...]

Every case is a line of space-separated hex fields. The seed is fixed, so the files are always the
same; set TUI_ORACLE_SEED for others. The Markdown files given are cut into documents for the `events` and `markdown` groups.
"""

import os
import random
import re
import sys
from pathlib import Path

R: random.Random = random.Random(int(os.environ.get("TUI_ORACLE_SEED", "20261224")))


def line(*fields: str | bytes | int) -> str:
    return " ".join((f if isinstance(f, bytes) else str(f).encode()).hex() for f in fields)


WORDS: list[str] = """a I to the quick brown fox jumps over lazy dog terminal width カタカナ 日本語 한국어 漢字 界 ا لا
السلام שלום ก็ กำ ខ្មែរ नमस्ते क्षत्रिय বাংলা é é ä ö ß ﬁ 👍 👍🏽 👩‍👩‍👧 🇫🇷 🇫🇷🇩🇪 🏴󠁧󠁢󠁷󠁬󠁳󠁿 ❤️ ❤ ⌚︎ ⌚ #️⃣ 1️⃣ ﷺ
𒐫 ㅤ … — “quoted” source/path/module_0001.rs https://example.com/a_(b) supercalifragilisticexpialidocious""".split()
ODD: list[str] = [
    "‍", "️", "︎", "︁", "́", "̸", "­", "​", " ", " ", "　", "\t", "\r",
    "\x07", "\x85", "\x7f", "\x00", "្", "ᨗ", "ᨕ", "ᨐ", "⵿", "ⴱ", "ⵥ", "ꓸ", "ꓼ",
    "\U00010c32", "\U00010c03", "\U00016d63", "\U00016d67", "\U00016d68", "\U00016d69", "א", "ל", "ل", "ا",
    "آ", "؀", "؅", "\U0001f1e6", "\U0001f1ff", "\U0001f3fb", "\U0001f3ff", "\U0001f3f4", "\U000e0067",
    "\U000e0062", "\U000e0031", "\U000e007f", "⃣", "#", "5", "‘", "”", "ᅠ", "ᆨ", "ᄀ", "가",
    "क", "्", "ष", "\U0001f469", "\U0001f468", "❤", "⌚", "〽", "ำ", "ൎ", "\n",
]
STYLES: list[str] = [
    "\x1b[31m", "\x1b[0m", "\x1b[m", "\x1b[1m", "\x1b[22m", "\x1b[38;2;1;2;3m", "\x1b]8;;https://x.dev/a b\x07", "\x1b]8;;\x07",
    "\x1b]8;;https://y.dev\x1b\\", "\x1b]8;;\x1b\\", "\x1b_pi:c\x07", "\x1bé", "\x1b ", "\x1b(", "\x1b[2K",
]


def any_char() -> str:
    while True:
        limit: int = R.choice([0x80, 0x500, 0x3000, 0x10000, 0x20000, 0x110000])
        code: int = R.randrange(limit)
        if not 0xD800 <= code < 0xE000:
            return chr(code)


def soup(size: int, styled: bool) -> str:
    out: list[str] = []
    for _ in range(R.randrange(size)):
        kind: int = R.randrange(10)
        if kind < 5:
            out.append(R.choice(WORDS))
        elif kind < 7:
            out.append(R.choice(ODD))
        elif kind == 7:
            out.append(any_char())
        elif styled:
            out.append(R.choice(STYLES))
        if R.randrange(2):
            out.append(" " * R.choice([1, 1, 1, 2, 5]))
        if R.randrange(12) == 0:
            out.append("\n")
    text: str = "".join(out)
    # The Rust crate stops on a NUL character in styled text, so styled cases have none.
    return text.replace("\0", "") if styled or "\x1b" in text else text


def width_cases() -> list[str]:
    cases: list[str] = [line(soup(8, False) or "x") for _ in range(20_000)]
    cases += [line("".join(R.choice(ODD) for _ in range(R.randrange(1, 9)))) for _ in range(40_000)]
    cases += [line(any_char() + R.choice(ODD) + any_char() + R.choice(ODD)) for _ in range(20_000)]
    return cases


def wrap_cases() -> list[str]:
    cases: list[str] = []
    for index in range(30_000):
        cases.append(line(R.choice([0, 1, 2, 3, 5, 8, 13, 20, 40, 80]), soup(R.choice([4, 12, 40]), index % 3 != 0)))
    return cases


KEYS: list[bytes] = [
    b"\x1b", b"[", b"O", b"\x1b[A", b"\x1b[1;5C", b"\x1b[1;9D", b"\x1b[13;2u", b"\x1b[27;2;13~", b"\x1b[27;5;9~", b"\x1b[200~",
    b"\x1b[201~", b"\x1b[I", b"\x1b[O", b"\x1bOP", b"\x1bO5P", b"\x1bOM", b"\x1b\x1b[D", b"\x1bb", b"\x7f", b"\x08", b"\r", b"\n",
    b"\t", b"\x00", b"\x1c", b"\x1f", b"a", b"Z", b" ", "é".encode(), "日".encode(), "👍".encode(), b"\xe1", b"\x80", b"\xf0\x9f",
    b"\xc0", b"\xff", b"\x1b[127;3u", b"\x1b[127;9u", b"\x1b[Z", b"\x1b[3;5~", b"\x1b[15~", b"\x1b[24;2~", b"\x1b[;5A", b"\xc2\x85",
]


def key_cases() -> list[str]:
    cases: list[str] = []
    for code in list(range(0, 300)) + list(range(57340, 57460)) + [0xD800, 0x110000, 63743, 63744, 4294967296]:
        for mods in ["", ";1", ";2", ";3", ";5", ";9", ";1:1", ";2:2", ";5:3", ";0", ";256", ";x"]:
            cases.append(line(f"\x1b[{code}{mods}u".encode()))
    for final in range(0x40, 0x7F):
        for body in ["", "1", "1;2", "1;3", "1;9", "1;2:3", ";", "5;1:2", "15", "27;2;13", "27;1;155", "7", "200", "201"]:
            cases.append(line(f"\x1b[{body}{chr(final)}".encode()))
            cases.append(line(f"\x1bO{body}{chr(final)}a".encode()))
    for _ in range(20_000):
        cases.append(line(b"".join(R.choice(KEYS) if R.randrange(5) else bytes([R.randrange(256)]) for _ in range(R.randrange(1, 9)))))
    return cases


def spec_cases() -> list[str]:
    names: list[str] = """ctrl control alt meta option shift enter return tab backtab backspace delete del up down left right
    home end pageup pagedown escape esc space a Z é f1 f12 f35 f256 f F2 + x 1 CTRL Shift ENTER super f+ ſ K""".split() + ["", " "]
    return [line("+".join(R.choice(names) for _ in range(R.choice([1, 1, 2, 2, 3, 4]))) or "a") for _ in range(4_000)]


def fuzzy_cases() -> list[str]:
    pool: list[str] = """src/main.rs somefile.txt openrouter/openai/gpt-oss-120b anthropic/claude-opus-4.1 README.md öffentlich/datei-l
    src/öl.rs continue Continue docs/ARCHITECTURE.md İstanbul ΑΣ straße crates/kiss-tui/src/renderer.rs a A_b-c.d/e""".split() + ["", "a b c"]
    queries: list[str] = ["sm", "opus", "opus55", "ÖL", "cont", "MAIN", "42", "src.rs", "", "rs", "İ", "ΑΣ", "ß", "kt", "a", "md", "99a", "/"]
    return [line(R.choice(queries), *(R.choice(pool) for _ in range(R.randrange(1, 9)))) for _ in range(3_000)]


EDIT_KEYS: list[bytes] = [
    b"\x1b[A", b"\x1b[B", b"\x1b[C", b"\x1b[D", b"\x1b[H", b"\x1b[F", b"\x1b[1;5C", b"\x1b[1;5D", b"\x1bb", b"\x1bf", b"\x01", b"\x05",
    b"\x0b", b"\x15", b"\x19", b"\x1a", b"\x17", b"\x7f", b"\x1b[127;3u", b"\x1b[3~", b"\x1b[3;5~", b"\x1bd", b"\n", b"\x1b[13;5u", b"\r",
    b"\x1b[5~", b"\x1b[Z", b"\x1b[I",
]


def editor_cases() -> list[str]:
    cases: list[str] = []
    for _ in range(3_000):
        steps: list[bytes] = []
        for _ in range(R.randrange(1, 30)):
            kind: int = R.randrange(20)
            if kind < 7:
                steps.append(b"k" + R.choice(EDIT_KEYS))
            elif kind < 14:
                typed: str = R.choice(WORDS) + R.choice(["", " ", " ", "x"])
                steps.append(b"k" + typed.encode())
            elif kind == 14:
                pasted: str = R.choice(["one\ntwo", "a\r\nb\rc", "x" * 1001, "short", "日本\n語", "\n", "tab\there\n"])
                steps.append(b"k\x1b[200~" + pasted.encode() + b"\x1b[201~")
            elif kind == 15:
                steps.append(b"i" + R.choice([b"aGk=", b"Zm9v"]))
            elif kind == 16:
                steps.append(b"w" + str(R.choice([1, 4, 5, 7, 10, 14, 20, 40, 80])).encode())
            elif kind == 17:
                steps.append(b"s" + soup(6, False).encode())
            elif kind == 18:
                steps.append(b"r" + R.choice(WORDS + ["", " "]).encode())
            else:
                steps.append(b"k\r")
        cases.append(line(R.choice([1, 3, 6, 10, 14, 30, 80]), *steps))
    return cases


def select_cases() -> list[str]:
    keys: list[bytes] = [b"\x1b[A", b"\x1b[B", b"\x1b[6~", b"\x1bOQ", b"\x1bOR", b"\x1bOS", b"\x7f", b"\x15", b"\x17", b"\x1b[H"]
    cases: list[str] = []
    for _ in range(3_000):
        typed: bytes = b"".join(R.choice(keys) if R.randrange(3) else R.choice([b"a", b"s", b"r", b"i", b"o", b"\xc3\xa9"]) for _ in range(R.randrange(1, 14)))
        items: list[str] = []
        for _ in range(R.randrange(0, 25)):
            items += [soup(4, False) or "x", soup(6, False) if R.randrange(3) else ""]
        cases.append(line(R.choice([1, 3, 12, 30, 41, 60, 100]), typed, *items))
    return cases


INLINE: list[str] = [
    "word", "two words", "*", "**", "***", "_", "__", "~", "~~", "~~~", "`", "``", "`code`", "`` a`b ``", "$", "$$", "$x^2$", "$$y$$", "{", "}",
    "\\", "\\\\", "\\*", "\\`", "\\|", "\\\\|", "\\$", "[", "]", "![", "](", "[a](b)", "[a](<b c>)", "[a](b \"t\")", "[a](b 'x')", "[a](b (x))",
    "[a][b]", "[a][]", "[a]", "(", ")", "<", ">", "<https://a.dev>", "<me@a.dev>", "<b>", "</b>", "<b a='1' c=d>", "<!-- c -->", "<?x?>",
    "<![CDATA[x]]>", "<!X y>", "&amp;", "&copy;", "&#65;", "&#x1F600;", "&#0;", "&nope;", "&", "|", "a|b", "!", "\"", "'", "日本", "é", "“", "”",
    "。", "https://example.com/x", "HTTP://E.com", "$5", "$10 cap", ":", "-", "=", "#", "1.", "+", " ", "  ", "   ", "\t", "  \n", "\\\n", "\n",
    "\r\n", " ", "a*b*c", "a_b_c", "**bold**", "*it*", "~~gone~~", "~one~",
]
BLOCKS: list[str] = [
    "# ", "## ", "###### ", "####### ", "#", "> ", ">", ">> ", "- ", "-", "* ", "+ ", "1. ", "2) ", "10. ", "123456789. ", "1234567890. ",
    "    ", "\t", "  ", "   ", " ", "```\n", "```rs\n", "````\n", "~~~\n", "~~~ x y\n", "---\n", "***\n", "* * *\n", "===\n", "=\n", "-\n", "| a | b |\n",
    "|---|---|\n", "|:--|--:|\n", "| :-: |\n", "a | b\n", "--|--\n", "|---|\n", "| x | y | z |\n", "| x |\n", "<div>\n", "</div>\n", "<pre>\n",
    "</pre>\n", "<!-- \n", "-->\n", "<script>\n", "<b>\n", "[b]: /url\n", "[b]: /url \"t\"\n", "[b]:\n", "[c]: <x y> 't\n", "[ẞ]: /s\n", "\n", "\n\n",
    "  \n", "\\\n", "- [ ] x\n", "\r\n", "\r",
]


def random_markdown(size: int) -> str:
    out: list[str] = []
    for _ in range(R.randrange(1, size)):
        kind: int = R.randrange(10)
        if kind < 4:
            out.append(R.choice(BLOCKS))
        elif kind < 9:
            out.append(R.choice(INLINE))
        else:
            out.append(R.choice(WORDS))
        if R.randrange(5) == 0:
            out.append("\n")
    return "".join(out).replace("\0", "")


DIAGRAMS: list[str] = [
    "graph LR\n  A --> B", "flowchart TD\n  A[Read config] --> B{Valid?}\n  B -->|yes| C[Run]\n  B -->|no| D[Report error]",
    "flowchart LR\n  A[First step with a long label] --> B[Second step with a long label] --> C[Third step with a long label]",
    "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-)Carol: async\n  Carol--xAlice: lost", "this is not mermaid", "", "graph LR\n  A -->",
    "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Busy: start", "pie\n  \"a\" : 3\n  \"b\" : 1",
]


def sentence() -> str:
    parts: list[str] = [
        R.choice(["some text", "**bold text**", "*it*", "`code()`", "[a link](https://example.com/x)", "https://example.org/docs.", "日本語の文",
                  "~~old~~", "costs $5", "a very long word_with_parts", "&lt;tag&gt;", "x < y", "[ref][b]", "\\*star\\*", "![img](a.png)",
                  "$x^2 + \\pi$", "$$\\frac{a}{b}$$"])
        for _ in range(R.randrange(1, 12))
    ]
    return " ".join(parts)


def tidy_markdown() -> str:
    """A document as a model writes it."""
    blocks: list[str] = []
    for _ in range(R.randrange(1, 9)):
        kind: int = R.randrange(9)
        if kind == 0:
            blocks.append("#" * R.randrange(1, 5) + " " + sentence())
        elif kind == 1:
            mark: str = R.choice(["- ", "* ", "1. "])
            rows: list[str] = [mark + sentence() for _ in range(R.randrange(1, 5))]
            if R.randrange(2):
                rows.insert(1, " " * len(mark) + "- " + sentence())
            blocks.append(R.choice(["\n", "\n\n"]).join(rows))
        elif kind == 2:
            code: str = R.choice(["fn main() {}", "x = 1\n\n  y = 2", "", "a\tb", "日本"])
            language: str = R.choice(["", "zzz", "zzz more", "rust", "Python", "js x"])
            if R.randrange(3) == 0:
                language, code = R.choice(["mermaid", "Mermaid"]), R.choice(DIAGRAMS)
            blocks.append(f"```{language}\n{code}\n```")
        elif kind == 3:
            columns: int = R.randrange(1, 5)
            rows = ["|" + "|".join(" " + sentence().replace("|", "") + " " for _ in range(columns)) + "|" for _ in range(R.randrange(1, 5))]
            rows.insert(1, "|" + "|".join(R.choice(["---", ":--", "--:", ":-:"]) for _ in range(columns)) + "|")
            blocks.append("\n".join(rows))
        elif kind == 4:
            blocks.append("\n".join("> " + sentence() for _ in range(R.randrange(1, 4))))
        elif kind == 5:
            blocks.append(R.choice(["---", "<div>x</div>", "    indented code", "[b]: https://b.dev"]))
        else:
            blocks.append("\n".join(sentence() for _ in range(R.randrange(1, 4))))
    return "\n\n".join(blocks) + R.choice(["", "\n", "\n\n"])


def documents(paths: list[str]) -> list[str]:
    out: list[str] = []
    for path in paths:
        text: str = Path(path).read_text(errors="replace").replace("\0", "")
        out.append(text)
        pieces: list[str] = re.split(r"\n(?=#)", text)
        out += [piece for piece in pieces if piece.strip()]
    return out


def without_backends(text: str) -> str:
    """Take out what needs the packages `highlight` and `diagrams`, unless TUI_ORACLE_BACKENDS is set."""
    if os.environ.get("TUI_ORACLE_BACKENDS"):
        return text
    text = re.sub(r"^([ >\t]*)(```+|~~~+)[ \t]*[^\s`~][^\n`]*", r"\1\2zzz", text, flags=re.M)
    return text.replace("```rs", "```zz").replace("$", "S")


def markdown_cases(paths: list[str]) -> tuple[list[str], list[str]]:
    real: list[str] = documents(paths)
    events: list[str] = [line(doc) for doc in real]
    events += [line(random_markdown(R.choice([4, 8, 16, 40]))) for _ in range(60_000)]
    events += [line(tidy_markdown()) for _ in range(5_000)]
    rendered: list[str] = []
    widths: list[int] = [1, 8, 12, 20, 40, 60, 80, 120]
    for doc in real:
        doc = without_backends(doc)
        rendered.append(line(R.choice(widths[3:]), max(len(doc.encode()) // 20, 1), doc))
    for index in range(12_000):
        doc = without_backends(tidy_markdown() if index % 3 == 0 else random_markdown(R.choice([6, 16, 40])))
        # Every prefix of a few documents, about 20 prefixes of the others.
        step: int = 1 if index % 40 == 0 else len(doc) // R.randrange(10, 30) + 1
        rendered.append(line(R.choice(widths), step, doc))
    return events, rendered


def link_cases() -> list[str]:
    hosts: list[str] = """example.com a_b.dev EXAMPLE.org 127.0.0.1 1.2.3 256.1.1.1 1.2.3.4.5 0x7f.1 08.1 [::1] [::1 [1::2::3] [fe80::1%25en0] [::1.2.3.4]
    [1:2:3:4:5:6:7:8] [1:2:3:4:5:6:7:8:9] ja.wikipedia.org 日本.jp münchen.de xn--mnchen-3ya.de xn--a xn-- -a.com a-.com a..b . .. a. a%20b
    a%2eb a%zz ex%61mple.com a<b a>b a^b a|b a"b a`b a{b a}b a\\b a,b a;b a!b a$b a&b a'b a(b) a*b a+b a=b a~b user@h user:pw@h :@h @h h:80 h:
    h:99999 h:x h:80a xn--ls8h.la 💩.la ß.de ẞ.de faß.de １.２.３.４ ex。com a­b ­ שלום.co.il a‍b ا.com 1ا.com ͸.com""".split()
    schemes: list[str] = ["http://", "https://", "HTTPS://", "http:", "http:/", "http:///", "https:\\\\", "ftp://", "javascript:", "", "http//", " https://", "hé://", "httpx://"]
    paths: list[str] = ["", "/", "/a?b#c", "?q", "#f", "/日本", "/a b", "/%zz", "\\x", "/a@b", "/a:b", " ", "/ "]
    cases: list[str] = [line(s + h + p) for h in hosts for s in schemes[:7] for p in paths]
    cases += [line(s + h) for h in hosts for s in schemes]
    for _ in range(20_000):
        host: str = "".join(any_char() if R.randrange(3) else R.choice("abc.-1") for _ in range(R.randrange(1, 6)))
        cases.append(line("https://" + host.replace("\0", "") + R.choice(paths)))
    return cases


def main() -> None:
    if len(sys.argv) < 2:
        sys.exit("give an output directory, for example: python3 oracle/tui_cases.py /tmp/cases README.md")
    out: Path = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    events, rendered = markdown_cases(sys.argv[2:])
    groups: dict[str, list[str]] = {
        "width": width_cases(),
        "wrap": wrap_cases(),
        "keys": key_cases(),
        "spec": spec_cases(),
        "fuzzy": fuzzy_cases(),
        "editor": editor_cases(),
        "select": select_cases(),
        "frames": [line(seed) for seed in range(1, 1_001)],
        "events": events,
        "markdown": rendered,
        "link": link_cases(),
    }
    for name, cases in groups.items():
        (out / name).write_text("\n".join(cases) + "\n")
        print(f"{name}: {len(cases)} cases")


if __name__ == "__main__":
    main()
