// Records pairInstructionFiles (src/services/instruction-file-links.ts) for
// tests/instruction_links_fixtures.rs on generated file lists.
// Run from the repository root: bun rust/harness-rs/tests/make-instruction-links-fixtures.ts
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { pairInstructionFiles } from "../../../src/services/instruction-file-links.ts";

let seed = 0x1a57c0;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = <T>(xs: T[]): T => xs[Math.floor(rand() * xs.length)];
const int = (n: number) => Math.floor(rand() * n);
const chance = (p: number) => rand() < p;

const PATHS = [
  "AGENTS.md", "CLAUDE.md", ".claude/CLAUDE.md", ".codex/AGENTS.md", "sub\\AGENTS.md", "sub/CLAUDE.md",
  "AGENTS.md/", "agents.md", "CLAUDE.MD", ".cursor/rules/a.mdc", "GEMINI.md", "x/AGENTS.md.bak", "", "/",
  ".config/opencode/AGENTS.md", "a\\b\\CLAUDE.md",
];
const CONTENTS = ["shared", "shared\n", "shared\r\n", "shared\n\n", "other", "", "\n", "shared \n", "x\r\ny"];

function file(): Record<string, unknown> {
  const f: Record<string, unknown> = {};
  if (!chance(0.01)) f.path = chance(0.01) ? 3 : pick(PATHS);
  if (!chance(0.01)) f.content = chance(0.01) ? null : pick(CONTENTS);
  if (chance(0.3)) f.encoding = "utf8";
  if (chance(0.2)) f.ownership = [{ resource_id: "sync:a", kind: "file" }];
  return f;
}

const cases: unknown[] = [];
for (let i = 0; i < 1200; i++) {
  const files = Array.from({ length: int(7) }, file);
  const mode = pick(["copy", "symlink", "symlink", "clone"]);
  let out: unknown;
  try {
    out = { ok: pairInstructionFiles(files as never, mode as never) };
  } catch (e) {
    out = { err: (e as Error).name };
  }
  cases.push({ files, mode, out });
}
const here = dirname(new URL(import.meta.url).pathname);
writeFileSync(join(here, "fixtures/instruction-links.json"), `${JSON.stringify(cases)}\n`);
console.log(`${cases.length} cases`);
