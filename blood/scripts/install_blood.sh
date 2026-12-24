#!/bin/sh
# Installs the Blood compiler that `blood/workspace.blood` names into ~/.blood, for CI and containers.
# The digests are kept here, so a changed release file on the server is refused. For another version,
# take the lines from SHA256SUMS.txt of its release.
#
#   sh blood/scripts/install_blood.sh && export PATH="$HOME/.blood/bin:$PATH"
set -eu
version=0.0.22
case "$(uname -sm)" in
    "Linux x86_64") host=linux-x86_64 digest=f2189452575967f00d754e8a9c67dc6a915f9d8e8110b65514dcf52547e20b7b ;;
    "Linux aarch64") host=linux-arm64 digest=2a40114ff137097ea3910351f8859762712af567d5d4387ccf92ed15071da468 ;;
    "Darwin arm64") host=macos-arm64 digest=c25990eff1787df0a1be04a66173f5f46c32d0c9c90766ec3b28a70d6f17d5c4 ;;
    *) echo "there is no Blood compiler for $(uname -sm). Use macOS on Apple silicon, or Linux on x86-64 or arm64" >&2; exit 1 ;;
esac
pinned=$(sed -n 's/.*toolchain: "\(.*\)".*/\1/p' "$(dirname "$0")/../workspace.blood")
[ "$pinned" = "$version" ] || { echo "blood/workspace.blood asks for Blood $pinned and this script knows the digests of $version. Update both" >&2; exit 1; }

folder=$HOME/.blood/toolchains/v$version
if [ ! -x "$folder/blood" ]; then
    temporary=$(mktemp -d)
    trap 'rm -rf "$temporary"' EXIT
    archive=$temporary/blood.tar.gz
    curl --proto '=https' --tlsv1.2 -fsSL --retry 5 --retry-all-errors -o "$archive" \
        "https://github.com/anomalyco/blood/releases/download/v$version/blood-$version-$host.tar.gz"
    if command -v sha256sum >/dev/null; then actual=$(sha256sum "$archive"); else actual=$(shasum -a 256 "$archive"); fi
    [ "${actual%% *}" = "$digest" ] || { echo "the archive of Blood $version for $host has the digest ${actual%% *}, expected $digest" >&2; exit 1; }
    mkdir -p "$folder"
    tar -xzf "$archive" -C "$folder"
fi
mkdir -p "$HOME/.blood/bin"
ln -sfn "toolchains/v$version" "$HOME/.blood/default"
ln -sfn ../default/blood "$HOME/.blood/bin/blood"
"$HOME/.blood/bin/blood" --version
