"""The oracle's inputs: hand-written cases, the crates' own test sources, and seeded random ones."""

import glob
import os
import random
import re

import mermaid_cases

REGISTRY = os.path.expanduser("~/.cargo/registry/src/*/")

LATEX = r"""
x^2 + \pi
\frac{a}{b}
\frac{\frac{a}{b}}{c+d}
\dfrac{1}{2}+\tfrac{x_1}{y^2}
\sqrt{x}
\sqrt[3]{x+1}
\sqrt[n]{\frac{a}{b}}
\sqrt[\alpha]{x}
\hat{x}+\bar{xy}+\tilde{z}+\vec{v}
\hat{}
\hat{ a b }
\vec{\frac{a}{b}}
x_i^2
x^2_i
x_{i+1}^{n-1}
x_\alpha
x^\alpha
x__y
x^2^3
^2
{a}{b}
{}
{ }
\left( \frac{a}{b} \right)
\left. x \right|
\left[ x \right)
\left\{ x \right\}
\left\| x \right\|
\left< x \right>
\left a \right b
\left( x
\begin{matrix} a & b \\ c & d \end{matrix}
\begin{pmatrix} a & b \\ c & d \end{pmatrix}
\begin{bmatrix} 1 & 22 & 333 \\ 4444 & 5 \end{bmatrix}
\begin{Bmatrix} a \end{Bmatrix}
\begin{vmatrix} a & b \\ c & d \\ \end{vmatrix}
\begin{Vmatrix} a & b \\ c & d \\ e & f \end{Vmatrix}
\begin{cases} x & y > 0 \\ -x & y \le 0 \end{cases}
\begin{array}{cc} a & b \\ c & d \end{array}
\begin{array} a \end{array}
\begin{aligned} a &= b \\ &= c \end{aligned}
\begin{split} a &= b \end{split}
\begin{aligned}\end{aligned}
\begin{pmatrix}\end{pmatrix}
\begin{pmatrix} \frac{a}{b} \end{pmatrix}
\begin{align} a \end{align}
\begin{matrix} a \end{pmatrix}
\begin{matrix} a
\end{matrix}
\begin { matrix } a \end{matrix}
\sum_{i=0}^n i
\int_0^\infty e^{-x} dx
\lim_{x \to 0} f(x)
a \le b \leq c \ne d \neq e
a \land b \lor c
\Longleftrightarrow \iff \implies \to \rightarrow
\alpha\beta\gamma
\alpha x
x \, y \; z \! w \quad v \qquad u
\text{hello}
\mathbb{R}
\mathrm{d}x
\operatorname{Spec}
\unknown
\newcommand{a}
100\%
\$5 + \#3 + \& + \_
a % comment
a % comment\n b
f(x) = [a, b]
f'(x) ''
\{ a \}
\\
a & b
a \\ b
}
{
\frac{a}
\frac a b
\sqrt
\sqrt[3
1.5 + 2.
.5
3.14.15
α + β = γ
∑ x²
x^{α}
中文 + 数学
\frac{中文}{a}
éx
R \bowtie S \ltimes T \rtimes U \leftouterjoin V \rightouterjoin W \fullouterjoin X
R \Join S
E = mc^2
\nabla \cdot E = \frac{\rho}{\varepsilon_0}
\left(\begin{matrix} a \\ b \end{matrix}\right)
{x+1}^2
{\frac{a}{b}}^2
\sqrt{x}^2
\hat{x}_i
\left(x\right)^2
\begin{matrix} a \end{matrix}^2
x^{\frac{1}{2}}
x^{y^z}
x^{ab}_{cd}
x^{-1}
x^{*}
x^\prime
x_{,}
x^(
x^+
x^\%
x^ 2
x^%c
\frac{}{}
\frac{ }{x}
\hat x
\left \{ x \right \}
\left / x \right \backslash
\u0007
a\u000bb
\
a \
""".strip("\n").split("\n")

LATEX_WORDS = r"""
\frac \dfrac \sqrt \hat \bar \tilde \vec \left \right \begin \end { } { } { } [ ] ( ) ^ _ ^ _ & \\ \, \; \{ \} \|
\alpha \beta \le \ge \sum \int \infty \to \quad \text \mathbb \foo a b x y xy 1 23 4.5 + - = . , | / ' % ~ $ " é α ² 中 {matrix} {pmatrix} {cases} {array}
{aligned} {a} {b} {1} {i+1}
""".split() + [" ", " ", "\n", "́", "‍", "👩", "ل", "ا"]


