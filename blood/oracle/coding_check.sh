#!/bin/sh
# Compares the Blood `coding` package with the Rust crate on generated cases.
#
#   sh blood/oracle/coding_check.sh WORK_DIR [SEED] [SCALE] [GROUP...]
#
# WORK_DIR gets the two programs, the cases and both outputs. Set CARGO_TARGET_DIR to keep the Rust
# build elsewhere. HOME of both programs is in WORK_DIR. The groups are `run` (scripted sessions),
# `cross` (each build opens the files of the other), `foreign` (files of other programs), `list`,
# `times`, `resources` (settings, skills, prompts, project files, trust, the choice of the model),
# `talks` (cuts, summaries, the advisor, decision models), `live` (the editable context file),
# `inputs` (what a user types) and `headers` (YAML). A group prints `ok` when both sides are equal.
set -eu
work=$1
seed=${2:-1}
scale=${3:-1}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$work"
work=$(cd "$work" && pwd -P)
[ $# -gt 3 ] && shift 3 || set -- run cross foreign list times resources talks live inputs headers
target=${CARGO_TARGET_DIR:-$here/rust-coding/target}
rm -rf "$work/cases" "$work/out"
mkdir -p "$work/out"
python3 "$here/coding_cases.py" "$work/cases" "$seed" "$scale"
(cd "$here/rust-coding" && CARGO_TARGET_DIR="$target" cargo build --release --quiet)
(cd "$here/.." && blood build oracle.coding.main -o "$work/coding-cases" >/dev/null)

failed=0
# side NAME ARGS...: runs one program with a home of its own.
side() {
    name=$1
    shift
    program=$target/release/coding-oracle
    [ "$name" = blood ] && program=$work/coding-cases
    mkdir -p "$work/home"
    env -i PATH=/usr/bin:/bin TMPDIR="${TMPDIR:-/tmp}" HOME="$work/home" "$program" "$@"
}
report() {
    if cmp -s "$2" "$3"; then
        echo "ok   $1: $(wc -l <"$2" | tr -d ' ') equal lines"
    else
        echo "DIFF $1: diff $2 $3"
        failed=1
    fi
}

for group in "$@"; do
    out=$work/out/$group
    mkdir -p "$out"
    case $group in
    run)
        for name in rust blood; do
            mkdir -p "$out/$name/files"
            side $name run "$work/cases/sessions.jsonl" "$out/$name/files" >"$out/$name/stdout" || failed=1
            python3 "$here/coding_normal.py" "$out/$name" "$out/$name.txt"
        done
        report "scripted sessions" "$out/rust.txt" "$out/blood.txt"
        ;;
    cross)
        # Both builds open the files that each of them wrote.
        for writer in rust blood; do
            for name in rust blood; do
                rm -rf "$out/files"
                cp -R "$work/out/run/$writer/files" "$out/files"
                side $name open "$out/files" >"$out/$writer-by-$name" 2>"$out/$writer-by-$name.err" || failed=1
            done
            report "files of $writer, opened" "$out/$writer-by-rust" "$out/$writer-by-blood"
            report "files of $writer, warnings" "$out/$writer-by-rust.err" "$out/$writer-by-blood.err"
        done
        ;;
    foreign)
        for name in rust blood; do
            rm -rf "$out/files"
            cp -R "$work/cases/foreign" "$out/files"
            started=$(date +%s)
            side $name open "$out/files" >"$out/$name" 2>"$out/$name.err" || failed=1
            # An entry with a bad time stamp counts as written now.
            perl -pi -e 'BEGIN { $from = shift } s/"timestamp":(\d{13})\b/$1 >= $from * 1000 && $1 <= time * 1000 + 1000 ? "\"timestamp\":NOW" : $&/ge' "$started" "$out/$name"
        done
        report "foreign files" "$out/rust" "$out/blood"
        report "foreign files, warnings" "$out/rust.err" "$out/blood.err"
        ;;
    list | times | talks | live | inputs | headers)
        for name in rust blood; do
            if [ "$group" = list ]; then
                side $name list "$work/cases/foreign" "$work/cases/references.txt" >"$out/$name" || failed=1
            else
                file=$(ls "$work/cases/$group".*)
                side $name "$group" "$file" >"$out/$name" || failed=1
            fi
        done
        report "$group" "$out/rust" "$out/blood"
        ;;
    resources)
        for name in rust blood; do
            rm -rf "$out/files"
            cp -R "$work/cases/resources" "$out/files"
            side $name resources "$out/files" >"$out/$name" || failed=1
        done
        report "$group" "$out/rust" "$out/blood"
        ;;
    *)
        echo "unknown group $group. See the head of this script." >&2
        exit 2
        ;;
    esac
done
exit $failed
