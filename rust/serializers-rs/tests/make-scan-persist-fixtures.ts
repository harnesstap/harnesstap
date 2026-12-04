// Records the persisting half of src/services/scanner.ts for tests/scan_persist_fixtures.rs:
// persistScanResults (with cleanupSharedInstructionDuplicates), reconcileLocalSnapshotScan,
// applyScanConflicts and persistPluginSourceScanResults, over random scan results and a library
// seeded with rows that collide with them (each conflict policy, namespaces, origins, live
// library refs, synthetic `<harness>-instructions` duplicates of AGENTS.md).
// Each scenario runs against a fresh database with the clock pinned per call (setSystemTime);
// ULIDs are compared after renaming them in order of appearance, as in models-rs.
// Run from the repository root: bun rust/serializers-rs/tests/make-scan-persist-fixtures.ts
import { setSystemTime } from "bun:test";
import { rmSync, writeFileSync } from "node:fs";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import { createResource } from "../../../src/models/resource.ts";
import * as scanner from "../../../src/services/scanner.ts";

const HOME = "/tmp/ht-scan-persist-fixture";
const BASE = Date.parse("2026-01-01T00:00:00.000Z");
process.env.HARNESSTAP_HOME = HOME;

let seed = 0x9e3779b9;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = <T>(xs: readonly T[]): T => xs[Math.floor(rand() * xs.length)]!;
const int = (n: number) => Math.floor(rand() * n);
const chance = (p: number) => rand() < p;
const maybe = <T>(p: number, v: () => T): T | undefined => (chance(p) ? v() : undefined);

const TYPES = ["skill", "agent", "rule", "mcp_server", "plugin", "skill"] as const;
const NAMES = ["alpha", "beta"];
const PLATFORMS = ["claude-code", "codex", "cursor", "shared"];
const SYNTHETIC = ["agents-instructions", "codex-instructions", "claude-code-instructions", "cursor-instructions", "other"];
const NAMESPACES = ["", "project", "project", "p1"];
const ORIGINS = ["/w/p", "/w/q", ""];
const CONTENTS = ["Body\n", "Other\n", ""];

function metadata(type: string): Record<string, unknown> {
  if (type === "rule") return pick([{ globs: [], always_apply: true }, { globs: ["*.ts"], always_apply: false }]);
  if (type === "mcp_server") return pick([{ command: "npx", args: ["-y", "a"] }, { url: "https://x" }]);
  return pick([{}, { content_status: "live" }, { k: 1 }]);
}

function scanned(): Record<string, unknown> {
  // "mcp" is no resource type: SQLite refuses the row (a CHECK constraint)
  const type = chance(0.25) ? "instruction" : chance(0.02) ? "mcp" : pick(TYPES);
  const instruction = type === "instruction";
  const r: Record<string, unknown> = {
    type,
    name: instruction ? pick(SYNTHETIC) : pick(NAMES),
    description: pick(["", "d"]),
    content: pick(CONTENTS),
    metadata: metadata(type),
    source: instruction ? pick(["AGENTS.md", "CLAUDE.md"]) : `.x/${pick(NAMES)}.md`,
  };
  if (chance(0.15)) r.namespace = pick(NAMESPACES);
  if (chance(0.15)) r.origin_kind = pick(["local_snapshot", "manual", "marketplace_link"]);
  if (chance(0.15)) r.origin_ref = pick(ORIGINS);
  return r;
}

function results() {
  return Array.from({ length: int(4) }, () => ({
    platformId: pick(PLATFORMS),
    resources: Array.from({ length: int(5) }, scanned),
  }));
}

function seedRow() {
  let r = scanned();
  while (r.type === "mcp") r = scanned();
  return {
    ...r,
    namespace: pick(NAMESPACES),
    origin_kind: pick(["local_snapshot", "manual", "marketplace_link"]),
    origin_ref: pick(ORIGINS),
  };
}

function imports() {
  return Array.from({ length: int(3) }, () => ({
    // "local" is no source kind: SQLite refuses the snapshot
    source_kind: chance(0.05) ? "local" : pick(["marketplace", "marketplace", "claude-plugin", "skill-package"]),
    source_label: pick(["mk", "lbl", ""]),
    plugin_name: pick(["p1", "p2"]),
    ...(chance(0.5) ? { plugin_version: pick(["1.0.0", "2.0.0"]) } : {}),
    metadata: pick([{}, { marketplace_name: "mkt" }, { marketplace_name: 7 }, { x: [1] }]),
    resources: Array.from({ length: int(4) }, () => {
      const r = scanned();
      delete r.namespace;
      delete r.origin_kind;
      delete r.origin_ref;
      return r;
    }),
  }));
}

