// Records src/services/host-plugin-spec-emit.ts for tests/spec_emit_fixtures.rs:
// `translateEmittedSpecTree(collected, { layout, pluginName })` over random package trees
// (current, legacy and missing Agent Plugins manifests, mcp.json with plugin variables, sse and
// streamable-http servers, com.harnesstap/ folders to mirror, base64 files), and
// `claudeEmitDerivedPaths(packageDir, packageFiles)` over the same tree on disk.
// `ensurePluginDataDir` runs for real under a scratch HARNESSTAP_HOME (some folders made
// beforehand so it warns); each case records what it returned (`dataDir`) for the port's
// stand-in. A case whose JSON serde_json may read differently is marked `held`.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-spec-emit-fixtures.mjs
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const HT = "/tmp/ht-spec-emit-home";
const PKG = "/tmp/ht-spec-emit-pkg";
rmSync(HT, { recursive: true, force: true });
mkdirSync(join(HT, "plugin-data", "taken"), { recursive: true });
writeFileSync(join(HT, "plugin-data", "afile"), "x");
process.env.HARNESSTAP_HOME = HT;
const { getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
initializeSchema(getDb());
const { translateEmittedSpecTree, claudeEmitDerivedPaths } = await import("../../../src/services/host-plugin-spec-emit.ts");
const { pluginDataDirPath } = await import("../../../src/services/plugin-data-dir.ts");
const { AP_SCHEMA_URL, AP_LEGACY_SCHEMA_URLS } = await import("../../../src/services/agent-plugins/schema-registry.ts");

let seed = 0x5bec;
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

const VARS = ["${PLUGIN_ROOT}/bin", "${PLUGIN_DATA}/db", "x ${PLUGIN_ROOT} ${PLUGIN_DATA} ${PLUGIN_ROOT}", "${PLUGIN_ROOT_SUFFIX}", "$PLUGIN_ROOT", "${APC_UNKNOWN}", "${PLUGIN_DATA}${PLUGIN_DATA}", "plain", "${${PLUGIN_ROOT}}"];
const NAMES = ["my-plugin", "taken", "afile", "bad name!", " spaced ", "", "a".repeat(130), "ok.v2_x"];

function manifest() {
  const r = rand();
  if (r < 0.1) return pick(["{ nope", "[]", "null", "{\"$schema\": 5}", "{\"n\": 1e400, \"$schema\": \"x\"}"]);
  const doc = { $schema: r < 0.75 ? AP_SCHEMA_URL : pick([...AP_LEGACY_SCHEMA_URLS, "https://other", ""]) };
  if (chance(0.85)) doc.name = pick([...NAMES, 5]);
  for (const k of ["version", "description", "homepage", "repository", "license"]) if (chance(0.4)) doc[k] = pick(["1.0.0", "text", 3, null]);
  if (chance(0.4)) doc.author = pick([{ name: "A", email: "a@b", url: "u", extra: 1 }, { name: 5 }, "str", { email: "e" }, null]);
  if (chance(0.4)) doc.keywords = pick([["a", 5, "b"], [], [1], "k"]);
  if (chance(0.2)) doc.mcp = pick(VARS);
  return JSON.stringify(doc, null, 2);
}
function mcpJson() {
  if (chance(0.08)) return pick(["{ nope", "", "\"${PLUGIN_ROOT}\"", "{\"s\": \"\\ud800\"}"]);
  const servers = {};
  for (let i = 0; i < 1 + int(3); i++) {
    servers[pick(["a", "b", "10", "__proto__"])] = pick([
      { type: "stdio", command: pick(VARS), args: [pick(VARS), 5], env: { D: pick(VARS) } },
      { type: pick(["sse", "streamable-http", "http", "SSE"]), url: pick(VARS), headers: { type: "sse" } },
      { command: "x", nested: { type: "sse", list: [{ type: "streamable-http" }] } },
    ]);
  }
  return JSON.stringify(chance(0.8) ? { $schema: "x", mcpServers: servers } : [servers, "sse", "\"sse\""], null, pick([0, 2]));
}
function tree() {
  const files = [];
  const add = (relativePath, content, encoding) => files.push({ relativePath, content, ...(encoding ? { encoding } : {}) });
  if (chance(0.85)) add("plugin.json", manifest(), chance(0.05) ? pick(["base64", "utf8"]) : undefined);
  if (chance(0.6)) add("mcp.json", mcpJson(), chance(0.08) ? pick(["base64", "utf8"]) : undefined);
  if (chance(0.15)) add(".mcp.json", "{\"old\": true}");
  if (chance(0.15)) add(".claude-plugin/plugin.json", "{\"old\": true}", chance(0.3) ? "utf8" : undefined);
  for (let i = 0; i < int(4); i++) {
    const dir = pick(["com.harnesstap/commands/", "com.harnesstap/agents/", "com.harnesstap/hooks/", "commands/", "skills/s/"]);
    add(`${dir}${pick(["a.md", "b.md", "hooks.json"])}`, pick(["body", "uses ${PLUGIN_DATA}", "${PLUGIN_ROOT}"]), chance(0.1) ? "base64" : undefined);
  }
  // Later duplicates of a path stay as the collector would never write them; keep paths unique.
  const seen = new Set();
  return files.filter((f) => (seen.has(f.relativePath) ? false : (seen.add(f.relativePath), true)));
}

const cases = [];
for (let i = 0; i < 2500; i++) {
  const collected = tree();
  const layout = chance(0.5) ? "cursor" : "claude-code";
  const pluginName = pick(NAMES);
  const refused = (path) => collected.some((f) => f.relativePath === path && f.encoding !== "base64" && /\\ud800|1e400/.test(f.content));
  const manifestText = collected.find((f) => f.relativePath === "plugin.json" && f.encoding !== "base64")?.content;
  let current = false;
  try { current = JSON.parse(manifestText)?.$schema === AP_SCHEMA_URL; } catch {}
  // mcp.json is read only for a package with a current manifest.
  const held = refused("plugin.json") || (current && refused("mcp.json"));
  const c = { collected, layout, pluginName };
  if (held) {
    c.held = true;
  } else {
    const result = translateEmittedSpecTree(collected, { layout, pluginName });
    c.result = JSON.parse(JSON.stringify(result));
    const manifestFile = collected.find((f) => f.relativePath === "plugin.json" && f.encoding !== "base64");
    let spec;
    try { spec = manifestFile && JSON.parse(manifestFile.content); } catch {}
    const needsData = spec && typeof spec === "object" && spec.$schema === AP_SCHEMA_URL && collected.some((f) => f.encoding !== "base64" && f.content.includes("${PLUGIN_DATA}"));
    if (needsData) {
      const name = typeof spec.name === "string" ? spec.name : pluginName;
      try {
        const path = pluginDataDirPath(name);
        const warning = result.warnings.find((w) => w.startsWith("plugin data"));
        c.dataDir = { name, path, ...(warning ? { warning } : {}) };
      } catch (error) {
        c.dataDir = { name, error: error.message };
      }
    }
  }
  // claudeEmitDerivedPaths over the same package on disk.
  rmSync(PKG, { recursive: true, force: true });
  mkdirSync(PKG, { recursive: true });
  const disk = collected.find((f) => f.relativePath === "plugin.json");
  if (disk && /\\ud800|1e400/.test(disk.content)) {
    // Read from disk whatever its encoding: the port holds.
    c.derivedHeld = true;
  } else if (disk && !held) {
    writeFileSync(join(PKG, "plugin.json"), disk.content);
    c.derived = [...claudeEmitDerivedPaths(PKG, collected.map((f) => f.relativePath))];
  } else if (!held) {
    c.derived = [...claudeEmitDerivedPaths(PKG, collected.map((f) => f.relativePath))];
  }
  cases.push(c);
}
rmSync(PKG, { recursive: true, force: true });
rmSync(HT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/spec-emit.json", import.meta.url), `${JSON.stringify({ pkg: PKG, cases })}\n`);
const translated = cases.filter((c) => c.result && JSON.stringify(c.result.files) !== JSON.stringify(c.collected)).length;
console.log(`${cases.length} cases, ${cases.filter((c) => c.held).length} held, ${translated} translated, ${cases.filter((c) => c.dataDir).length} with a data dir, ${cases.filter((c) => c.dataDir?.warning || c.dataDir?.error).length} warned`);