def latex_term(r, depth):
    if depth <= 0:
        return r.choice(["a", "b", "x", "y", "12", "3.5", "\\alpha", "\\pi", "\\infty", "+", "=", "\\le", "f(x)", "α", "中"])
    t = lambda: latex_term(r, depth - r.randint(1, 2))
    seq = lambda: " ".join(t() for _ in range(r.randint(1, 3)))
    return r.choice(
        [
            seq,
            lambda: "\\frac{%s}{%s}" % (seq(), seq()),
            lambda: "\\sqrt{%s}" % seq(),
            lambda: "\\sqrt[%s]{%s}" % (r.choice("23n"), seq()),
            lambda: "%s^{%s}" % (r.choice("xyz"), t()),
            lambda: "%s_{%s}^{%s}" % (r.choice(["x", "\\sum", "{ab}", "\\hat{x}"]), r.choice(["i", "i=0", "n+1", "12"]), r.choice(["2", "n", "-1"])),
            lambda: "\\%s{%s}" % (r.choice(["hat", "bar", "tilde", "vec"]), t()),
            lambda: "\\left%s %s \\right%s" % (r.choice(["(", "[", "\\{", "|", "."]), seq(), r.choice([")", "]", "\\}", "|", "."])),
            lambda: "\\begin{%s} %s \\end{%s}"
            % ((e := r.choice(["matrix", "pmatrix", "bmatrix", "Bmatrix", "vmatrix", "Vmatrix", "cases", "aligned", "split"])), " \\\\ ".join(" & ".join(latex_term(r, 0) for _ in range(r.randint(1, 3))) for _ in range(r.randint(1, 3))), e),
        ]
    )()


def latex(r, count):
    crate = open(glob.glob(REGISTRY + "mdwright-latex-0.1.3/src/registry.rs")[0]).read()
    commands = re.findall(r'CommandEntry::\w+\(\s*"([A-Za-z]+)"', crate)
    tests = open(glob.glob(REGISTRY + "mdwright-latex-0.1.3/tests/mathjax_coverage.rs")[0]).read()
    sources = [s.replace("\\n", "\n").replace("\\u0301", "́").replace("\\u0007", "\u0007").replace("\\u000b", "\u000b") for s in LATEX]
    sources += ["\\" + c for c in commands] + ["x^\\%s y_\\%s \\hat{\\%s}" % (c, c, c) for c in commands]
    sources += [s for s in re.findall(r'r"([^"]*)"', tests)]
    sources += [latex_term(r, r.randint(1, 5)) for _ in range(count * 10)]
    sources += [r.choice(["", " "]).join(r.choice(LATEX_WORDS) for _ in range(r.randint(1, 12))) for _ in range(count * 20)]
    return [("latex", d, s) for s in sources for d in (0, 1)]


def width(r, count):
    special = [0xA, 0xD, 0x20, 0x23, 0x2A, 0x30, 0x34F, 0x5D0, 0x5DC, 0x622, 0x627, 0x644, 0x64B, 0x6B5, 0x6DD, 0x17B4, 0x1780, 0x17D2, 0x17D8]
    special += [0x180B, 0x1A10, 0x1A15, 0x1A17, 0x200D, 0x2018, 0x20E3, 0x231A, 0x2602, 0x261D, 0x2764, 0x2D31, 0x2D65, 0x2D6F, 0x2D7F]
    special += [0xA4F8, 0xA4FC, 0xFE00, 0xFE01, 0xFE0E, 0xFE0F, 0x10C03, 0x10C32, 0x16D63, 0x16D67, 0x16D68, 0x16D69, 0x1F004, 0x1F1E6, 0x1F1FF]
    special += [0x1F3F4, 0x1F3FB, 0x1F468, 0x1F469, 0x1F600, 0xE0030, 0xE0061, 0xE007A, 0xE007F, 0xE0100, 0x4E2D, 0x301, 0x7F, 0x85, 0xAD]
    out = []
    for _ in range(count * 200):
        out.append(("width", 0, "".join(chr(r.choice(special)) for _ in range(r.randint(1, 8)))))
    out.append(("width", 0, "\U0001F3F4\U000E0067\U000E0062\U000E0065\U000E006E\U000E0067\U000E007F"))
    return out


GROUPS = {"width": width, "latex": latex, **mermaid_cases.GROUPS}


def damage(r, source):
    chars = list(source)
    for _ in range(r.randint(1, 6)):
        if not chars:
            break
        at = r.randrange(len(chars))
        kind = r.randrange(6)
        if kind == 0:
            del chars[at : at + r.randint(1, 8)]
        elif kind == 1:
            chars.insert(at, r.choice("{}[]()<>|\"'`:;,-=.%&*+~^_#@!?/\\ \t\n\r0123456789" "é中👩́‍ "))
        elif kind == 2:
            end = min(len(chars), at + r.randint(1, 20))
            chars[at:at] = chars[at:end]
        elif kind == 3:
            del chars[at:]
        elif kind == 4:
            chars[at] = chr(r.choice([0x7F, 0x1B, 0x9, 0xB, 0x3000, 0xFF01, 0x1F1E6, 0x6F, 0x78, 0x65E5]))
        else:
            chars[at:at] = list(r.choice(["99999999999999999999", "18446744073709551615", "4294967296", "-1", "1e308", "0", "NaN", "inf", "end", "\n\n", "-->", ":::"]))
    return "".join(chars).replace("\0", "")


def make(groups, seed, count, fuzz):
    out = []
    for name in groups or GROUPS:
        r = random.Random(f"{seed} {name}")
        for kind, arg, source in GROUPS[name](r, count):
            out.append((name, kind, arg, damage(r, source) if fuzz and kind != "width" else source))
    return out
