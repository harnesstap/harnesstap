// Records helpers of src/services/host-plugin-serialize.ts for tests/host_serialize_fixtures.rs.
// They are not exported, so a load hook appends an `export` line to that module as Node
// loads it; the source on disk is not changed.
// - `isClaudeReadPluginFile(relativePath, encoding)` over random paths (case, line
//   terminators, nested folders, every extension);
// - `upsertSerializedFile(files, path, content)` over random lists (`managedEntries` kept);
// - `mergeEnabledPlugin(files, homeRoot, ref, warnings)` over a live `~/.claude/settings.json`
//   (missing, a folder, unreadable, JSONC, CRLF, BOM, broken, not an object, user `false`,
//   `__proto__` and index keys) and a generated one already in `files`;
// - `shadowedCursorMarketplaceNames(homeRoot)` over the Cursor trees of host-plugins.json;
// - `isMirroredHostPluginView(folder)`, `userClaudeRecordPath(homeRoot, ref)` and
//   `foreignClaudeInstall(homeRoot, ref, relativeRoot)` over Claude plugin records (HarnessTap's
//   shape, Claude Code's with install dates, relative, absolute and odd install paths) and host
//   plugin view records (created, not created, legacy, empty) for the record and the folder;
// - `onlyHarnessTapWrittenFiles(sourceRoot, collected)` over host plugin view records
//   (created, legacy, missing), with package files named like `Object.prototype` keys
//   (`held`: the port refuses where the original's `in` test counts them as recorded).
// A case whose settings JSON serde_json may refuse is `held`.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-host-serialize-fixtures.mjs
import { chmodSync, mkdirSync, readFileSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { dirname, join } from "node:path";

const EXPORTS = ["isClaudeReadPluginFile", "upsertSerializedFile", "mergeEnabledPlugin", "shadowedCursorMarketplaceNames", "onlyHarnessTapWrittenFiles", "isMirroredHostPluginView", "userClaudeRecordPath", "foreignClaudeInstall"];
registerHooks({
  load(url, context, next) {
    const result = next(url, context);
    if (url.endsWith("/src/services/host-plugin-serialize.ts")) {
      return { ...result, source: `${String(result.source)}\nexport { ${EXPORTS.join(", ")} };\n` };
    }
    return result;
  },
});

const HOME = "/tmp/ht-host-serialize-home";
const HT = "/tmp/ht-host-serialize-ht";
rmSync(HT, { recursive: true, force: true });
mkdirSync(join(HT, "cache"), { recursive: true });
process.env.HARNESSTAP_HOME = HT;
const hps = await import("../../../src/services/host-plugin-serialize.ts");
const { readHostPluginViewRecord } = await import("../../../src/services/package-cache/host-plugin-views.ts");
const { clearCursorPluginInstallsCache } = await import("../../../src/plugins/cursor-inventory.ts");

let seed = 0x5e71;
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
const outcome = (fn) => {
  try {
    return { result: JSON.parse(JSON.stringify(fn() ?? null)) };
  } catch (error) {
    return { error: `${error.name}: ${error.message}` };
  }
};

// ---- isClaudeReadPluginFile ----
const readCases = [];
const HEADS = [".claude-plugin/", ".CLAUDE-PLUGIN/", "skills/", "Skills/", "commands/", "agents/", "output-styles/", "OUTPUT-STYLES/", "hooks/", "", "x/skills/", "skill/"];
const MIDS = ["a", "", "a/b", "a\nb", "a\rb", "a\u2028b", "\u2029", ".", "x.md/", "é", "a b", "/", "a/"];
const TAILS = [".md", ".MD", ".mdc", ".markdown", ".json", ".yaml", ".yml", ".YML", ".txt", ".ts", "", "plugin.json", ".md\n", ".jsonl", ".yamll"];
const EXACT = [".mcp.json", ".MCP.JSON", ".lsp.json", "settings.json", "Settings.Json", "hooks/hooks.json", "hooks/HOOKS.json", "x/.mcp.json", ".mcp.json\n", "hooks.json", ".claude-plugin", ".claude-plugin/", ".claude-plugin/a/b", ".claude-plugin/\n", "skills/.md", "skills/a.md"];
for (let i = 0; i < 3000; i++) {
  const relativePath = chance(0.2) ? pick(EXACT) : pick(HEADS) + pick(MIDS) + pick(TAILS);
  const encoding = pick([undefined, undefined, "utf8", "base64"]);
  readCases.push({ relativePath, ...(encoding ? { encoding } : {}), result: hps.isClaudeReadPluginFile(relativePath, encoding) });
}

// ---- upsertSerializedFile ----
const PATHS = [".claude/settings.json", "a.txt", ".claude/plugins/installed_plugins.json", "b"];
const serialized = () => {
  const f = { path: pick(PATHS), content: pick(["{}", "x", ""]) };
  if (chance(0.3)) f.managedEntries = pick([{ "enabledPlugins": ["a"] }, {}, null, 0, ["x"]]);
  if (chance(0.15)) f.encoding = "base64";
  return f;
};
const upsertCases = [];
for (let i = 0; i < 400; i++) {
  const files = Array.from({ length: int(4) }, serialized);
  const path = pick(PATHS);
  const content = pick(["new", "{\"a\":1}"]);
  const after = structuredClone(files);
  hps.upsertSerializedFile(after, path, content);
  upsertCases.push({ files, path, content, result: after });
}

// ---- mergeEnabledPlugin ----
const REFS = ["p@mp", "q@mp", "__proto__", "10", "constructor", "p"];
function enabledObject() {
  const o = {};
  for (let i = 0; i < int(4); i++) o[pick(REFS)] = pick([true, false, false, true, 0, "yes", null, { x: 1 }]);
  return o;
}
function settingsText() {
  const r = rand();
  if (r < 0.05) return pick(["{ nope", "", "null", "[]", "5", "\"s\"", "\ufeff{\"enabledPlugins\": {\"p@mp\": false}}"]);
  if (r < 0.08) return pick(["{\"enabledPlugins\": {\"p@mp\": \"\\ud800\"}}", "{\"n\": 1e400}"]);
  const doc = {};
  if (chance(0.3)) doc.env = { A: "1" };
  if (chance(0.7)) doc.enabledPlugins = chance(0.85) ? enabledObject() : pick([[], null, "str", 5]);
  if (chance(0.2)) doc.permissions = { allow: ["Bash(ls)"], defaultMode: "plan" };
  if (chance(0.2)) doc.theme = "dark";
  let text = JSON.stringify(doc, null, pick([2, 4, 0]));
  if (chance(0.1)) text = text.replace("{", "{\"__proto__\": {\"p@mp\": false},");
  if (chance(0.1)) text = `// user settings\n${text}`;
  if (chance(0.08)) text = text.replace(/\n/g, "\r\n");
  if (chance(0.05)) text = text.replace(/}\s*$/, ",}");
  return text;
}
const REFUSED = /\\ud800|1e400/;
const mergeCases = [];
for (let i = 0; i < 2000; i++) {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(join(HOME, ".claude"), { recursive: true });
  const settingsPath = join(HOME, ".claude/settings.json");
  const live = { kind: chance(0.12) ? pick(["dir", "unreadable", "dangling"]) : pick(["missing", "file", "file", "file", "file", "file"]) };
  if (live.kind === "file" || live.kind === "unreadable") live.text = settingsText();
  if (live.kind === "file") writeFileSync(settingsPath, live.text);
  if (live.kind === "unreadable") { writeFileSync(settingsPath, live.text); chmodSync(settingsPath, 0o000); }
  if (live.kind === "dir") mkdirSync(settingsPath);
  if (live.kind === "dangling") symlinkSync("missing.json", settingsPath);
  const files = Array.from({ length: int(3) }, serialized).filter((f) => f.path !== ".claude/settings.json");
  if (chance(0.4)) files.splice(int(files.length + 1), 0, { path: ".claude/settings.json", content: settingsText(), ...(chance(0.3) ? { managedEntries: { "permissions.allow": ["Bash(ls)"] } } : {}) });
  const ref = pick(REFS);
  const generated = files.find((f) => f.path === ".claude/settings.json")?.content;
  const c = { live, files: structuredClone(files), ref };
  // A live file that cannot be read throws first, before either text is parsed.
  const readFails = live.kind === "dir" || live.kind === "unreadable";
  if (!readFails && ((live.kind === "file" && REFUSED.test(live.text)) || (generated !== undefined && REFUSED.test(generated)))) {
    c.held = true;
  } else {
    const warnings = [];
    const after = structuredClone(files);
    const got = outcome(() => hps.mergeEnabledPlugin(after, HOME, ref, warnings));
    if (got.error) c.error = got.error;
    else Object.assign(c, { result: after, warnings });
  }
  if (live.kind === "unreadable") chmodSync(settingsPath, 0o644);
  mergeCases.push(c);
}
rmSync(HOME, { recursive: true, force: true });

