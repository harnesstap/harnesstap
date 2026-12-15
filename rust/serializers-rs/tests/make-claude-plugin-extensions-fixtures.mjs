// Records applyClaudePluginExtensions (src/platforms/claude-plugin-extensions.ts) for
// tests/claude_plugin_extensions_fixtures.rs: random Claude plugin configs (marketplaces and
// plugin pins, enabled or not, odd shapes) over random settings.json on disk, generated files
// (settings.json, installed_plugins.json and known_marketplaces.json about to be written) and
// installed_plugins.json, known_marketplaces.json and HarnessTap marketplace manifests under the
// root. The test rebuilds each tree at the same ROOT and replays the call. A scenario is marked
// `mayHold` when it holds a shape the port holds (JSON only JSON.parse reads, settings that are
// not an object, a spread string, a `__proto__` name, an id that is not a string); a hold is
// accepted there and nowhere else.
// Record on Linux, under Node, as a user who is not root, with HARNESSTAP_HOME unset. From the
// main checkout (node_modules there, linked as ./node_modules here):
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-claude-plugin-extensions-fixtures.mjs
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
if (process.env.HARNESSTAP_HOME) throw new Error("run with HARNESSTAP_HOME unset");

const { applyClaudePluginExtensions } = await import("../../../src/platforms/claude-plugin-extensions.ts");

const ROOT = "/tmp/ht-claude-plugin-extensions-fixture";
const SETTINGS = ".claude/settings.json";
const INSTALLED = ".claude/plugins/installed_plugins.json";
const KNOWN = ".claude/plugins/known_marketplaces.json";

let seed = 0x5eed1c;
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
const some = (xs, p) => xs.filter(() => chance(p));

const MARKETPLACES = ["m1", "m2", "thedotmack", "7", "z-last"];
const IDS = ["a@m1", "b@m2", "c@m1", "mem@thedotmack", "x@y", "1@m1", "undefined"];

function source() {
  return pick([
    { source: "github", repo: "o/r" },
    { source: "git", url: "https://example.invalid/r.git" },
    { source: "github", repo: "thedotmack/claude-mem" },
    { source: "directory", path: "/somewhere" },
  ]);
}

function enabledRecord() {
  const r = {};
  for (const id of some(IDS, 0.3)) r[id] = pick([true, false, false, "yes", 1, null]);
  if (chance(0.1)) r["9"] = true;
  return chance(0.85) ? r : pick([[], ["x"], null, "on", 3]);
}

function marketplaceRecord(flags) {
  const r = {};
  for (const name of some(MARKETPLACES, 0.3)) r[name] = chance(0.9) ? { source: source() } : {};
  if (chance(0.03)) {
    flags.add("string-record");
    return "mk";
  }
  return chance(0.9) ? r : pick([[{}], null, 0]);
}

function settingsObject(flags) {
  const s = {};
  const keys = some(["model", "enabledPlugins", "extraKnownMarketplaces", "env", "1", "b"], 0.5);
  for (const key of keys) {
    if (key === "enabledPlugins") s[key] = enabledRecord();
    else if (key === "extraKnownMarketplaces") s[key] = marketplaceRecord(flags);
    else if (key === "env") s[key] = { A: "1" };
    else s[key] = pick(["x", 1, 2.5, true, null]);
  }
  return s;
}

