// Records `emitHostPluginTrees(resources, { layout, homeRoot, files, surfaceWarnings })` of
// src/services/host-plugin-serialize.ts for tests/emit_trees_fixtures.rs, for Claude Code and
// Cursor, over random homes: plugin pins and other resources (refs with and without a
// marketplace, `marketplace_name`, `source_kind`, `resolved_version` of every kind), install
// trees in Claude's cache (records in HarnessTap's shape or Claude Code's own, broken or folder
// `installed_plugins.json`), HarnessTap's package cache copy of another version, Cursor trees of
// tests/fixtures/host-plugins.json (marketplace installs that shadow a local copy), HarnessTap's
// records of the folders it created (only recorded files copied; mirrored views skip unchanged
// files), runtime modules, spec plugins translated for the host, base64 files, marketplaces
// registered with remote URLs (registered in `known_marketplaces.json`), live `settings.json`
// with the plugin disabled, and pending `installed_plugins.json` and `settings.json` among the
// files. No tree uses `${PLUGIN_DATA}` (its folder is made through the database). `Date` is
// fixed. Errors are recorded as `${name}: ${message}`.
// Run from the repo root under Node:
//   TZ=UTC node --no-warnings --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-emit-trees-fixtures.mjs
import { chmodSync, lstatSync, mkdirSync, readdirSync, readFileSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const FIXED = Date.parse("2026-01-01T00:00:00.000Z");
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(FIXED);
    else super(...args);
  }
  static now() {
    return FIXED;
  }
};

const ROOT = "/tmp/ht-emit-trees";
rmSync(ROOT, { recursive: true, force: true });
mkdirSync(`${ROOT}/cwd`, { recursive: true });
process.chdir(`${ROOT}/cwd`);
process.env.HOME = `${ROOT}/nohome`;
process.env.HARNESSTAP_HOME = `${ROOT}/boot`;
const { emitHostPluginTrees } = await import("../../../src/services/host-plugin-serialize.ts");
const { clearCursorPluginInstallsCache } = await import("../../../src/plugins/cursor-inventory.ts");
const { AP_SCHEMA_URL } = await import("../../../src/services/agent-plugins/schema-registry.ts");
const hostPlugins = JSON.parse(readFileSync(new URL("./fixtures/host-plugins.json", import.meta.url), "utf8"));
const CURSOR_TREES = hostPlugins.scenarios.map((s) => s.tree).filter((t) => t?.some((op) => String(op[1]).startsWith(".cursor")));

let seed = 0xe417;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;
const FIXED_TIME = 1_767_225_600;
function fixTimes(path) {
  let st;
  try { st = lstatSync(path); } catch { return; }
  if (st.isSymbolicLink()) return;
  if (st.isDirectory()) for (const name of readdirSync(path)) fixTimes(join(path, name));
  utimesSync(path, FIXED_TIME, FIXED_TIME);
}

const NAMES = ["p", "p", "q", "superpowers", "é", "my-plugin"];
const MPS = ["mp", "mp", "mp", "other", "local", "obra", "zed"];
const VERSIONS = ["1.0.0", "1.0.0", "1.0.0", "2.0.0", undefined, null, "", " 1.0.0 ", "main"];
const URLS = ["https://github.com/o/r.git", "https://github.com/o/r.git", "git@github.com:o/r", "./m", ""];

function pluginFiles(name) {
  const files = [];
  const add = (path, text) => files.push([path, text]);
  if (chance(0.8)) add(".claude-plugin/plugin.json", JSON.stringify({ name, version: "1.0.0" }));
  if (chance(0.2)) add(".cursor-plugin/plugin.json", JSON.stringify({ name }));
  if (chance(0.15)) {
    add("plugin.json", JSON.stringify({ $schema: AP_SCHEMA_URL, name, version: "1.0.0", ...(chance(0.5) ? { mcp: "${PLUGIN_ROOT}/mcp.json" } : {}) }, null, 2));
    if (chance(0.7)) add("mcp.json", JSON.stringify({ mcpServers: { a: { command: "${PLUGIN_ROOT}/bin", args: ["x"] }, b: { type: "sse", url: "https://x" } } }));
  }
  if (chance(0.7)) add("skills/s/SKILL.md", `---\nname: s\n---\nbody ${int(3)}`);
  if (chance(0.4)) add("commands/c.md", pick(["cmd", "cmd ${PLUGIN_ROOT}"]));
  if (chance(0.3)) add("README.md", "readme");
  if (chance(0.25)) {
    add("hooks/hooks.json", JSON.stringify({ hooks: { PreToolUse: [{ hooks: [{ type: "command", command: "node ${CLAUDE_PLUGIN_ROOT}/hooks/h.js" }] }] } }));
    if (chance(0.7)) add("hooks/h.js", "console.log(1)");
  }
  if (chance(0.15)) add("bin/tool", Buffer.from([0xff, 0x00, 0xfe, 0x41]));
  if (chance(0.1)) add(".mcp.json", JSON.stringify({ mcpServers: {} }));
  if (chance(0.1)) add("node_modules/x/index.js", "x");
  return files;
}

