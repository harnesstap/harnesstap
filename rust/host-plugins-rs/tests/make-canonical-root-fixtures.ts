// Records `resolveCanonicalHostPluginRoot({ harnesstapDir, originRef, version })` of
// src/services/package-cache/host-plugin.ts for tests/canonical_root_fixtures.rs: refs with
// and without a marketplace (slashes and backslashes in names, several `@`), versions that
// are missing, blank, padded or hold separators, the package cache folder present with a
// manifest that validates or not, and a package cache entry for the ref pointing inside or
// outside HarnessTap's folder. Each case starts from a fresh database and folder.
// Run from the repository root: bun rust/host-plugins-rs/tests/make-canonical-root-fixtures.ts
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import { upsertPackageCacheEntry } from "../../../src/models/package-cache-entry.ts";
import { resolveCanonicalHostPluginRoot } from "../../../src/services/package-cache/host-plugin.ts";

const HOME = "/tmp/ht-canonical-root";
const HT = `${HOME}/.ht`;

let seed = 0xca70;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = <T>(xs: T[]): T => xs[Math.floor(rand() * xs.length)]!;
const chance = (p: number) => rand() < p;

const REFS = ["p@mp", "p@mp", "a/b@m\\k", "p", "@mp", "p@", "a@b@c", "x y@ m ", "p@a/b", "..@..", "p@."];
const VERSIONS = [null, undefined, "", "  ", "1.0.0", "1.0.0", " 1.0.0 ", "1/2", "a\\b", "abcdef0", "\ufeff1.0.0"];
const MANIFESTS = ['{"name":"p"}', '{"name":"p"}', '{"name":""}', "{", '{"name":"p","description":3}', null];
const RELATIVE = ["cache/packages/host-plugin/mp/p/1.0.0", "other/p", "../outside", "/tmp/ht-canonical-root/abs", "", "."];

function plant(dir: string, files: Array<{ path: string; text: string }>) {
  const text = pick(MANIFESTS);
  mkdirSync(dir, { recursive: true });
  if (text === null) return;
  const path = join(dir, pick([".claude-plugin/plugin.json", "plugin.json", ".cursor-plugin/plugin.json"]));
  mkdirSync(join(path, ".."), { recursive: true });
  writeFileSync(path, text);
  files.push({ path, text });
}

process.env.HARNESSTAP_HOME = HT;
process.env.HOME = HOME;
const cases: unknown[] = [];
for (let i = 0; i < 800; i++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HT, { recursive: true });
  initializeSchema(getDb());
  const originRef = pick(REFS);
  const version = pick(VERSIONS);
  const dirs: string[] = [];
  const files: Array<{ path: string; text: string }> = [];
  if (chance(0.5)) {
    const at = originRef.lastIndexOf("@");
    const name = at <= 0 ? originRef : originRef.slice(0, at);
    const mp = at <= 0 ? "" : originRef.slice(at + 1);
    const v = (version ?? "").trim();
    const dir = join(HT, "cache/packages", "host-plugin", mp.replace(/[/\\]/g, "_"), name.replace(/[/\\]/g, "_"), v.replace(/[/\\]/g, "_"));
    dirs.push(dir);
    plant(dir, files);
  }
  let entry: { origin_ref: string; resolved_key: string; relative_path: string } | null = null;
  if (chance(0.5)) {
    entry = {
      origin_ref: chance(0.85) ? originRef : "q@mp",
      resolved_key: chance(0.8) ? (version ?? "").trim() : (version ?? ""),
      relative_path: pick(RELATIVE),
    };
    upsertPackageCacheEntry({ kind: "host_plugin", ...entry });
    if (chance(0.7)) {
      const dir = join(HT, entry.relative_path);
      dirs.push(dir);
      plant(dir, files);
    }
  }
  let out: unknown;
  try {
    out = resolveCanonicalHostPluginRoot({ harnesstapDir: HT, originRef, version }) ?? null;
  } catch (e) {
    out = { error: `${(e as Error).name}: ${(e as Error).message}` };
  }
  cases.push({ originRef, version: version ?? null, dirs, files, entry, out });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/canonical-root.json", import.meta.url), `${JSON.stringify({ home: HOME, cases })}\n`);
const hits = cases.filter((c) => typeof (c as { out: unknown }).out === "string").length;
console.log(`cases ${cases.length}, found ${hits}`);