// ---- shadowedCursorMarketplaceNames ----
const hostPlugins = JSON.parse(readFileSync(new URL("./fixtures/host-plugins.json", import.meta.url), "utf8"));
const FX = hostPlugins.home;
const shadowCases = [];
hostPlugins.scenarios.forEach((scenario, index) => {
  if (!scenario.tree?.some((op) => String(op[1]).startsWith(".cursor"))) return;
  rmSync(FX, { recursive: true, force: true });
  mkdirSync(FX, { recursive: true });
  for (const op of scenario.tree) {
    const path = `${FX}/${op[1]}`;
    if (op[0] === "dir") mkdirSync(path, { recursive: true });
    else if (op[0] === "file") { mkdirSync(dirname(path), { recursive: true }); writeFileSync(path, op[2]); }
    else if (op[0] === "link") { mkdirSync(dirname(path), { recursive: true }); symlinkSync(op[2], path); }
    else if (op[0] === "mtime") utimesSync(path, new Date(op[2]), new Date(op[2]));
  }
  // Each tree sits at the same path: drop the original's per-signature cache first.
  clearCursorPluginInstallsCache();
  shadowCases.push({ scenario: index, ...outcome(() => [...hps.shadowedCursorMarketplaceNames(FX)]) });
});
rmSync(FX, { recursive: true, force: true });

