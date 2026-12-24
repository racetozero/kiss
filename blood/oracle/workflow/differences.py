"""Compares two oracle outputs case by case and prints the cases that differ.

Cases on which the Rust crate hung or panicked are counted apart: it deadlocks when it prints a value
that contains itself and panics on a huge `padStart`. The Blood package reports an error there.
"""

import sys


def cases(path: str) -> dict[str, str]:
    with open(path, encoding="utf-8", newline="") as file:
        parts = ("\n" + file.read()).split("\n=== ")[1:]
    return {name: body for name, _, body in (part.partition("\n") for part in parts)}


def main() -> None:
    rust, blood = cases(sys.argv[1]), cases(sys.argv[2])
    hung = [name for name, body in rust.items() if body.startswith("NO ANSWER")]
    bad = [name for name in rust.keys() | blood.keys() if name not in hung and rust.get(name) != blood.get(name)]
    for name in sorted(bad, key=int)[:20]:
        print(f"--- case {name}\nrust:\n{rust.get(name)}\nblood:\n{blood.get(name)}\n")
    print(f"{len(rust)} cases, {len(bad)} differences, {len(hung)} left out because the Rust crate hung or panicked")
    sys.exit(1 if bad else 0)


main()
