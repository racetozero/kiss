from __future__ import annotations

from pathlib import Path

import pytest


@pytest.fixture(autouse=True)
def home(tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch) -> Path:
    """An empty home, so that the settings and the logins of the developer change no test."""
    folder = tmp_path_factory.mktemp('home')
    monkeypatch.setenv('HOME', str(folder))
    return folder
