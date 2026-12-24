// Builds native/PLATFORM/kiss.node: the Blood library as an archive, and the N-API layer in C.
// BLOOD and CC name other tools than ~/.blood/bin/blood and clang.
import { spawnSync } from "node:child_process"
import { mkdirSync, rmSync } from "node:fs"
import { homedir } from "node:os"
import { join, resolve } from "node:path"

function run(program, args, options = {}) {
  const done = spawnSync(program, args, { stdio: "inherit", ...options })
  if (done.error) throw new Error(`Could not start ${program}: ${done.error.message}. Install it or name it in the environment`)
  if (done.status !== 0) process.exit(done.status ?? 1)
}

const folder = resolve("native", process.env.KISS_NODE_PLATFORM ?? `${process.platform}-${process.arch}`)
const build = resolve("../../build/node")
mkdirSync(folder, { recursive: true })
mkdirSync(build, { recursive: true })
const archive = join(build, "libkiss.a")
// The linker keeps the members of an old archive.
rmSync(archive, { force: true })
run(
  process.env.BLOOD ?? join(homedir(), ".blood/bin/blood"),
  ["build", "embed", "--emit", "staticlib", "--emit-header", join(build, "kiss.h"), "-o", archive],
  { cwd: resolve("../..") },
)
const isMac = process.platform === "darwin"
run(process.env.CC ?? "clang", [
  "-std=c11",
  "-O2",
  "-Wall",
  "-Wextra",
  "-DNAPI_VERSION=8",
  "-DBUILDING_NODE_EXTENSION",
  "-Inode_modules/node-api-headers/include",
  `-I${build}`,
  "src/kiss_node.c",
  archive,
  "-o",
  join(folder, "kiss.node"),
  // Node supplies the napi functions when it loads the addon, and nothing else is visible.
  ...(isMac
    ? ["-bundle", "-undefined", "dynamic_lookup", "-Wl,-dead_strip", "-Wl,-x", "-mmacosx-version-min=15.0", "-Wl,-exported_symbols_list,src/exports.txt"]
    : ["-shared", "-fPIC", "-Wl,--gc-sections", "-Wl,--exclude-libs,ALL", "-s", "-lpthread", "-ldl", "-lm"]),
])
