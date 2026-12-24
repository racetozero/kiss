"""A small terminal that keeps what a user would see: the screen, the rows above it, and the colors."""

from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass, field

# What a terminal reads as one unit: a control sequence, an operating system command, or a character.
TOKEN = re.compile(
    r"\x1b\[(?P<args>[0-?]*)(?P<space>[ -/]*)(?P<final>[@-~])"
    r"|\x1b\](?P<osc>[^\x07\x1b]*)(?:\x07|\x1b\\)"
    r"|\x1b[P_^X](?P<string>[^\x1b]*)\x1b\\"
    r"|(?P<char>[^\x1b])",
    re.DOTALL,
)

Style = tuple[tuple[str, str], ...]
Cell = tuple[str, Style]
BLANK: Cell = (" ", ())


def width_of(char: str) -> int:
    if unicodedata.combining(char) or char in "‍︎️​":
        return 0
    return 2 if unicodedata.east_asian_width(char) in "WF" else 1


@dataclass
class Screen:
    width: int
    height: int
    above: list[list[Cell]] = field(default_factory=list)
    rows: list[list[Cell]] = field(default_factory=list)
    x: int = 0
    y: int = 0
    wraps: bool = False
    is_cursor_visible: bool = True
    style: dict[str, str] = field(default_factory=dict)
    title: str = ""
    # The reports of the program about itself, such as its status, in their order.
    reports: list[str] = field(default_factory=list)
    unknown: list[str] = field(default_factory=list)
    clears: int = 0
    rest: str = ""

    def __post_init__(self) -> None:
        self.rows = [self._blank() for _ in range(self.height)]

    def _blank(self) -> list[Cell]:
        return [BLANK] * self.width

    def resize(self, width: int, height: int) -> None:
        """The program draws everything again after a change, so the old rows need no new layout."""
        rows = [[*row[:width], *[BLANK] * (width - len(row))] for row in self.rows]
        while len(rows) > height:
            if self.y < len(rows) - 1:
                rows.pop()
            else:
                self.above.append(rows.pop(0))
                self.y -= 1
        rows += [[BLANK] * width for _ in range(height - len(rows))]
        self.width, self.height, self.rows = width, height, rows
        self.x, self.wraps = min(self.x, width - 1), False

    def feed(self, text: str) -> None:
        text = self.rest + text
        at = 0
        while at < len(text):
            match = TOKEN.match(text, at)
            if not match:
                break
            at = match.end()
            if match["char"] is not None:
                self._put(match["char"])
            elif match["final"]:
                self._control(match["args"], match["space"], match["final"])
            elif match["osc"] is not None:
                self._command(match["osc"])
        self.rest = text[at:]

    def _put(self, char: str) -> None:
        if char == "\r":
            self.x, self.wraps = 0, False
        elif char == "\n":
            self._down()
        elif char == "\b":
            self.x, self.wraps = max(0, self.x - 1), False
        elif char == "\t":
            self.x = min(self.width - 1, self.x // 8 * 8 + 8)
        elif char >= " " and char != "\x7f":
            size = width_of(char)
            if size == 0:
                at = max(0, self.x - (0 if self.wraps else 1))
                old = self.rows[self.y][at]
                self.rows[self.y][at] = (old[0] + char, old[1])
                return
            if self.wraps or self.x + size > self.width:
                self.x = 0
                self._down()
            style: Style = tuple(sorted(self.style.items()))
            self.rows[self.y][self.x] = (char, style)
            if size == 2:
                self.rows[self.y][self.x + 1] = ("", style)
            self.wraps = self.x + size >= self.width
            self.x = min(self.width - 1, self.x + size)

    def _down(self) -> None:
        self.wraps = False
        if self.y < self.height - 1:
            self.y += 1
        else:
            self.above.append(self.rows.pop(0))
            self.rows.append(self._blank())

    def _control(self, args: str, space: str, final: str) -> None:
        if args[:1] in ("?", ">", "<", "="):
            if args == "?25":
                self.is_cursor_visible = final == "h"
            return
        numbers = [int(n) if n.isdigit() else 0 for n in re.split("[;:]", args)]
        count = max(1, numbers[0])
        if final == "m":
            self._sgr(numbers)
            return
        if final == "q" and space:
            return
        start = self.x + 1 if self.wraps else self.x
        self.wraps = False
        match final:
            case "A":
                self.y = max(0, self.y - count)
            case "B":
                self.y = min(self.height - 1, self.y + count)
            case "C":
                self.x = min(self.width - 1, self.x + count)
            case "D":
                self.x = max(0, self.x - count)
            case "G":
                self.x = min(self.width - 1, count - 1)
            case "H":
                self.y = min(self.height - 1, count - 1)
                self.x = min(self.width - 1, max(1, numbers[1] if len(numbers) > 1 else 1) - 1)
            case "J" if numbers[0] == 3:
                self.above = []
                self.clears += 1
            case "J" if numbers[0] == 2:
                self.rows = [self._blank() for _ in range(self.height)]
            case "J":
                # Both builds clear below a full row with the cursor still behind its last cell. A
                # terminal that takes the last cell with it would show only which frames were joined.
                self.rows[self.y][start:] = [BLANK] * (self.width - start)
                self.rows[self.y + 1:] = [self._blank() for _ in range(self.height - self.y - 1)]
            case "K" if numbers[0] == 2:
                self.rows[self.y] = self._blank()
            case "K":
                self.rows[self.y][self.x:] = [BLANK] * (self.width - self.x)
            case _:
                self.unknown.append(f"CSI {args}{space}{final}")

    def _sgr(self, numbers: list[int]) -> None:
        at = 0
        while at < len(numbers):
            n = numbers[at]
            at += 1
            if n == 0:
                self.style = {k: v for k, v in self.style.items() if k == "link"}
            elif n in (38, 48):
                size = 4 if numbers[at:at + 1] == [2] else 2
                self.style["fg" if n == 38 else "bg"] = ",".join(map(str, numbers[at + 1:at + size]))
                at += size
            elif n in (39, 49):
                self.style.pop("fg" if n == 39 else "bg", None)
            elif n in (1, 2, 3, 4, 7, 9):
                self.style[str(n)] = ""
            elif n == 22:
                self.style.pop("1", None)
                self.style.pop("2", None)
            elif n in (23, 24, 27, 29):
                self.style.pop(str(n - 20), None)
            elif 30 <= n <= 37 or 90 <= n <= 97:
                self.style["fg"] = f"ansi{n}"
            elif 40 <= n <= 47 or 100 <= n <= 107:
                self.style["bg"] = f"ansi{n}"
            else:
                self.unknown.append(f"SGR {n}")

    def _command(self, text: str) -> None:
        kind, _, value = text.partition(";")
        if kind == "0":
            self.title = value
        elif kind == "8":
            link = value.partition(";")[2]
            self.style.pop("link", None)
            if link:
                self.style["link"] = link
        else:
            self.reports.append(text)

    def text(self) -> str:
        """The screen without colors."""
        return "\n".join("".join(cell[0] for cell in row).rstrip() for row in self.rows)

    def picture(self) -> list[str]:
        """Every row with its colors, where a change of the style is written as `{...}`."""
        lines: list[str] = []
        rows = [*self.above, *self.rows]
        while rows and all(cell == BLANK for cell in rows[-1]):
            rows.pop()
        for row in rows:
            line, style = "", ()
            cells = list(row)
            while cells and cells[-1] == BLANK:
                cells.pop()
            for char, look in cells:
                if look != style:
                    line += "{" + " ".join(f"{k}={v}" if v else k for k, v in look) + "}"
                    style = look
                line += char
            lines.append(line)
        at = f"cursor {self.x},{len(self.above) + self.y}" if self.is_cursor_visible else "cursor hidden"
        return [*lines, f"-- {at}, title {self.title!r}"]