function options() {
  const o: Record<string, unknown> = {};
  const policy = maybe(0.8, () => pick(["skip", "overwrite", "fail", "prompt"]));
  if (policy) o.conflictPolicy = policy;
  const ns = maybe(0.6, () => pick(NAMESPACES));
  if (ns !== undefined) o.namespace = ns;
  const origin = maybe(0.6, () => pick(ORIGINS));
  if (origin !== undefined) o.originRef = origin;
  return chance(0.1) ? undefined : o;
}

type Op = { fn: string; args: unknown[] };

function ops(): Op[] {
  const out: Op[] = [];
  for (let i = int(7); i > 0; i--) out.push({ fn: "createResource", args: [seedRow()] });
  for (let i = 1 + int(3); i > 0; i--) {
    const kind = pick(["persist", "persist", "reconcile", "plugin", "apply"]);
    if (kind === "persist") {
      const o = options();
      out.push({ fn: "persistScanResults", args: [results(), o] });
      if (["fail", "prompt"].includes(o?.conflictPolicy as string) && chance(0.7)) {
        out.push({ fn: "applyScanConflicts", args: [{ $ref: [out.length - 1, "conflicts"] }, pick(["overwrite", "skip"])] });
      }
    }
    else if (kind === "reconcile") out.push({ fn: "reconcileLocalSnapshotScan", args: [pick(ORIGINS), results(), ...(chance(0.7) ? [pick(NAMESPACES)] : [])] });
    else if (kind === "plugin") out.push({ fn: "persistPluginSourceScanResults", args: [imports()] });
    else {
      const at = out.findLastIndex((op) => op.fn === "persistScanResults");
      if (at >= 0) out.push({ fn: "applyScanConflicts", args: [{ $ref: [at, "conflicts"] }, pick(["overwrite", "skip"])] });
    }
  }
  return out;
}

const fns: Record<string, (...args: never[]) => unknown> = {
  createResource,
  persistScanResults: scanner.persistScanResults,
  reconcileLocalSnapshotScan: scanner.reconcileLocalSnapshotScan,
  applyScanConflicts: scanner.applyScanConflicts,
  persistPluginSourceScanResults: scanner.persistPluginSourceScanResults,
};

function resolve(value: unknown, results: unknown[]): unknown {
  if (Array.isArray(value)) return value.map((v) => resolve(v, results));
  if (value && typeof value === "object") {
    const o = value as Record<string, unknown>;
    if ("$ref" in o) {
      const [i, field] = o.$ref as [number, string];
      return (results[i] as Record<string, unknown> | undefined)?.[field] ?? [];
    }
    return Object.fromEntries(Object.entries(o).map(([k, v]) => [k, resolve(v, results)]));
  }
  return value;
}

function plain(value: unknown): unknown {
  return JSON.parse(
    JSON.stringify(value ?? null, (_k, v) => (v instanceof Map ? [...v] : v)),
  );
}

function dump(): Record<string, unknown[]> {
  const db = getDb();
  const out: Record<string, unknown[]> = {};
  for (const name of ["resources", "imported_snapshots"]) {
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length > 0) out[name] = plain(rows) as unknown[];
  }
  return out;
}

const scenarios = Array.from({ length: 600 }, (_, n) => {
  const list = ops();
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  initializeSchema(getDb());
  const results: unknown[] = [];
  const calls = list.map((op, i) => {
    setSystemTime(new Date(BASE + i * 1000));
    const args = resolve(op.args, results) as never[];
    try {
      const result = fns[op.fn]!(...args);
      results.push(result);
      return { ...op, result: plain(result) };
    } catch (error) {
      results.push(undefined);
      return { ...op, error: error instanceof Error ? error.message : String(error) };
    }
  });
  return { name: `s${n}`, calls, dump: dump() };
});
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync(
  new URL("./fixtures/scan-persist.json", import.meta.url),
  `${JSON.stringify({ home: HOME, scenarios })}\n`,
);
const calls = scenarios.flatMap((s) => s.calls);
console.log(
  `${scenarios.length} scenarios, ${calls.length} calls, ${calls.filter((c) => "error" in c).length} errors`,
  Object.fromEntries(Object.keys(fns).map((f) => [f, calls.filter((c) => c.fn === f).length])),
);
