"""Writes `changelog_data.blood` from CHANGELOG.md, for `/changelog`. Run it after each release."""

from pathlib import Path

here: Path = Path(__file__).resolve()
text: str = (here.parents[3] / "CHANGELOG.md").read_text(encoding="utf-8")
fence: str = "#"
while f'"{fence}' in text:
    fence += "#"
out: str = f"""/// Written by `gen/changelog.py` from CHANGELOG.md. Do not edit.
namespace interactive

/// What `/changelog` shows.
priv const CHANGELOG: str = r{fence}"{text}"{fence}
"""
(here.parents[1] / "changelog_data.blood").write_text(out, encoding="utf-8")
