// Records src/services/harness-resource-union.ts and src/services/reference-resources.ts for
// tests/resource_union_fixtures.rs: resourceIdentity, resourceFingerprint,
// unionHarnessResources, toPortableEmitResources, mergeReferenceResourceInputs and
// mainScanLacksPluginSkills on generated resources.
// Run from the repository root: bun rust/harness-rs/tests/make-resource-union-fixtures.ts
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import {
  resourceFingerprint,
  toPortableEmitResources,
  unionHarnessResources,
} from "../../../src/services/harness-resource-union.ts";
import {
  mainScanLacksPluginSkills,
  mergeReferenceResourceInputs,
  resourceIdentity,
} from "../../../src/services/reference-resources.ts";

let seed = 0x51ed27;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = <T>(xs: T[]): T => xs[Math.floor(rand() * xs.length)];
const int = (n: number) => Math.floor(rand() * n);
const chance = (p: number) => rand() < p;
const run = (fn: () => unknown) => {
  try {
    return { ok: fn() };
  } catch (e) {
    return { err: `${(e as Error).name}` };
  }
};

const TYPES = ["skill", "skill", "rule", "mcp_server", "mcp_server", "agent", "command", "hook", "env_var", "Skill"];
const NAMES = ["a", "b", "review", "Ünï", "x y", "", "0"];
const CONTENTS = ["a", "a\n", "a\r\n", "a\n\n\n", "", "\n", "a\r\nb\r\n", "é\u2028\u{1F600}", "line\rx", "a \n"];
const METAS = [
  {},
  { k: 1 },
  { k: 1.5e21 },
  { k: -0 },
  { k: 0.1 },
  { b: [1, "x", null, { z: true }] },
  { "2": 1, a: 2, "1": 3 },
  { claude_mcp_scope: "local" },
  { claude_mcp_scope: "user", transport: "stdio" },
  { nested: { "10": "x", y: "\u0007" } },
];
const SOURCES = ["manual", "~/.claude.json#local:/p", "~/.claude.json#local:", "~/.claude.json", "~/.claude/skills/a/SKILL.md", ".cursor/rules/r.mdc", ""];

function resource(): Record<string, unknown> {
  const r: Record<string, unknown> = {};
  if (!chance(0.02)) r.type = pick(TYPES);
  if (!chance(0.02)) r.name = chance(0.02) ? pick([1, null, ["p", null]]) : pick(NAMES);
  const ns = rand();
  if (ns < 0.15) r.namespace = null;
  else if (ns < 0.3) r.namespace = "";
  else if (ns < 0.45) r.namespace = pick(["ns", "plugin@1", 0]);
  if (chance(0.97)) r.content = pick(CONTENTS);
  else if (chance(0.5)) r.content = pick([1, null, ["a"]]);
  const m = rand();
  if (m < 0.05) r.metadata = null;
  else if (m > 0.08) r.metadata = structuredClone(pick(METAS));
  const s = rand();
  if (s < 0.1) r.source = null;
  else if (s < 0.97) r.source = pick(SOURCES);
  else if (s < 0.985) r.source = 5;
  if (chance(0.3)) r.origin_kind = pick(["manual", "plugin", null, ""]);
  if (chance(0.3)) r.origin_ref = pick(["ref", null, ""]);
  if (chance(0.2)) r.content_blob_ref = pick(["blob", null, ""]);
  if (chance(0.2)) r.id = pick(["old", 7]);
  if (chance(0.2)) r.harness_scope = pick([{ include: ["cursor"] }, null]);
  if (chance(0.1)) r.created_at = "2026-01-01";
  return r;
}
const resources = (n: number) => Array.from({ length: n }, resource);

const PLATFORMS = ["claude-code", "cursor", "codex", "opencode"];
function slices() {
  return Array.from({ length: 1 + int(4) }, () => {
    const res = resources(int(6));
    const slice: Record<string, unknown> = { platformId: pick(PLATFORMS), resources: res };
    if (chance(0.7)) {
      const entries: [string, number][] = [];
      for (const r of res) {
        if (chance(0.7)) entries.push([resourceIdentity(r as never), pick([0, 1, 5, 5, 10, 1.7e12, -3, 2.5])]);
      }
      if (chance(0.2)) entries.push(["skill:zz:", 9]);
      slice.mtimes = entries;
    }
    return slice;
  });
}

const cases: unknown[] = [];
for (let i = 0; i < 600; i++) {
  const r = resource();
  cases.push({ fn: "identity", resource: r, out: resourceIdentity(r as never) });
  cases.push({ fn: "fingerprint", resource: r, out: run(() => resourceFingerprint(r as never)) });
}
for (let i = 0; i < 400; i++) {
  const s = slices();
  const out = run(() =>
    unionHarnessResources(
      s.map((x) => ({
        platformId: x.platformId as string,
        resources: x.resources as never,
        mtimesMs: x.mtimes ? new Map(x.mtimes as [string, number][]) : undefined,
      })),
    ),
  );
  cases.push({ fn: "union", slices: s, out: JSON.parse(JSON.stringify(out)) });
}
// The same resource held by several harnesses, then a different body: which harness the
// later conflict names depends on the mtimes of the identical copies.
for (let i = 0; i < 120; i++) {
  const base = { type: "skill", name: "same", content: "body", metadata: {} };
  const s = Array.from({ length: 3 + int(2) }, (_, k) => {
    const changed = k > 1 && chance(0.6);
    const r = changed ? { ...base, content: `body ${k}` } : { ...base };
    const slice: Record<string, unknown> = { platformId: PLATFORMS[k % PLATFORMS.length], resources: [r] };
    if (chance(0.8)) slice.mtimes = [["skill:same:", pick([1, 5, 5, 10])]];
    return slice;
  });
  const out = run(() =>
    unionHarnessResources(
      s.map((x) => ({
        platformId: x.platformId as string,
        resources: x.resources as never,
        mtimesMs: x.mtimes ? new Map(x.mtimes as [string, number][]) : undefined,
      })),
    ),
  );
  cases.push({ fn: "union", slices: s, out: JSON.parse(JSON.stringify(out)) });
}
for (let i = 0; i < 400; i++) {
  const rs = resources(int(5));
  cases.push({ fn: "portable", resources: rs, out: JSON.parse(JSON.stringify(run(() => toPortableEmitResources(rs as never)))) });
}
for (let i = 0; i < 300; i++) {
  const main = resources(int(4));
  const plugin = resources(int(4));
  cases.push({
    fn: "merge",
    main,
    plugin,
    out: mergeReferenceResourceInputs(main as never, plugin as never),
    lacks: mainScanLacksPluginSkills(main as never, plugin as never),
  });
}

const here = dirname(new URL(import.meta.url).pathname);
writeFileSync(join(here, "fixtures/resource-union.json"), `${JSON.stringify(cases)}\n`);
console.log(`${cases.length} cases`);
