// Records `listExistingInstallRoots(originRef, homeRoot)` of src/services/resource-sync.ts (the
// default mode of `resolveInstallRoot`) for tests/existing_roots_fixtures.rs over random homes on
// disk, generated as tests/make-native-root-fixtures.mjs does, plus HarnessTap's own package cache
// copies (`cache/packages/host-plugin/<marketplace>/<plugin>/<version>`, with or without a plugin)
// and package cache entries for them. Each case starts from a fresh database. Errors are recorded
// as messages.
// Run from the repository root: bun rust/host-plugins-rs/tests/make-existing-roots-fixtures.ts
// @ts-nocheck
import { lstatSync, mkdirSync, readdirSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import { upsertPackageCacheEntry } from "../../../src/models/package-cache-entry.ts";
import { listExistingInstallRoots } from "../../../src/services/resource-sync.ts";
import { clearCursorPluginInstallsCache } from "../../../src/plugins/cursor-inventory.ts";

const ROOT = "/tmp/ht-existing-roots";
rmSync(ROOT, { recursive: true, force: true });
mkdirSync(`${ROOT}/cwd`, { recursive: true });
process.chdir(`${ROOT}/cwd`);

let seed = 0xe815;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
// Every folder and file gets one fixed mtime, so the Cursor inventory's newest-version pick
// (later mtime, then later name) never depends on how fast the tree was written.
const FIXED_TIME = 1_767_225_600;
function fixTimes(path) {
  let st;
  try { st = lstatSync(path); } catch { return; }
  if (st.isSymbolicLink()) return;
  if (st.isDirectory()) for (const name of readdirSync(path)) if (!name.startsWith("harnesstap.db")) fixTimes(join(path, name));
  utimesSync(path, FIXED_TIME, FIXED_TIME);
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

const REFS = ["p@mp", "p@mp", "p@mp", "p", "p", "p@local", "superpowers@obra", "superpowers", "./rel", "../rel", "@mp", "p@", "a@b@c", "p@constructor", "p@toString", "q@mp"];
const VERSION_SETS = [["1.0.0"], ["1.0.0", "2.0.0"], ["1.10.0", "1.9.0"], ["abcdef0", "1.0.0"], ["main", "dev"], ["1.0.0-beta", "1.0.0"], ["0.9.0", "abcdef0", "main"]];
const MANIFEST = ['{"name":"p"}', '{"name":"p","version":"1.0.0"}', "{", '{"name":""}'];

function plugin(entries, dir) {
  const r = int(5);
  entries.push({ path: dir, kind: "dir" });
  if (r === 0) return;
  entries.push({ path: join(dir, pick([".claude-plugin/plugin.json", "plugin.json", ".cursor-plugin/plugin.json"])), kind: "file", text: r === 1 ? pick(MANIFEST) : MANIFEST[0] });
}
function versions(entries, dir) {
  entries.push({ path: dir, kind: "dir" });
  for (const v of pick(VERSION_SETS)) if (chance(0.85)) plugin(entries, join(dir, v));
  if (chance(0.1)) entries.push({ path: join(dir, "link"), kind: "link", target: join(dir, "1.0.0") });
  if (chance(0.1)) entries.push({ path: join(dir, "file"), kind: "file", text: "x" });
}

const cases = [];
for (let i = 0; i < 1500; i++) {
  const home = `${ROOT}/h${i}`;
  const ht = `${home}/.ht`;
  process.env.HARNESSTAP_HOME = ht;
  closeDb();
  mkdirSync(ht, { recursive: true });
  initializeSchema(getDb());
  const ref = pick(REFS);
  const entries = [{ path: home, kind: "dir" }];
  const name = (ref.split("@")[0] || "p").replace(/^\.\.?\//, "");
  const mp = ref.split("@")[1] ?? "mp";
  const plugins = join(home, ".claude", "plugins");
  if (chance(0.5)) {
    const installPath = pick([join(plugins, "cache", "mp", name, "1.0.0"), join(home, "elsewhere"), join(ROOT, "outside", `o${i}`), "cache/mp/p/1.0.0", ""]);
    const record = { scope: pick(["user", "project"]), installPath, version: "1.0.0" };
    if (chance(0.4)) record.installedAt = "2026-01-01T00:00:00.000Z";
    const recordRef = pick([ref, `${name}@mp`, `${name}@local`, "other@mp"]);
    entries.push({ path: join(plugins, "installed_plugins.json"), kind: "file", text: chance(0.05) ? "{" : JSON.stringify({ version: 2, plugins: { [recordRef]: [record] } }) });
    if (chance(0.6) && installPath.startsWith("/")) plugin(entries, installPath);
  }
  if (chance(0.6)) versions(entries, join(plugins, "cache", pick([mp, "mp", "local", name]), name));
  if (chance(0.15)) plugin(entries, join(plugins, "CACHE", name));
  if (chance(0.15)) plugin(entries, join(plugins, "cache", name, name));
  if (chance(0.15)) plugin(entries, join(plugins, pick([mp, name]), name));
  if (chance(0.25)) {
    const local = pick(["local", "mine"]);
    entries.push({ path: join(plugins, "marketplaces", local, ".claude-plugin", "marketplace.json"), kind: "file", text: JSON.stringify({ name: local, plugins: [{ name: pick([name, "other"]), source: "./x" }] }) });
  }
  if (chance(0.15)) plugin(entries, join(home, ".copilot", "installed-plugins", mp, name));
  if (chance(0.15)) plugin(entries, join(home, ".cursor", "plugins", name));
  if (chance(0.15)) versions(entries, join(home, ".cursor", "plugins", "cache", pick([mp, name]), name));
  if (chance(0.15)) plugin(entries, join(home, ".agents", "plugins", name));
  if (ref.startsWith(".") && chance(0.7)) versions(entries, join(`${ROOT}/cwd`, ref));
  const dbEntries = [];
  if (chance(0.6)) {
    const at = ref.lastIndexOf("@");
    const refMp = at <= 0 ? "" : ref.slice(at + 1);
    const refName = at <= 0 ? ref : ref.slice(0, at);
    for (const v of pick(VERSION_SETS)) {
      if (!chance(0.6)) continue;
      const rel = chance(0.7) ? `cache/packages/host-plugin/${refMp.replace(/[/\\]/g, "_")}/${refName.replace(/[/\\]/g, "_")}/${v}` : `elsewhere/${v}`;
      plugin(entries, join(ht, rel));
      if (chance(0.4)) {
        const entry = { origin_ref: ref, resolved_key: v, relative_path: rel };
        upsertPackageCacheEntry({ kind: "host_plugin", ...entry });
        dbEntries.push(entry);
      }
    }
  }
  const seen = new Set();
  const list = entries.filter((e) => (seen.has(e.path) ? false : (seen.add(e.path), true)));
  for (const e of list) {
    if (e.kind === "dir") mkdirSync(e.path, { recursive: true });
  }
  for (const e of list) {
    if (e.kind === "dir") continue;
    mkdirSync(dirname(e.path), { recursive: true });
    if (e.kind === "file") writeFileSync(e.path, e.text);
    else symlinkSync(e.target, e.path);
  }
  fixTimes(ROOT);
  clearCursorPluginInstallsCache();
  let out;
  try {
    out = listExistingInstallRoots(ref, home);
  } catch (e) {
    out = { error: e.message };
  }
  cases.push({ ref, home, entries: list, dbEntries, out });
  closeDb();
  rmSync(home, { recursive: true, force: true });
  rmSync(`${ROOT}/outside`, { recursive: true, force: true });
  rmSync(`${ROOT}/cwd/rel`, { recursive: true, force: true });
  rmSync(`${ROOT}/rel`, { recursive: true, force: true });
}
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/existing-roots.json", import.meta.url), `${JSON.stringify({ cwd: `${ROOT}/cwd`, cases })}\n`);
const n = (f) => cases.filter(f).length;
console.log(JSON.stringify({ cases: cases.length, errors: n((c) => !Array.isArray(c.out)), empty: n((c) => Array.isArray(c.out) && !c.out.length), canonical: n((c) => Array.isArray(c.out) && c.out.some((p) => p.includes("/.ht/"))) }));
