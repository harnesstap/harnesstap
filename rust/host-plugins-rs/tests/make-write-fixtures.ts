// Records the fixed writeInstalledPluginRecord (src/plugins/claude-installed.ts) for
// tests/write_fixtures.rs: the file it leaves, its error, and the removal backups it
// records. Run from the repository root: bun rust/host-plugins-rs/tests/make-write-fixtures.ts
//
// Each case starts from a fresh database and HOME (HARNESSTAP_HOME under it) holding
// the case's `before` file (absent when null, a folder when `dir`).
import { mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import { listApplyRemovalBackups } from "../../../src/models/apply-removal-backup.ts";
import { mergeInstalledPluginRecordContent, writeInstalledPluginRecord } from "../../../src/plugins/claude-installed.ts";

const HOME = "/tmp/ht-installed-write-fixture";
const HT = `${HOME}/.ht`;
const PATH = `${HOME}/.claude/plugins/installed_plugins.json`;

let seed = 0x1d5eed;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = <T>(xs: T[]): T => xs[Math.floor(rand() * xs.length)]!;
const chance = (p: number) => rand() < p;

const SCOPES = ["user", "project", "local", null, 5, undefined];
const REFS = ["demo@mkt", "other@mkt", "__proto__", "10", "constructor", "a@b@c"];

function row(): unknown {
  if (chance(0.08)) return pick([null, 5, "s", [], true]);
  const out: Record<string, unknown> = {};
  const scope = pick(SCOPES);
  if (scope !== undefined) out.scope = scope;
  out.installPath = pick(["cache/m/p/1.0.0", "/abs/p", ""]);
  out.version = pick(["1.0.0", "0.9.0", 3]);
  if (chance(0.4)) out.gitCommitSha = "abc";
  if (chance(0.3)) out.hostOnly = { keep: true };
  if (chance(0.2)) out["2"] = "index key";
  return out;
}

function plugins(): string {
  const r = rand();
  if (r < 0.05) return pick(["null", "[]", "\"s\"", "5"]);
  const parts: string[] = [];
  for (const ref of REFS) {
    if (!chance(0.4)) continue;
    const value = chance(0.08)
      ? JSON.stringify(pick([{ scope: "user" }, "rows", 5, null]))
      : JSON.stringify(Array.from({ length: 1 + Math.floor(rand() * 3) }, row));
    parts.push(`${JSON.stringify(ref)}: ${value}`);
  }
  return `{${parts.join(", ")}}`;
}

function before(): string | null | { dir: true } {
  const r = rand();
  if (r < 0.1) return null;
  if (r < 0.13) return { dir: true };
  if (r < 0.2) return pick(["{ not json", "[]", "\"text\"", "5", "null", "", "\ufeff{}"]);
  const keys: string[] = [];
  if (chance(0.85)) keys.push(`"version": ${pick(["2", "1", "null", "\"2\""])}`);
  if (chance(0.9)) keys.push(`"plugins": ${plugins()}`);
  if (chance(0.4)) keys.push(`"hostSchema": "claude-installed/3"`);
  if (chance(0.2)) keys.push(`"10": "index"`);
  if (chance(0.15)) keys.push(`"__proto__": {"polluted": true}`);
  if (chance(0.3)) keys.unshift(`"lastSync": {"at": "2026-01-02"}`);
  return `{${keys.join(", ")}}`;
}

function record(): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  const scope = pick(SCOPES);
  if (scope !== undefined) out.scope = scope;
  out.installPath = pick(["cache/m/p/2.0.0", "/abs/q"]);
  out.version = pick(["2.0.0", "1.0.0"]);
  if (chance(0.3)) out.lastUpdated = "2026-03-01T00:00:00.000Z";
  if (chance(0.2)) out.gitCommitSha = "def";
  return out;
}

process.env.HARNESSTAP_HOME = HT;
process.env.HOME = HOME;
const cases: unknown[] = [];
for (let i = 0; i < 400; i++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HT, { recursive: true });
  initializeSchema(getDb());
  const start = before();
  if (start !== null) {
    mkdirSync(`${HOME}/.claude/plugins`, { recursive: true });
    if (typeof start === "string") writeFileSync(PATH, start);
    else mkdirSync(PATH);
  }
  const ref = pick(REFS);
  const rec = record();
  const applyId = `apply-${i}`;
  const snapshotId = chance(0.3) ? `snap-${i}` : null;
  const out: Record<string, unknown> = { before: start, ref, record: rec, applyId, snapshotId };
  try {
    writeInstalledPluginRecord(HOME, ref, rec as never, { applyId, snapshotId });
  } catch (error) {
    out.error = error instanceof Error ? error.message : String(error);
  }
  let after: string | null = null;
  try {
    after = statSync(PATH).isDirectory() ? "<dir>" : readFileSync(PATH, "utf8");
  } catch {
    after = null;
  }
  out.after = after;
  out.backups = listApplyRemovalBackups({ apply_id: applyId }).map((b) => ({
    relative_path: b.relative_path,
    snapshot_id: b.snapshot_id,
    content: b.content.toString("base64"),
    mode: b.mode,
    in_trash: b.in_trash,
  }));
  cases.push(out);
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
// The shared merge on its own, as the Claude host plugin serializer calls it: the text
// in, the text out or the refusal.
const merges: unknown[] = [];
for (let i = 0; i < 400; i++) {
  const start = before();
  const raw = start === null || typeof start === "object" ? undefined : start;
  const ref = pick(REFS);
  const rec = record();
  const out: Record<string, unknown> = { raw: raw ?? null, ref, record: rec };
  try {
    out.result = mergeInstalledPluginRecordContent(raw, ref, rec as never, "/label/installed_plugins.json");
  } catch (error) {
    out.error = error instanceof Error ? error.message : String(error);
  }
  merges.push(out);
}
writeFileSync(new URL("./fixtures/installed-write.json", import.meta.url), `${JSON.stringify({ home: HOME, cases, merges })}\n`);
const errors = cases.filter((c) => (c as { error?: string }).error).length;
console.log(`${cases.length} cases, ${errors} refused; ${merges.length} merges, ${merges.filter((m) => (m as { error?: string }).error).length} refused`);
