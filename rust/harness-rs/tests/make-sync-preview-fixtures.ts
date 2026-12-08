// Records countHarnessSyncChanges (src/services/harness-sync-preview.ts) for
// tests/sync_preview_fixtures.rs on generated scans, unions and extracted plugin material.
// Run from the repository root: bun rust/harness-rs/tests/make-sync-preview-fixtures.ts
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { countHarnessSyncChanges } from "../../../src/services/harness-sync-preview.ts";

let seed = 0x7a11e5;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = <T>(xs: T[]): T => xs[Math.floor(rand() * xs.length)];
const int = (n: number) => Math.floor(rand() * n);
const chance = (p: number) => rand() < p;

const PLATFORMS = ["claude-code", "cursor", "codex", "opencode", "gemini-cli"];
const TYPES = ["skill", "skill", "rule", "mcp_server", "agent", "command", "plugin", "plugin"];
const NAMES = ["a", "b", "c", "review"];

function resource(): Record<string, unknown> {
  const r: Record<string, unknown> = { type: pick(TYPES), name: pick(NAMES) };
  if (chance(0.03)) r.name = 7;
  if (chance(0.2)) r.namespace = pick(["", "ns", null]);
  if (chance(0.98)) r.content = pick(["x", "x\n", "y", "x\r\n"]);
  const m = rand();
  if (m < 0.1) r.metadata = null;
  else if (m < 0.9) {
    const meta: Record<string, unknown> = {};
    if (chance(0.3)) meta.source_kind = pick(["catalog", "marketplace", "local", "git", 1]);
    if (chance(0.15)) meta.claude_mcp_scope = pick(["local", "user"]);
    if (chance(0.3)) meta.v = pick([1, 2]);
    r.metadata = meta;
  }
  if (chance(0.4)) r.origin_ref = pick(["p@market", "plain", "", null, ["@"], ["a@b"]]);
  else if (chance(0.01)) r.origin_ref = 3;
  if (chance(0.8)) r.source = pick(["manual", "~/.claude.json#local:/p", "~/.codex/x", null]);
  else if (chance(0.03)) r.source = 4;
  return r;
}
const list = (n: number) => Array.from({ length: int(n) }, resource);

const cases: unknown[] = [];
for (let i = 0; i < 700; i++) {
  const platforms = Array.from({ length: 1 + int(4) }, () => pick(PLATFORMS));
  const slices = Array.from({ length: int(5) }, () => ({ platformId: pick(PLATFORMS), resources: list(6) }));
  const unionResources = chance(0.5) ? list(8) : slices.flatMap((s) => s.resources).filter(() => chance(0.7));
  if (chance(0.3)) for (const r of unionResources) if (chance(0.3)) r.content = "changed";
  const skills = Array.from({ length: int(4) }, () => ({ name: chance(0.02) ? 1 : pick(NAMES), dir: "/x" }));
  const extracted = { skills, resources: list(4), resourcePlugins: new Map() };
  let out: unknown;
  try {
    out = { ok: countHarnessSyncChanges({ platforms, slices, unionResources: unionResources as never, extracted: extracted as never }) };
  } catch (e) {
    out = { err: (e as Error).name };
  }
  cases.push({ platforms, slices, unionResources, skills, resources: extracted.resources, out });
}
const here = dirname(new URL(import.meta.url).pathname);
writeFileSync(join(here, "fixtures/sync-preview.json"), `${JSON.stringify(cases)}\n`);
console.log(`${cases.length} cases`);