// ---- onlyHarnessTapWrittenFiles ----
const PROTO = ["constructor", "__proto__", "toString", "hasOwnProperty", "valueOf"];
const FILE_NAMES = ["a.md", "skills/s/SKILL.md", "plugin.json", "b.txt", ...PROTO];
const ownCases = [];
const ROOTS = ["/tmp/ht-host-serialize-src/p", "/tmp/ht-host-serialize-src/p/", "/tmp/ht-host-serialize-src/q", "/tmp/ht-host-serialize-src/./p"];
for (let i = 0; i < 800; i++) {
  const records = {};
  const r = rand();
  if (r < 0.85) {
    const files = {};
    for (let k = 0; k < int(4); k++) {
      const name = pick(FILE_NAMES.filter((n) => n !== "__proto__"));
      files[name] = pick(["h1", "h2", "", 5]);
    }
    const record = { created: pick([true, true, true, false]), files };
    if (chance(0.2)) record.legacy = pick([true, false]);
    records["/tmp/ht-host-serialize-src/p"] = record;
  }
  if (chance(0.2)) records["/tmp/ht-host-serialize-src/q"] = { created: true, files: { "a.md": "h" } };
  const text = r < 0.92 ? JSON.stringify({ version: 2, views: records }) : pick(["{ nope", JSON.stringify({ version: 1, views: ["/tmp/ht-host-serialize-src/p"] }), ""]);
  writeFileSync(join(HT, "cache", "host-plugin-views.json"), text);
  const collected = [];
  for (const name of FILE_NAMES) if (chance(PROTO.includes(name) ? 0.06 : 0.55)) collected.push({ relativePath: name, content: "x", ...(chance(0.1) ? { encoding: "base64" } : {}) });
  const sourceRoot = pick(ROOTS);
  const c = { views: text, sourceRoot, collected };
  const got = outcome(() => hps.onlyHarnessTapWrittenFiles(sourceRoot, collected));
  const kept = got.result ?? [];
  // The original keeps a prototype-named file a record does not list as its own.
  const record = readHostPluginViewRecord(sourceRoot);
  const applies = record?.created && !record.legacy;
  if (applies && kept.some((f) => PROTO.includes(f.relativePath) && !Object.hasOwn(record.files, f.relativePath))) c.held = true;
  else Object.assign(c, got);
  ownCases.push(c);
}
// ---- isMirroredHostPluginView, userClaudeRecordPath, foreignClaudeInstall ----
const ownerCases = [];
const OREFS = ["p@mp", "q@mp", "__proto__", "p"];
const INSTALL_PATHS = ["cache/mp/p/1.0.0", `${HOME}/.claude/plugins/cache/mp/p/1.0.0`, `${HOME}/elsewhere`, "../outside", "", 5, null, undefined];
const REL_ROOTS = [".claude/plugins/cache/mp/p/1.0.0", ".claude/plugins/cache/mp/q/unknown", ".claude/plugins/cache/local/p/2"];
for (let i = 0; i < 1200; i++) {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(join(HOME, ".claude/plugins"), { recursive: true });
  const plugins = {};
  for (let k = 0; k < int(3); k++) {
    const installPath = pick(INSTALL_PATHS);
    const row = { scope: pick(["user", "user", "project"]), ...(installPath === undefined ? {} : { installPath }), version: pick(["1.0.0", "unknown", 3]) };
    if (chance(0.35)) Object.assign(row, { installedAt: "2026-01-01T00:00:00.000Z", gitCommitSha: "abc" });
    if (chance(0.05)) delete row.scope;
    plugins[pick(OREFS)] = chance(0.9) ? [row, ...(chance(0.2) ? [{ scope: "user", installPath: "x", version: "1" }] : [])] : pick([[], "x", null]);
  }
  const text = chance(0.92) ? JSON.stringify({ version: 2, plugins }) : pick(["{ nope", "null", JSON.stringify({ version: 2 })]);
  writeFileSync(join(HOME, ".claude/plugins/installed_plugins.json"), text);
  const dirs = [];
  for (const rel of REL_ROOTS) if (chance(0.5)) { mkdirSync(join(HOME, rel), { recursive: true }); dirs.push(rel); }
  const views = {};
  for (const folder of [join(HOME, ".claude/plugins/cache/mp/p/1.0.0"), join(HOME, ".claude/plugins/cache/mp/q/unknown"), join(HOME, "elsewhere"), join(HOME, "outside")]) {
    if (!chance(0.6)) continue;
    const files = chance(0.7) ? { "a.md": "h" } : {};
    views[folder] = { created: pick([true, true, false]), files, ...(chance(0.15) ? { legacy: true } : {}) };
  }
  const viewsText = JSON.stringify({ version: 2, views });
  writeFileSync(join(HT, "cache", "host-plugin-views.json"), viewsText);
  const ref = pick(OREFS);
  const relativeRoot = pick(REL_ROOTS);
  const folder = pick([join(HOME, relativeRoot), join(HOME, "elsewhere"), `${join(HOME, relativeRoot)}/`]);
  ownerCases.push({
    installed: text, dirs, views: viewsText, ref, relativeRoot, folder,
    mirrored: hps.isMirroredHostPluginView(folder),
    user: outcome(() => hps.userClaudeRecordPath(HOME, ref)),
    foreign: outcome(() => hps.foreignClaudeInstall(HOME, ref, relativeRoot)),
  });
}
rmSync(HOME, { recursive: true, force: true });
rmSync(HT, { recursive: true, force: true });