const cases = [];
for (let i = 0; i < 1500; i++) {
  const home = `${ROOT}/h${i}`;
  const ht = chance(0.7) ? `${home}/.harnesstap` : `${home}/.ht`;
  process.env.HARNESSTAP_HOME = ht;
  const layout = chance(0.55) ? "claude-code" : "cursor";
  const entries = [{ path: home, kind: "dir" }];
  const file = (path, text, mode) => entries.push({ path, kind: "file", ...(Buffer.isBuffer(text) ? { bytes: [...text] } : { text }), ...(mode ? { mode } : {}) });
  const tree = (dir, name) => {
    entries.push({ path: dir, kind: "dir" });
    for (const [path, text] of pluginFiles(name)) file(join(dir, path), text);
  };
  if (layout === "cursor" && chance(0.35)) {
    for (const op of pick(CURSOR_TREES)) {
      const path = `${home}/${op[1]}`;
      if (op[0] === "dir") entries.push({ path, kind: "dir" });
      else if (op[0] === "file") file(path, op[2]);
      else if (op[0] === "link") entries.push({ path, kind: "link", target: op[2] });
    }
  }
  const resources = [];
  const installed = {};
  const views = {};
  const marketplaces = [];
  const pins = 1 + int(3);
  for (let k = 0; k < pins; k++) {
    const name = pick(NAMES);
    const mp = pick(MPS);
    const version = pick(VERSIONS);
    const metadata = {};
    const viaMeta = chance(0.25);
    if (viaMeta) metadata.marketplace_name = chance(0.9) ? mp : pick([5, "", true, [mp], [mp, "x"], { mp: 1 }, {}, [], [null, [mp]], ["toString"], ["__proto__"], ["constructor"], [["valueOf"]], ["local"], ["cursor-public"]]);
    if (chance(0.7)) metadata.source_kind = pick(["marketplace", "marketplace", "local", "catalog", "git"]);
    if (version !== undefined) metadata.resolved_version = version;
    if (chance(0.04)) metadata.resolved_version = pick(["1/0", {}, 5]);
    resources.push({
      id: `r${k}`,
      type: chance(0.93) ? "plugin" : "skill",
      name,
      description: "",
      content: "",
      metadata: chance(0.04) ? pick([null, "x"]) : metadata,
      source: "",
      namespace: "",
      origin_kind: "",
      origin_ref: viaMeta ? name : chance(0.9) ? `${name}@${mp}` : name,
      content_hash: "",
      content_blob_ref: "",
      created_at: "",
      updated_at: "",
    });
    const vdir = typeof version === "string" && version.trim() ? version.trim() : "1.0.0";
    const claudeDir = join(home, ".claude/plugins/cache", mp, name, vdir);
    if (chance(0.75)) {
      tree(claudeDir, name);
      if (chance(0.8)) {
        const row = { scope: "user", installPath: claudeDir, version: vdir };
        if (chance(0.25)) Object.assign(row, { installedAt: "2025-01-01T00:00:00.000Z", lastUpdated: "2025-01-01T00:00:00.000Z", gitCommitSha: "abc" });
        installed[`${name}@${mp}`] = [row];
      }
      if (chance(0.4)) {
        const recorded = {};
        for (const e of entries) if (e.kind === "file" && e.path.startsWith(`${claudeDir}/`) && chance(0.8)) recorded[e.path.slice(claudeDir.length + 1)] = "h";
        views[claudeDir] = { created: chance(0.85), files: recorded, ...(chance(0.1) ? { legacy: true } : {}) };
      }
    }
    if (chance(0.25)) tree(join(ht, "cache/packages/host-plugin", mp, name, typeof version === "string" ? version.trim() || "x" : "x"), name);
    if (chance(0.15)) tree(join(home, ".cursor/plugins/cache", mp, name, vdir), name);
    if (chance(0.6)) marketplaces.push({ name: mp, url: pick(URLS), platforms: ["claude-code"] });
  }
  if (chance(0.3)) resources.push({ ...resources[0], id: "x", type: "plugin", name: "cat", origin_ref: "cat@mp", metadata: { source_kind: "catalog" } });
  const installedPath = join(home, ".claude/plugins/installed_plugins.json");
  const ir = int(20);
  if (ir === 0) entries.push({ path: installedPath, kind: "dir" });
  else if (ir === 1) file(installedPath, pick(["{", "[]", "null", '{"plugins":[]}', '{"plugins":{"p@mp":"x"}}']));
  else if (ir === 2) file(installedPath, JSON.stringify({ version: 2, plugins: installed }), 0o000);
  else if (ir < 16 && Object.keys(installed).length) file(installedPath, JSON.stringify({ version: 2, plugins: installed }, null, 2));
  if (chance(0.4)) file(join(home, ".claude/settings.json"), pick(['{"enabledPlugins":{"p@mp":false}}', '{"theme":"dark"}', "{", '{"enabledPlugins":{"q@mp":true}}']));
  if (chance(0.25)) file(join(home, ".claude/plugins/known_marketplaces.json"), JSON.stringify({ mp: { source: { source: "github", repo: "o/r" }, installLocation: join(home, ".claude/plugins/marketplaces/mp"), lastUpdated: "2025-05-05T00:00:00.000Z" } }));
  if (marketplaces.length) file(join(ht, "config.jsonc"), JSON.stringify({ plugins: { marketplaces } }));
  if (Object.keys(views).length) file(join(ht, "cache/host-plugin-views.json"), JSON.stringify({ version: 2, views }));
  const files = [];
  if (chance(0.15)) files.push({ path: ".claude/plugins/installed_plugins.json", content: pick([JSON.stringify({ version: 2, plugins: {} }), "{"]) });
  if (chance(0.15)) files.push({ path: ".claude/settings.json", content: '{"model":"x"}' });
  if (chance(0.15)) files.push({ path: "CLAUDE.md", content: "x" });

  const seen = new Set();
  const unique = entries.filter((e) => (seen.has(e.path) ? false : (seen.add(e.path), true)));
  // Drop what would sit under a file or a link another entry wrote.
  const leaves = new Set(unique.filter((e) => e.kind !== "dir").map((e) => e.path));
  const under = (path) => { for (let d = dirname(path); d.length > home.length; d = dirname(d)) if (leaves.has(d)) return true; return false; };
  const list = unique.filter((e) => !under(e.path) && !(e.kind === "dir" && leaves.has(e.path)));
  for (const e of list) if (e.kind === "dir") mkdirSync(e.path, { recursive: true });
  for (const e of list) {
    if (e.kind === "dir") continue;
    mkdirSync(dirname(e.path), { recursive: true });
    if (e.kind === "file") writeFileSync(e.path, e.bytes ? Buffer.from(e.bytes) : e.text);
    else symlinkSync(e.target, e.path);
  }
  fixTimes(home);
  for (const e of list) if (e.mode !== undefined) chmodSync(e.path, e.mode);
  clearCursorPluginInstallsCache();
  const warnings = [];
  let out;
  try {
    out = { files: emitHostPluginTrees(resources, { layout, homeRoot: home, files: structuredClone(files), surfaceWarnings: warnings }), warnings };
  } catch (e) {
    out = { error: `${e.name}: ${e.message}` };
  }
  cases.push({ home, ht, layout, resources, files, entries: list, out });
  for (const e of list) if (e.mode !== undefined) chmodSync(e.path, 0o644);
  rmSync(home, { recursive: true, force: true });
}
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/emit-trees.json", import.meta.url), `${JSON.stringify({ root: ROOT, cases })}\n`);
const n = (f) => cases.filter(f).length;
const warned = (cat) => n((c) => c.out.warnings?.some((w) => w.category === cat));
console.log(JSON.stringify({
  cases: cases.length,
  errors: n((c) => c.out.error),
  trees: n((c) => c.out.files?.some((f) => /\.claude\/plugins\/cache\/|\.cursor\/plugins\/local\//.test(f.path))),
  installed: n((c) => c.out.files?.some((f) => f.path.endsWith("installed_plugins.json"))),
  known: n((c) => c.out.files?.some((f) => f.path.endsWith("known_marketplaces.json"))),
  foreign: warned("claude-plugin-install"), shadowed: warned("cursor-local-plugin"), registry: warned("claude-plugin-registry"),
  mod: warned("claude-mod"), pluginVar: warned("plugin-var"), disabled: warned("claude-plugin-disabled"),
}));
