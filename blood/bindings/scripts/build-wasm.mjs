// Builds a browser package: bun ../scripts/build-wasm.mjs kernel kiss_core_wasm [env.kiss_wait]
//
// Run it in the folder of the package. It compiles the Blood package, makes the result smaller with
// wasm-opt, lets the named import stop the module (Asyncify), and puts the loader beside it in pkg/,
// under the names that wasm-pack gives to the Rust package.
//
// Needed: blood, a Clang with the wasm32 target and wasm-ld (Homebrew's llvm and lld, or emsdk), and
// wasm-opt from Binaryen. BLOOD, BLOOD_CC, BLOOD_WASM_LD and WASM_OPT name other ones than PATH has.
import { spawnSync } from "node:child_process"
import { copyFileSync, mkdirSync, rmSync } from "node:fs"
import { homedir } from "node:os"
import { join, resolve } from "node:path"

const [entry, name, stoppable] = process.argv.slice(2)
if (!entry || !name) throw new Error("usage: build-wasm.mjs BLOOD_PACKAGE OUTPUT_NAME [STOPPABLE_IMPORT]")
// Keeps the names of the functions, and traps where a call between an export and the import that can
// stop the module is not a direct one.
const debug = process.env.KISS_WASM_DEBUG === "1"

function run(program, args, options = {}) {
  const done = spawnSync(program, args, { stdio: "inherit", ...options })
  if (done.error) throw new Error(`Could not start ${program}: ${done.error.message}. Install it or name it in the environment`)
  if (done.status !== 0) process.exit(done.status ?? 1)
}

const pkg = resolve("pkg")
mkdirSync(pkg, { recursive: true })
const raw = join(pkg, `${name}.raw.wasm`)
run(
  process.env.BLOOD ?? join(homedir(), ".blood/bin/blood"),
  ["build", entry, "--target", "wasm32-unknown-unknown", "--emit", "cdylib", "--opt", "z", ...(debug ? ["--symbols"] : []), "-o", raw],
  { cwd: resolve(import.meta.dirname, "../..") },
)
// What every browser has had since 2021, and the same as in the Rust packages, with SIMD.
const features = ["bulk-memory", "nontrapping-float-to-int", "sign-ext", "mutable-globals", "simd"]
run(process.env.WASM_OPT ?? "wasm-opt", [
  raw,
  "-Oz",
  ...features.map((feature) => `--enable-${feature}`),
  // Every call between the exports and the import is a direct one, so the others stay as they are.
  ...(stoppable
    ? [
        "--asyncify",
        `--pass-arg=asyncify-imports@${stoppable}`,
        "--pass-arg=asyncify-ignore-indirect",
        ...(debug ? ["--pass-arg=asyncify-asserts"] : ["-Oz"]),
      ]
    : []),
  ...(debug ? ["-g"] : ["--strip-debug", "--strip-producers"]),
  "-o",
  join(pkg, `${name}_bg.wasm`),
])
rmSync(raw)
// One file with what scripts/module.js shares. The first line names the types for Deno.
run("bun", ["build", join("js", `${name}.js`), "--format=esm", `--banner=/* @ts-self-types="./${name}.d.ts" */`, `--outfile=${join(pkg, `${name}.js`)}`])
copyFileSync(join("js", `${name}.d.ts`), join(pkg, `${name}.d.ts`))
