"""Build a release archive of the Blood implementation of KISS.

    python3 scripts/build_kiss_blood.py [--target TRIPLE] [--musl-sysroot DIR] [--check-install]

The archive and its checksum have the names and the layout of the Rust releases, so `install.sh`
installs them unchanged:

    target/blood-distrib/kiss-TARGET.tar.gz          kiss-TARGET/{kiss,LICENSE,CHANGELOG.md,README.md}
    target/blood-distrib/kiss-TARGET.tar.gz.sha256

The same commit and the same tools give the same archive bytes, apart from the program itself.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
from dataclasses import dataclass
from pathlib import Path

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
BLOOD_ROOT = REPOSITORY_ROOT / 'blood'
DOCUMENTS = ('LICENSE', 'CHANGELOG.md', 'README.md')
# A sixth smaller than `--release` alone and as fast. `--opt 3` with the same `--lto` saves another 4%
# of the instructions, which is 3 ms when a session of 2,000 messages opens. Blood 0.0.22 also needs
# `--lto full` for Intel Macs, because the assembler refuses what it writes in parts.
BUILD_FLAGS = ('--release', '--opt', 's', '--lto', 'full')
# What the Rust releases need. A newer one would leave out systems that KISS runs on today.
MOST_GLIBC = (2, 34)
OLDEST_MACOS = {'aarch64': '11.0', 'x86_64': '15.0'}
# The archives that `blood/scripts/musl_sysroot.sh` collects, in the order that a linker needs.
MUSL_LIBRARIES = ('curl', 'ssl', 'crypto', 'nghttp2', 'cares', 'psl', 'idn2', 'unistring', 'brotlidec', 'brotlicommon', 'zstd', 'z')


@dataclass(frozen=True, slots=True)
class Target:
    triple: str
    blood_name: str

    @property
    def architecture(self) -> str:
        return self.triple.split('-', 1)[0]

    @property
    def is_macos(self) -> bool:
        return self.triple.endswith('-apple-darwin')

    @property
    def is_musl(self) -> bool:
        return self.triple.endswith('-musl')


TARGETS = {
    triple: Target(triple, name)
    for triple, name in {
        'aarch64-apple-darwin': 'macos-arm64',
        'x86_64-apple-darwin': 'macos-x64',
        'aarch64-unknown-linux-gnu': 'linux-arm64',
        'x86_64-unknown-linux-gnu': 'linux-x64',
        'aarch64-unknown-linux-musl': 'aarch64-unknown-linux-musl',
        'x86_64-unknown-linux-musl': 'x86_64-unknown-linux-musl',
    }.items()
}


def host_triple() -> str:
    machine = {'arm64': 'aarch64', 'aarch64': 'aarch64', 'x86_64': 'x86_64', 'amd64': 'x86_64'}.get(platform.machine().lower())
    system = {'Darwin': 'apple-darwin', 'Linux': 'unknown-linux-gnu'}.get(platform.system())
    if machine is None or system is None:
        raise RuntimeError(f'this script does not run on {platform.system()} {platform.machine()}. Use macOS or Linux on arm64 or x86-64')
    return f'{machine}-{system}'


def runs_here(target: Target) -> bool:
    host = host_triple()
    return target.triple == host or target.is_musl and target.triple.replace('-musl', '-gnu') == host


def output_of(*command: str | Path) -> str:
    return subprocess.run([str(word) for word in command], check=True, capture_output=True, text=True).stdout


def release_version() -> str:
    """The version of the Cargo workspace, which the Blood program must have too."""
    cargo = re.search(r'^version = "([^"]+)"', (REPOSITORY_ROOT / 'Cargo.toml').read_text(), re.M)
    blood = re.search(r'^pub const VERSION: str = "([^"]+)"', (BLOOD_ROOT / 'cli' / 'args.blood').read_text(), re.M)
    if not cargo or not blood:
        raise RuntimeError('Cargo.toml or blood/cli/args.blood has no version')
    if cargo[1] != blood[1]:
        raise RuntimeError(f'Cargo.toml has version {cargo[1]} and blood/cli/args.blood has {blood[1]}. Give both the version of the release')
    return cargo[1]


def compiler_for_musl(sysroot: Path, folder: Path) -> Path:
    """A Clang that adds the static libraries when it links. Blood has no setting for libraries of one
    C library only, and a program for glibc must not get them."""
    archives = [sysroot / 'kiss' / f'lib{name}.a' for name in MUSL_LIBRARIES]
    missing = [str(path) for path in [sysroot / 'usr' / 'lib' / 'libc.a', sysroot / 'kiss' / 'libgcc.a', *archives] if not path.is_file()]
    if missing:
        raise RuntimeError(f'{missing[0]} is missing. Collect the libraries with blood/scripts/musl_sysroot.sh first')
    clang = os.environ.get('BLOOD_CC') or shutil.which('clang')
    if not clang:
        raise RuntimeError('clang is not in PATH. Install Clang 16 or newer, or name it in BLOOD_CC')
    wrapper = folder / 'clang-musl'
    # The folder comes first, so the start files and libgcc are those of the sysroot too.
    first = f"-B'{sysroot}/kiss' -L'{sysroot}/kiss'"
    libraries = ' '.join(f"'{path}'" for path in archives)
    wrapper.write_text(f'#!/bin/sh\ncase " $* " in *" -static "*) exec \'{clang}\' {first} "$@" {libraries} ;; esac\nexec \'{clang}\' "$@"\n')
    wrapper.chmod(0o755)
    return wrapper


def compile_kiss(target: Target, binary: Path, folder: Path, musl_sysroot: Path | None) -> None:
    environment = os.environ.copy()
    if target.is_macos:
        environment['MACOSX_DEPLOYMENT_TARGET'] = OLDEST_MACOS[target.architecture]
    else:
        # Without this Blood asks for AVX2, or for the dot product of Armv8.2. The Rust releases run
        # on every processor of the architecture.
        environment['BLOOD_CPU'] = 'generic'
    if target.is_musl:
        if musl_sysroot is None:
            raise RuntimeError('a musl target needs --musl-sysroot. Make the directory with blood/scripts/musl_sysroot.sh')
        environment['BLOOD_MUSL_SYSROOT'] = str(musl_sysroot)
        environment['BLOOD_CC'] = str(compiler_for_musl(musl_sysroot, folder))
    blood = shutil.which('blood') or str(Path.home() / '.blood' / 'bin' / 'blood')
    command = [blood, 'build', 'kiss.main', *BUILD_FLAGS, '--target', target.blood_name, '-o', str(binary)]
    print(f'> {" ".join(command)}', flush=True)
    subprocess.run([blood, 'pkg', 'fetch'], cwd=BLOOD_ROOT, env=environment, check=True)
    subprocess.run(command, cwd=BLOOD_ROOT, env=environment, check=True)


def check_binary(target: Target, binary: Path, version: str) -> None:
    """Refuses a program that would not start where the Rust release does."""
    if target.is_macos:
        foreign = [line for line in output_of('otool', '-L', binary).splitlines()[1:] if not line.strip().startswith(('/usr/lib/', '/System/'))]
        if foreign:
            raise RuntimeError(f'the program needs libraries that macOS does not have: {foreign}')
        subprocess.run(['codesign', '--verify', '--strict', str(binary)], check=True)
    else:
        needed = re.findall(r'\(NEEDED\).*\[(.+)\]', output_of('readelf', '-d', binary))
        if target.is_musl and needed:
            raise RuntimeError(f'the program for musl is not static, it needs {needed}')
        foreign = [name for name in needed if not re.match(r'(lib(c|m|dl|rt|pthread|gcc_s)\.so|ld-linux)', name)]
        if foreign:
            raise RuntimeError(f'the program needs {foreign} at its start. Load such a library when it is used')
        symbols = '' if target.is_musl else output_of('objdump', '-T', binary)
        versions = {tuple(map(int, v.split('.'))) for v in re.findall(r'GLIBC_(\d+\.\d+)', symbols)}
        if versions and max(versions) > MOST_GLIBC:
            newest = '.'.join(map(str, max(versions)))
            raise RuntimeError(f'the program needs glibc {newest}, and a release may need {MOST_GLIBC[0]}.{MOST_GLIBC[1]} at most. Build it on an older system, such as Debian 12')
    if runs_here(target):
        shown = output_of(binary, '--version').strip()
        if shown != f'kiss {version}':
            raise RuntimeError(f'the program calls itself {shown!r} and not kiss {version}')


def pack(target: Target, binary: Path, folder: Path) -> Path:
    name = f'kiss-{target.triple}'
    moment = int(os.environ.get('SOURCE_DATE_EPOCH') or output_of('git', '-C', REPOSITORY_ROOT, 'log', '-1', '--format=%ct'))
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w', format=tarfile.USTAR_FORMAT) as archive:

        def add(member: str, content: bytes | None, mode: int) -> None:
            entry = tarfile.TarInfo(member)
            entry.mode, entry.mtime = mode, moment
            if content is None:
                entry.type = tarfile.DIRTYPE
            else:
                entry.size = len(content)
            archive.addfile(entry, io.BytesIO(content or b''))

        add(name, None, 0o755)
        add(f'{name}/kiss', binary.read_bytes(), 0o755)
        for document in DOCUMENTS:
            add(f'{name}/{document}', (REPOSITORY_ROOT / document).read_bytes(), 0o644)
    path = folder / f'{name}.tar.gz'
    path.write_bytes(gzip.compress(data.getvalue(), 9, mtime=0))
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    (folder / f'{path.name}.sha256').write_text(f'{digest} *{path.name}\n')
    print(f'{path}: {path.stat().st_size:,} bytes, the program {binary.stat().st_size:,} bytes')
    return path


def check_install(target: Target, archive: Path, version: str) -> None:
    """Runs `install.sh` with this archive in a home directory of its own."""
    with tempfile.TemporaryDirectory(prefix='kiss-install-') as temporary:
        root = Path(temporary)
        release = root / 'releases' / 'download' / f'v{version}'
        release.mkdir(parents=True)
        (root / 'home').mkdir()
        for path in (archive, archive.with_name(f'{archive.name}.sha256')):
            shutil.copy(path, release)
        environment = {
            'PATH': '/usr/bin:/bin:/usr/sbin:/sbin', 'HOME': str(root / 'home'), 'SHELL': '/bin/sh', 'TMPDIR': str(root),
            'KISS_RELEASES_URL': f'file://{root}/releases', 'KISS_VERSION': version, 'KISS_TARGET': target.triple,
        }
        subprocess.run(['sh', str(REPOSITORY_ROOT / 'install.sh')], env=environment, check=True)
        installed = root / 'home' / '.local' / 'bin' / 'kiss'
        if not installed.stat().st_mode & stat.S_IXUSR or runs_here(target) and output_of(installed, '--version').strip() != f'kiss {version}':
            raise RuntimeError('install.sh installed a program that does not start')
    print(f'install.sh installs {archive.name}')


def parse_arguments() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--target', choices=sorted(TARGETS), help='default: the system of this machine')
    parser.add_argument('--out', type=Path, default=REPOSITORY_ROOT / 'target' / 'blood-distrib', help='directory for the archive')
    parser.add_argument('--musl-sysroot', type=Path, help='what blood/scripts/musl_sysroot.sh collected, for a musl target')
    parser.add_argument('--check-install', action='store_true', help='install the archive with install.sh into a temporary home')
    return parser.parse_args()


def main() -> None:
    args = parse_arguments()
    target = TARGETS[args.target or host_triple()]
    version = release_version()
    folder = args.out.resolve()
    folder.mkdir(parents=True, exist_ok=True)
    work = folder / f'build-{target.triple}'
    work.mkdir(exist_ok=True)
    binary = work / 'kiss'
    compile_kiss(target, binary, work, args.musl_sysroot.resolve() if args.musl_sysroot else None)
    check_binary(target, binary, version)
    archive = pack(target, binary, folder)
    if args.check_install:
        check_install(target, archive, version)


if __name__ == '__main__':
    try:
        main()
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        detail = f': {error.stderr.strip()}' if isinstance(error, subprocess.CalledProcessError) and error.stderr else ''
        print(f'error: {error}{detail}', file=sys.stderr)
        raise SystemExit(1) from error