writeFileSync(new URL("./fixtures/host-serialize.json", import.meta.url), `${JSON.stringify({ home: HOME, ht: HT, shadowHome: FX, readCases, upsertCases, mergeCases, shadowCases, ownCases, ownerCases })}\n`);
const count = (xs, f) => xs.filter(f).length;
console.log([
  `${readCases.length} paths (${count(readCases, (c) => c.result)} read by Claude)`,
  `${upsertCases.length} upserts`,
  `${mergeCases.length} settings merges (${count(mergeCases, (c) => c.held)} held, ${count(mergeCases, (c) => c.error)} errors, ${count(mergeCases, (c) => c.warnings?.some((w) => w.category === "claude-plugin-disabled"))} kept disabled, ${count(mergeCases, (c) => c.warnings?.some((w) => w.category === "unreadable-config"))} unreadable left alone)`,
  `${shadowCases.length} Cursor trees (${count(shadowCases, (c) => c.result?.length)} with shadowed names)`,
  `${ownCases.length} view records (${count(ownCases, (c) => c.held)} held, ${count(ownCases, (c) => c.result && c.result.length < c.collected.length)} filtered)`,
  `${ownerCases.length} ownership cases (${count(ownerCases, (c) => c.mirrored)} mirrored, ${count(ownerCases, (c) => c.user.result)} user records, ${count(ownerCases, (c) => c.foreign.result)} foreign, ${count(ownerCases, (c) => c.foreign.error || c.user.error)} errors)`,
].join(", "));
