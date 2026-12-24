#!/bin/sh
# Highlights every sample with the Rust and the Blood renderer and compares the bytes.
#
#   ./run.sh            the committed samples
#   ./run.sh FILE       a file of NUL-terminated language, code, language, code, ...
#   ./run.sh --spans    every pattern on every line of the samples, against Oniguruma
set -eu
cd "$(dirname "$0")"
blood=../..
export PATH="$HOME/.blood/bin:$PATH"
mkdir -p "$blood/build"
cargo build --release --quiet
bin=target/release
"$bin/samples" samples.txt > "$blood/build/samples.bin"

if [ "${1-}" = --spans ]; then
    (cd "$blood" && blood build oracle.spans.main -o build/spans)
    "$bin/survey" "$blood/build/patterns.bin" | tail -1
    # One item per line of code; the lines keep their newlines.
    "$bin/samples" --lines samples.txt > "$blood/build/lines.bin"
    "$bin/spans" "$blood/build/patterns.bin" "$blood/build/lines.bin" | sed 's/ refused.*/ refused/' > "$blood/build/spans.rust"
    "$blood/build/spans" "$blood/build/patterns.bin" "$blood/build/lines.bin" | sed 's/ refused.*/ refused/' > "$blood/build/spans.blood"
    diff "$blood/build/spans.rust" "$blood/build/spans.blood" > "$blood/build/spans.diff" || {
        echo "$(grep -c '^<' "$blood/build/spans.diff") patterns differ, see blood/build/spans.diff"
        exit 1
    }
    echo "$(wc -l < "$blood/build/spans.rust" | tr -d ' ') patterns, 0 differences"
    exit 0
fi

(cd "$blood" && blood build oracle.highlight.main -o build/highlight)
samples=${1:-$blood/build/samples.bin}
"$bin/render" "$samples" > "$blood/build/render.rust"
"$blood/build/highlight" "$samples" > "$blood/build/render.blood"
"$blood/build/highlight" --exact "$samples" > "$blood/build/render.exact"
if cmp "$blood/build/render.rust" "$blood/build/render.blood" && cmp "$blood/build/render.rust" "$blood/build/render.exact"; then
    echo "$(grep -c '^== ' "$blood/build/render.rust") blocks, $(wc -l < "$blood/build/render.rust" | tr -d ' ') lines, 0 differences"
else
    echo "the output differs: compare blood/build/render.rust and blood/build/render.blood"
    exit 1
fi
