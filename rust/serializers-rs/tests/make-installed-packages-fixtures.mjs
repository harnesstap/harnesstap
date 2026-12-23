// Records generateFiles (src/services/applier.ts) over home folders with plugins installed, for
// tests/installed_packages_fixtures.rs: which parts of a plugin the harness loads itself
// (Claude Code installs, Cursor installs, installs HarnessTap registered), and where the MCP
// servers of an installed plugin point (package cache, marketplace and git checkouts, harness
// install trees, a path; plugin data folders made before, foreign, or missing).
// Recorded as make-applier-fixtures.mjs is (same command, this file).
import { existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import Module from "node:module";
import { dirname } from "node:path";
import { DatabaseSync } from "node:sqlite";

class SqliteShim {
  constructor(path) {
    this.db = new DatabaseSync(path);
  }
  prepare(sql) {
    return this.db.prepare(sql);
  }
  exec(sql) {
    return this.db.exec(sql);
  }
  close() {
    this.db.close();
  }
  pragma(sql) {
    return this.db.prepare(`PRAGMA ${sql}`).all();
  }
  transaction(fn) {
    const run = (...args) => fn(...args);
    return Object.assign(run, { immediate: run, deferred: run, exclusive: run });
  }
}
const load = Module._load;
Module._load = function (request, ...rest) {
  return request === "better-sqlite3" ? SqliteShim : load.call(this, request, ...rest);
};
if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

const HOME = "/tmp/ht-installed-fixture";
const HT = `${HOME}/.harnesstap`;
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = HT;

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const { createPlugin, addResourceToPlugin } = await import("../../../src/models/plugin-model.ts");
const { pluginInstallRootPath } = await import("../../../src/services/agent-plugins/install-root.ts");
const { hostPluginViewsPath } = await import("../../../src/services/package-cache/host-plugin-views.ts");
const { generateFiles } = await import("../../../src/services/applier.ts");

let seed = 0x51a11ed;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const chance = (p) => rand() < p;

const NAMES = ["demo", "tidy", "superpowers"];
const MARKETS = ["mkt", "claude-plugins-official", "local", "obra"];
const GIT = "https://git.example/acme/tidy.git";
const manifest = (name) => JSON.stringify({ name, version: "1.0.0" });

let tree;
function put(path, content) {
  const full = `${HOME}/${path}`;
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, content);
  tree.push([path, content]);
}
function folder(path) {
  mkdirSync(`${HOME}/${path}`, { recursive: true });
  tree.push([path, null]);
}
const inHome = (path) => path.slice(HOME.length + 1);
// A plugin folder, or one that holds no plugin.
function plugin(path, name) {
  if (chance(0.8)) put(`${path}/${pick([".claude-plugin/plugin.json", ".cursor-plugin/plugin.json", "plugin.json"])}`, manifest(name));
  else put(`${path}/README.md`, "no manifest\n");
}

const MCP = [
  { transport: "stdio", command: "./bin/run me.sh", args: ["--root", "${PLUGIN_ROOT}/x", "${PLUGIN_ROOT_SUFFIX}"], env: { 10: "${PLUGIN_DATA}", 2: "v", A: "${PLUGIN_ROOT}:${PLUGIN_DATA}" }, cwd: "./work" },
  { transport: "stdio", command: "${PLUGIN_ROOT}/bin/run", args: [], cwd: "./a/../b" },
  { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: {} },
  { transport: "http", url: "https://mcp.example/${PLUGIN_DATA}", headers: { X: "${PLUGIN_ROOT}" } },
  { transport: "stdio", command: "./..hidden/run", cwd: "." },
];

function dump() {
  const out = {};
  for (const name of ["resources", "plugins", "plugin_resources", "plugin_install_files", "plugin_data_dirs"]) {
    const rows = getDb().prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length > 0) out[name] = JSON.parse(JSON.stringify(rows));
  }
  return out;
}

