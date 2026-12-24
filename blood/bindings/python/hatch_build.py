"""Builds ``libkiss`` for the wheel. ``BLOOD`` names the compiler when ``PATH`` does not have it."""

from __future__ import annotations

import os
import platform
import shutil
import subprocess
import sys
import sysconfig
from pathlib import Path
from typing import Any

from hatchling.builders.hooks.plugin.interface import BuildHookInterface


class BuildLibrary(BuildHookInterface):
    PLUGIN_NAME = 'custom'

    def initialize(self, version: str, build_data: dict[str, Any]) -> None:
        if self.target_name != 'wheel':
            return
        blood = os.environ.get('BLOOD') or shutil.which('blood')
        blood = blood or str(Path.home() / '.blood/bin/blood')
        name = 'libkiss.dylib' if sys.platform == 'darwin' else 'libkiss.so'
        library = Path(self.root) / 'python/kiss_sdk' / name
        workspace = Path(self.root).parents[1]
        subprocess.run(
            [blood, 'build', 'embed', '--emit', 'cdylib', '-o', str(library)],
            cwd=workspace,
            check=True,
        )
        # One wheel for every version of Python, because nothing in it uses the C interface of Python.
        # Blood builds for macOS 15 and newer.
        system = (
            f'macosx_15_0_{platform.machine()}'
            if sys.platform == 'darwin'
            else sysconfig.get_platform().replace('-', '_').replace('.', '_')
        )
        build_data['pure_python'] = False
        build_data['tag'] = f'py3-none-{system}'
        build_data['force_include'][str(library)] = f'kiss_sdk/{name}'