function settingsText(flags) {
  const r = rand();
  if (r < 0.65) {
    const text = JSON.stringify(settingsObject(flags), null, pick([0, 2, 4]));
    // Number forms JSON.stringify never writes.
    return chance(0.1) ? text.replace(/^\{/, '{"num": 1.50, "big": 1e3, ') : text;
  }
  if (r < 0.85) return "{ not json";
  if (r < 0.95) return "";
  flags.add("settings-shape");
  return pick(["[1]", "null", "3", '"s"', '{"x":"\\ud800"}']);
}

function installedText(ids) {
  const plugins = {};
  for (const id of ids) plugins[id] = pick([[{ scope: "user", installPath: `/p/${id}` }], [{}], [], [null]]);
  return pick([
    JSON.stringify({ version: 2, plugins }),
    JSON.stringify({ version: 2, plugins }),
    JSON.stringify({ version: 2 }),
    JSON.stringify({ plugins: null }),
    "nope",
  ]);
}

function harnessTapEntry(name) {
  const entry = {
    source: source(),
    installLocation: `${ROOT}/.claude/plugins/marketplaces/${name}`,
    lastUpdated: pick(["2026-01-01T00:00:00.000Z", ""]),
  };
  if (chance(0.3)) entry.autoUpdate = pick([false, true]);
  if (chance(0.1)) entry.extra = 1;
  return entry;
}

function knownText() {
  const known = {};
  for (const name of some(MARKETPLACES, 0.5)) {
    known[name] = chance(0.8)
      ? harnessTapEntry(name)
      : pick([{ source: source(), installLocation: "/elsewhere" }, { source: "str" }, 5]);
  }
  return chance(0.9) ? JSON.stringify(known, null, 2) : pick(["[]", "{", ""]);
}

function config(flags) {
  const c = {};
  if (chance(0.6)) {
    const m = {};
    for (const name of some(MARKETPLACES, 0.5)) {
      m[name] = chance(0.92) ? { source: source(), ...(chance(0.2) ? { autoUpdate: true } : {}) } : "entry";
      if (m[name] === "entry") flags.add("string-entry");
    }
    c.marketplaces = m;
    if (chance(0.03)) {
      c.marketplaces = pick([["m1"], "m1", 4, true]);
      if (typeof c.marketplaces === "string" || Array.isArray(c.marketplaces)) flags.add("config-shape");
    }
  }
  if (chance(0.75)) {
    const plugins = [];
    for (const id of some(IDS, 0.45)) {
      const r = rand();
      if (r < 0.75) plugins.push({ id, ...(chance(0.3) ? { enabled: pick([true, false, 0, null]) } : {}) });
      else if (r < 0.85) plugins.push(id);
      else if (r < 0.9) plugins.push({ enabled: false });
      else if (r < 0.97) plugins.push(null);
      else {
        flags.add("config-shape");
        plugins.push({ id: pick([5, null, ["a"]]) });
      }
    }
    c.plugins = plugins;
    if (chance(0.03)) {
      c.plugins = pick(["a@m1", 3, { length: 1 }]);
      if (typeof c.plugins !== "number") flags.add("config-shape");
    }
  }
  if (chance(0.03)) {
    flags.add("config-shape");
    c.plugins = [...(Array.isArray(c.plugins) ? c.plugins : []), { id: "__proto__" }];
  }
  return c;
}

function scenario() {
  const flags = new Set();
  const ops = [];
  const file = (path, content) => ops.push(["file", path, content]);
  if (chance(0.7)) file(SETTINGS, settingsText(flags));
  if (chance(0.05)) ops.push(["dir", SETTINGS]);
  if (chance(0.6)) file(INSTALLED, installedText(some(IDS, 0.4)));
  if (chance(0.6)) file(KNOWN, knownText());
  else if (chance(0.05)) ops.push(["dir", KNOWN]);
  for (const name of some(MARKETPLACES, 0.4)) {
    const owner = pick(["HarnessTap", "HarnessTap", "Someone"]);
    file(`.claude/plugins/marketplaces/${name}/.claude-plugin/marketplace.json`, JSON.stringify({ name, owner: { name: owner } }));
  }

  const files = [];
  if (chance(0.3)) files.push({ path: "CLAUDE.md", content: "# x\n" });
  if (chance(0.5)) {
    const r = rand();
    const content = r < 0.8 ? JSON.stringify(settingsObject(flags), null, 2) : r < 0.9 ? "{ broken" : undefined;
    const f = { path: SETTINGS };
    if (content !== undefined) f.content = content;
    if (chance(0.2)) f.mode = 420;
    files.push(f);
    if (chance(0.1)) files.push({ path: SETTINGS, content: "{}" });
  }
  if (chance(0.3)) files.push({ path: INSTALLED, content: installedText(some(IDS, 0.5)) });
  if (chance(0.2)) files.push({ path: KNOWN, content: knownText() });
  if (chance(0.3)) files.push({ path: ".mcp.json", content: "{}" });
  return { ops, files, config: config(flags), mayHold: [...flags].sort() };
}

function build(ops) {
  rmSync(ROOT, { recursive: true, force: true });
  mkdirSync(ROOT, { recursive: true });
  for (const [kind, path, content] of ops) {
    const full = `${ROOT}/${path}`;
    if (kind === "dir") {
      rmSync(full, { recursive: true, force: true });
      mkdirSync(full, { recursive: true });
    } else {
      mkdirSync(dirname(full), { recursive: true });
      try {
        writeFileSync(full, content);
      } catch {
        // A path a "dir" op already took.
      }
    }
  }
}

const scenarios = [];
for (let i = 0; i < 600; i++) {
  const s = scenario();
  build(s.ops);
  let result;
  try {
    result = { ok: applyClaudePluginExtensions(structuredClone(s.files), s.config, ROOT) };
  } catch (error) {
    result = { err: `${error.name}: ${error.message}` };
  }
  scenarios.push({ ...s, result });
}
rmSync(ROOT, { recursive: true, force: true });
const out = new URL("./fixtures/claude-plugin-extensions.json", import.meta.url);
writeFileSync(out, `${JSON.stringify({ root: ROOT, scenarios }, null, 1)}\n`);
console.log(`recorded ${scenarios.length} scenarios`);
