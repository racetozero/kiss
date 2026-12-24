"""Prints `cwd \\x1f home \\x1f prefix` lines for the `query` command of both oracle programs."""

import random

PARTS = ["~", "/", "..", ".", "src", "a b", "ö", "\\", "@", '"', "//", "", "x.rs", "~user"]
STARTS = ["@", '@"', "", "@@", '"', "@~", "@~/", "@/", "@../", "@\\"]
rng = random.Random(1)
for _ in range(20000):
    cwd = rng.choice(["/", "/work", "/work/one/two", "/a/../b"])
    home = rng.choice(["", "/home/me", "/", "/home/me/"])
    joined = rng.choice(["/", "", "\\"]).join(rng.choice(PARTS) for _ in range(rng.randrange(0, 5)))
    print(f"{cwd}\x1f{home}\x1f{rng.choice(STARTS)}{joined}")
