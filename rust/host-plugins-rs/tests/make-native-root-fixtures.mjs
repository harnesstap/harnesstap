// Records `resolveInstallRoot(originRef, homeRoot, undefined, { preferCanonicalPackage: false })`
// of src/services/resource-sync.ts for tests/native_root_fixtures.rs over random homes on disk:
// Claude's installed_plugins.json (records pointing inside or outside the home, at folders with
// or without a plugin), Claude's plugin cache with version folders (semver, hashes and other
// names, valid and broken manifests), the `CACHE` and marketplace folders, configured
// marketplaces whose manifests list the plugin, Copilot CLI and Cursor installs, `.agents`
// plugins, refs with and without a marketplace, catalog refs, relative refs (resolved against a
// recorded working folder) and refs whose marketplace is an Object.prototype name. No folder
// holds two version names that sort as equal, so the readdir order never decides, and every
// mtime is set to one fixed time, so the Cursor inventory picks by name. Each case is
// recorded as entries the test rebuilds at the same path. Errors are recorded as messages.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-native-root-fixtures.mjs
import { lstatSync, mkdirSync, readdirSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const ROOT = "/tmp/ht-native-root";
rmSync(ROOT, { recursive: true, force: true });
mkdirSync(`${ROOT}/cwd`, { recursive: true });
process.chdir(`${ROOT}/cwd`);
const { resolveInstallRoot } = await import("../../../src/services/resource-sync.ts");
const { clearCursorPluginInstallsCache } = await import("../../../src/plugins/cursor-inventory.ts");

let seed = 0x7007;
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
  if (st.isDirectory()) for (const name of readdirSync(path)) fixTimes(join(path, name));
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
for (let i = 0; i < 1200; i++) {
  const home = `${ROOT}/h${i}`;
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
    out = resolveInstallRoot(ref, home, undefined, { preferCanonicalPackage: false }) ?? null;
  } catch (e) {
    out = { error: e.message };
  }
  cases.push({ ref, home, entries: list, out });
  rmSync(home, { recursive: true, force: true });
  rmSync(`${ROOT}/outside`, { recursive: true, force: true });
  rmSync(`${ROOT}/cwd/rel`, { recursive: true, force: true });
  rmSync(`${ROOT}/rel`, { recursive: true, force: true });
}
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/native-root.json", import.meta.url), `${JSON.stringify({ cwd: `${ROOT}/cwd`, cases })}\n`);
const kinds = { null: 0, path: 0, error: 0 };
for (const c of cases) kinds[c.out === null ? "null" : typeof c.out === "string" ? "path" : "error"]++;
console.log(JSON.stringify(kinds));
