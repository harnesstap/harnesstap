// Records the pure helpers of src/services/host-plugin-serialize.ts for tests/host_tree_fixtures.rs:
// `assignCursorLocalPluginFolders(resources)` and `hostPluginRelativeRoot(layout, resource,
// cursorFolder)` over random plugin resources (pin and non-pin kinds, refs with and without a
// marketplace, duplicate names and folders, marketplace and version values of every JSON type),
// and `emittedHostPluginTree(packageDir, layout, pluginName)` over random package folders on disk
// (nested folders, links to files and folders, dangling links, unreadable files, files with NUL
// bytes or invalid UTF-8, `.git`, `node_modules`, `.refresh*` and the Cursor sidecar, runtime
// modules and hooks.json loaders, Agent Plugins manifests with mcp.json). Each tree is recorded
// as entries the test rebuilds at the same path. No tree uses `${PLUGIN_DATA}` (the data folder
// is covered by the spec-emit fixture); a tree whose JSON serde_json may refuse is `mayHold`.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-host-tree-fixtures.mjs
import { chmodSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const HT = "/tmp/ht-host-tree-home";
const PKG = "/tmp/ht-host-tree-pkg";
rmSync(HT, { recursive: true, force: true });
mkdirSync(HT, { recursive: true });
process.env.HARNESSTAP_HOME = HT;
const { assignCursorLocalPluginFolders, hostPluginRelativeRoot, emittedHostPluginTree } = await import("../../../src/services/host-plugin-serialize.ts");
const { AP_SCHEMA_URL, AP_LEGACY_SCHEMA_URLS } = await import("../../../src/services/agent-plugins/schema-registry.ts");

let seed = 0x4e57;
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

const NAMES = ["alpha", "beta", "alpha", " spaced ", "..dots", "a/b", "a\\b", "", "é", "Zed", "plugin"];
const MARKETS = [undefined, undefined, null, "", "mp", "local", "a/b", " mp ", 5, 0, true, false, ["x"], {}, "..m"];
const VERSIONS = [undefined, undefined, null, "", " 1.0.0 ", "1/2\\3", "   ", "v2", "2.0", "a\\b/c", "1.0", 5, true, ["1"]];
const KINDS = [undefined, "marketplace", "local", "catalog", "git", 5, null];
const REFS = ["", "", "alpha@mp", "beta@other", "@scope", "x@", "a@b@c", "alpha", "é@m/k"];

function resource(i) {
  const metadata = {};
  const kind = pick(KINDS);
  if (kind !== undefined) metadata.source_kind = kind;
  const market = pick(MARKETS);
  if (market !== undefined) metadata.marketplace_name = market;
  const version = pick(VERSIONS);
  if (version !== undefined) metadata.resolved_version = version;
  return {
    id: `r${i}`,
    type: chance(0.85) ? "plugin" : pick(["skill", "mcp"]),
    name: pick(NAMES),
    description: "",
    content: "",
    metadata: chance(0.95) ? metadata : pick([null, "str", [1]]),
    source: "local",
    namespace: "",
    origin_kind: "",
    origin_ref: pick(REFS),
    content_hash: "",
    content_blob_ref: "",
    created_at: "",
    updated_at: "",
  };
}

function outcome(fn) {
  try {
    return { result: JSON.parse(JSON.stringify(fn())) };
  } catch (error) {
    return { error: `${error.name}: ${error.message}` };
  }
}

const resourceCases = [];
for (let i = 0; i < 1500; i++) {
  const resources = Array.from({ length: int(6) }, (_, k) => resource(k));
  const c = { resources, assign: outcome(() => [...assignCursorLocalPluginFolders(resources)]), roots: [] };
  for (const r of resources) {
    const layout = chance(0.5) ? "cursor" : "claude-code";
    const folder = chance(0.3) ? pick(["f", "", "x/y"]) : undefined;
    c.roots.push({ layout, ...(folder !== undefined ? { folder } : {}), ...outcome(() => hostPluginRelativeRoot(layout, r, folder)) });
  }
  resourceCases.push(c);
}

const DIRS = ["", "", "hooks/", "hooks/lib/", "skills/s/", "commands/", ".git/", "node_modules/a/", ".refresh-staging/", ".refreshX/", "com.harnesstap/commands/", "é/", "Z/", "a b/", "_/"];
const FILES = ["a.md", "b.md", "index.js", "run.ts", "hooks.json", "plugin.json", "mcp.json", ".harnesstap-plugin.json", ".refresh", "Z.txt", "é.txt", "_x", "bin.dat", ".mcp.json"];
function hooksJson() {
  return JSON.stringify(pick([
    { hooks: { PreToolUse: [{ hooks: [{ type: "command", command: "node ${CLAUDE_PLUGIN_ROOT}/hooks/index.js" }] }] } },
    { hooks: { Stop: [{ hooks: [{ type: "command", command: "echo hi" }] }] } },
    { modules: ["./index.js"], hooks: {} },
    { hooks: { PreToolUse: [{ matcher: "x", hooks: [{ type: "module", module: "./run.ts" }] }] } },
  ]), null, 2);
}
function manifest() {
  const doc = { $schema: chance(0.7) ? AP_SCHEMA_URL : pick([...AP_LEGACY_SCHEMA_URLS, "https://other"]) };
  if (chance(0.8)) doc.name = pick(["my-plugin", "x", 5]);
  if (chance(0.3)) doc.hooks = pick(["./hooks/hooks.json", "hooks/index.js"]);
  if (chance(0.3)) doc.mcp = "${PLUGIN_ROOT}/mcp.json";
  return JSON.stringify(doc, null, 2);
}
function mcpJson() {
  return JSON.stringify({ mcpServers: { a: { command: "${PLUGIN_ROOT}/bin", args: ["${PLUGIN_ROOT}"] }, b: { type: pick(["sse", "streamable-http"]), url: "https://x" } } }, null, 2);
}
const REFUSED = ['{"s": "\\ud800"}', '{"n": 1e400}'];
function fileBytes(name) {
  const r = rand();
  if (r < 0.06) return { b64: Buffer.from([0x61, 0, 0x62, 0xff]).toString("base64") };
  if (r < 0.1) return { b64: Buffer.from([0x68, 0xc3, 0x28, 0xe2, 0x82, 0x0a, 0xf0, 0x9f, 0x98]).toString("base64") };
  if (r < 0.13) return { text: "\ufeffbom ${PLUGIN_ROOT}" };
  if (r < 0.15) return { text: pick(REFUSED) };
  if (name === "hooks.json") return { text: chance(0.1) ? "{ nope" : hooksJson() };
  if (name === "plugin.json") return { text: chance(0.1) ? "[]" : manifest() };
  if (name === "mcp.json") return { text: mcpJson() };
  if (name.endsWith(".js") || name.endsWith(".ts")) return { text: "export default {}\n" };
  return { text: pick(["body", "uses ${PLUGIN_ROOT}/x", "", "é😀\r\n"]) };
}
function tree() {
  const entries = [];
  const paths = new Set();
  const n = int(9);
  for (let i = 0; i < n; i++) {
    const path = pick(DIRS) + pick(FILES);
    if (paths.has(path)) continue;
    paths.add(path);
    const r = rand();
    if (r < 0.06) entries.push({ path, kind: "link", target: pick(["a.md", "hooks", "missing", "/etc/hostname"]) });
    else if (r < 0.09) entries.push({ path, kind: "unreadable", text: "secret" });
    else if (r < 0.12) entries.push({ path: `${path}.d`, kind: "dir" });
    else entries.push({ path, kind: "file", ...fileBytes(path.split("/").pop()) });
  }
  return entries;
}
function build(entries) {
  rmSync(PKG, { recursive: true, force: true });
  mkdirSync(PKG, { recursive: true });
  for (const e of entries) {
    const abs = join(PKG, e.path);
    try {
      mkdirSync(dirname(abs), { recursive: true });
      if (e.kind === "dir") mkdirSync(abs, { recursive: true });
      else if (e.kind === "link") symlinkSync(e.target, abs);
      else if (e.kind === "unreadable") { writeFileSync(abs, e.text); chmodSync(abs, 0); }
      else writeFileSync(abs, e.b64 !== undefined ? Buffer.from(e.b64, "base64") : e.text);
    } catch {
      e.failed = true;
    }
  }
}

const treeCases = [];
for (let i = 0; i < 1500; i++) {
  const entries = tree();
  build(entries);
  const layout = chance(0.5) ? "cursor" : "claude-code";
  const pluginName = pick(["my-plugin", "", "x y"]);
  const c = { entries: entries.filter((e) => !e.failed), layout, pluginName };
  if (entries.some((e) => e.text !== undefined && REFUSED.includes(e.text))) c.mayHold = true;
  const got = outcome(() => [...emittedHostPluginTree(PKG, layout, pluginName)].map(([relativePath, file]) => ({ relativePath, ...file })));
  Object.assign(c, got);
  treeCases.push(c);
}
rmSync(PKG, { recursive: true, force: true });
rmSync(HT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/host-tree.json", import.meta.url), `${JSON.stringify({ pkg: PKG, resourceCases, treeCases })}\n`);
const errs = resourceCases.filter((c) => c.assign.error).length + resourceCases.flatMap((c) => c.roots).filter((r) => r.error).length;
console.log(`${resourceCases.length} resource cases (${resourceCases.flatMap((c) => c.roots).length} roots, ${errs} errors), ${treeCases.length} trees (${treeCases.filter((c) => c.error).length} errors, ${treeCases.filter((c) => c.mayHold).length} may hold, ${treeCases.reduce((n, c) => n + (c.result?.length ?? 0), 0)} files)`);
