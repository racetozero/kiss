// An empty home, so that the settings and the logins of the developer change no test.
import { mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

process.env.HOME = mkdtempSync(join(tmpdir(), "kiss-home-"))