const scenarios = [];
for (let s = 0; s < 240; s++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(`${HOME}/proj`, { recursive: true });
  mkdirSync(HT, { recursive: true });
  initializeSchema(getDb());
  tree = [];

  // Claude Code installs, some of them folders HarnessTap made.
  const installed = {};
  const views = {};
  for (const name of NAMES) {
    if (!chance(0.45)) continue;
    const market = pick(MARKETS);
    const path = `.claude/plugins/cache/${market}/${name}/1.0.0`;
    plugin(path, name);
    installed[`${name}@${market}`] = [{ scope: pick(["user", "project"]), installPath: chance(0.8) ? `${HOME}/${path}` : `cache/${market}/${name}/1.0.0`, version: "1.0.0" }];
    if (chance(0.5)) views[`${HOME}/${path}`] = { created: chance(0.8), files: chance(0.5) ? { "a.md": "h" } : {}, ...(chance(0.2) ? { legacy: true } : {}) };
  }
  if (Object.keys(installed).length > 0) put(".claude/plugins/installed_plugins.json", chance(0.05) ? "not json" : JSON.stringify({ version: 2, plugins: installed }));
  if (Object.keys(views).length > 0) put(inHome(hostPluginViewsPath()), JSON.stringify({ views }));
  if (chance(0.3)) put(".claude/plugins/marketplaces/alt/.claude-plugin/marketplace.json", JSON.stringify({ name: "alt", plugins: [{ name: pick(NAMES) }] }));
  // Cursor installs.
  for (const name of NAMES) {
    if (chance(0.12)) plugin(`.cursor/plugins/local/${name}`, name);
    if (chance(0.12)) plugin(`.cursor/plugins/cache/${pick(MARKETS)}/${name}/abcdef1`, name);
  }
  // HarnessTap's own caches.
  const cache = ".harnesstap/cache";
  for (const name of NAMES) {
    if (chance(0.15)) plugin(`${cache}/packages/host-plugin/${pick(["mkt", "local"])}/${name}/1.0.0`, name);
    if (chance(0.15)) plugin(`${cache}/marketplaces/mkt/${pick(["", "plugins/", "nested/", "a/b/"])}${name}`, name);
  }
  if (chance(0.25)) {
    const root = `${cache}/git-origins/${createHash("sha256").update(GIT, "utf8").digest("hex")}`;
    plugin(chance(0.5) ? root : `${root}/plugins/tidy`, "tidy");
  }
  if (chance(0.2)) plugin("src/tidy", "tidy");

  // A library of plugin parts, some linked to a library plugin.
  const resources = [];
  const plugins = NAMES.filter(() => chance(0.6)).map((name) => {
    const origin_locator = pick([undefined, `${name}@mkt`, GIT, "acme/cat/demo", `${HOME}/src/tidy`, `${name}@claude-plugins-official`]);
    return createPlugin({ name, version: "1.0.0", origin: origin_locator && chance(0.85) ? "upstream" : "authored", ...(origin_locator ? { origin_locator } : {}) });
  });
  for (let i = 0; i < 4; i++) {
    const name = pick(NAMES);
    const type = pick(["skill", "skill", "agent", "command", "mcp_server", "mcp_server", "mcp_server"]);
    const origin_kind = pick(["marketplace_link", "marketplace_link", "manual"]);
    const resource = createResource({
      type,
      name: `${name}-${i}`,
      namespace: "",
      description: "",
      content: type === "mcp_server" ? "" : `Body ${i}\n`,
      metadata: type === "mcp_server" ? pick(MCP) : {},
      source: "",
      origin_kind,
      origin_ref: origin_kind === "manual" ? pick(["", "", `${HOME}/src/tidy`]) : pick([`${name}@mkt`, `${name}@obra`, `${name}@claude-plugins-official`, name]),
    });
    resources.push(resource);
    if (plugins.length > 0 && chance(0.6)) addResourceToPlugin(pick(plugins).id, resource.id);
  }
  // Distinct dates: the original takes a resource's plugins newest first.
  plugins.forEach((p, i) => getDb().prepare("UPDATE plugins SET updated_at = ? WHERE id = ?").run(`2026-01-0${i + 1}T00:00:00.000Z`, p.id));
  for (const p of plugins) {
    if (!chance(0.15)) continue;
    getDb().prepare("INSERT INTO plugin_install_files (plugin_name, plugin_version, relative_path, content_hash) VALUES (?, ?, 'plugin.json', 'h')").run(p.name, p.version);
    if (chance(0.8)) plugin(inHome(pluginInstallRootPath(p.name, p.version)), p.name);
  }
  // Data folders an earlier apply made, foreign ones, and a file in the way.
  for (const name of NAMES) {
    const path = `${HT}/plugin-data/${name}`;
    const state = pick(["ours", "ours", "ours", "ours", "ours", "foreign", "file", "missing"]);
    if (state === "file") put(inHome(path), "x");
    else if (state !== "missing") folder(inHome(path));
    if (state === "ours") getDb().prepare("INSERT INTO plugin_data_dirs (plugin_name, path, created_at) VALUES (?, ?, ?)").run(name, path, "2026-01-01T00:00:00.000Z");
  }

  const target = chance(0.6) ? "global" : "project";
  const root = target === "global" ? HOME : `${HOME}/proj`;
  const platforms = pick([["claude-code"], ["cursor"], ["claude-code", "cursor"], ["codex", "claude-code"], ["opencode"]]);
  const rows = dump();
  const missing = NAMES.filter((name) => !existsSync(`${HT}/plugin-data/${name}`));
  let result;
  try {
    result = { ok: JSON.parse(JSON.stringify(await generateFiles(resources, platforms, root, { target }))) };
  } catch (error) {
    result = { err: `${error?.name}: ${error?.message}` };
  }
  // A folder the original made: this port leaves the call to it.
  const made = missing.filter((name) => existsSync(`${HT}/plugin-data/${name}`));
  scenarios.push({ target, root, platforms, tree, rows, resources, made, result });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/installed-packages.json", import.meta.url), `${JSON.stringify({ home: HOME, scenarios })}\n`);
const text = JSON.stringify(scenarios.map((s) => s.result));
console.log(scenarios.length, "scenarios,", scenarios.filter((s) => s.result.err).length, "errors,", scenarios.filter((s) => s.made.length).length, "made a data folder,", (text.match(/plugin-data-dir/g) ?? []).length, "data folder warnings");
