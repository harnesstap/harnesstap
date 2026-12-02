// Records `emitHostPluginTrees` of src/services/host-plugin-serialize.ts for
// tests/plugin_data_fixtures.rs over spec plugins that use `${PLUGIN_DATA}`, so
// `ensurePluginDataDir` runs for real against HarnessTap's database: the data folder missing,
// made and owned, made by someone else, a file, a link to a folder, owned in the database but
// gone, and plugin names that cannot name a folder (blank, padded, too long, other
// characters). Each case records the files and warnings, then what is under `plugin-data` and
// the `plugin_data_dirs` rows. `Date` is fixed.
// Run from the repo root under Node:
//   TZ=UTC node --no-warnings --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-plugin-data-fixtures.mjs
import { lstatSync, mkdirSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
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

const ROOT = "/tmp/ht-plugin-data";
rmSync(ROOT, { recursive: true, force: true });
mkdirSync(`${ROOT}/cwd`, { recursive: true });
process.chdir(`${ROOT}/cwd`);
process.env.HOME = `${ROOT}/nohome`;
process.env.HARNESSTAP_HOME = `${ROOT}/boot`;
const { emitHostPluginTrees } = await import("../../../src/services/host-plugin-serialize.ts");
const { getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { AP_SCHEMA_URL } = await import("../../../src/services/agent-plugins/schema-registry.ts");
const { clearCursorPluginInstallsCache } = await import("../../../src/plugins/cursor-inventory.ts");

let seed = 0xda7a;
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

const NAMES = ["my-plugin", "my-plugin", "p", " padded ", "bad name!", "", "a".repeat(129), "a".repeat(128), ".dot", "ok.v2_x", "é"];
const STATES = ["missing", "missing", "owned", "unowned", "file", "link", "row-only"];

const cases = [];
for (let i = 0; i < 600; i++) {
  const home = `${ROOT}/h${i}`;
  const ht = `${home}/.harnesstap`;
  process.env.HARNESSTAP_HOME = ht;
  mkdirSync(ht, { recursive: true });
  const db = getDb();
  initializeSchema(db);
  const layout = chance(0.5) ? "claude-code" : "cursor";
  const tree = [];
  const file = (path, text) => tree.push({ path, kind: "file", text });
  const resources = [];
  const pre = [];
  for (let k = 1 + int(2); k > 0; k--) {
    const plugin = pick(["p", "q"]);
    const dir = `${home}/.claude/plugins/cache/mp/${plugin}/1.0.0`;
    const manifest = { $schema: AP_SCHEMA_URL, version: "1.0.0" };
    if (chance(0.85)) manifest.name = pick(NAMES);
    file(`${dir}/plugin.json`, JSON.stringify(manifest, null, 2));
    file(`${dir}/mcp.json`, JSON.stringify({ mcpServers: { s: { command: "${PLUGIN_ROOT}/bin", args: ["--data", "${PLUGIN_DATA}/db"], env: { D: "${PLUGIN_DATA}" } } } }));
    if (chance(0.5)) file(`${dir}/commands/c.md`, "uses ${PLUGIN_DATA}");
    resources.push({ id: `r${k}`, type: "plugin", name: plugin, description: "", content: "", metadata: { source_kind: "marketplace", marketplace_name: "mp", resolved_version: "1.0.0" }, source: "", namespace: "", origin_kind: "", origin_ref: `${plugin}@mp`, content_hash: "", content_blob_ref: "", created_at: "", updated_at: "" });
    const safe = (manifest.name ?? plugin).trim();
    if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/.test(safe) || pre.some((p) => p.name === safe)) continue;
    const state = pick(STATES);
    const path = join(ht, "plugin-data", safe);
    pre.push({ name: safe, state });
    if (state === "owned" || state === "unowned") mkdirSync(path, { recursive: true });
    if (state === "file") { mkdirSync(dirname(path), { recursive: true }); writeFileSync(path, "x"); }
    if (state === "link") { mkdirSync(`${home}/elsewhere`, { recursive: true }); mkdirSync(dirname(path), { recursive: true }); symlinkSync(`${home}/elsewhere`, path); }
    if (state === "owned" || state === "row-only" || (state === "link" && chance(0.5))) {
      db.prepare("INSERT INTO plugin_data_dirs (plugin_name, path, created_at) VALUES (?, ?, ?)").run(safe, path, "2025-05-05T00:00:00.000Z");
      if (state === "link") pre[pre.length - 1].row = true;
    }
  }
  for (const e of tree) {
    mkdirSync(dirname(e.path), { recursive: true });
    writeFileSync(e.path, e.text);
  }
  clearCursorPluginInstallsCache();
  const warnings = [];
  let out;
  try {
    out = { files: emitHostPluginTrees(resources, { layout, homeRoot: home, files: [], surfaceWarnings: warnings }), warnings };
  } catch (e) {
    out = { error: `${e.name}: ${e.message}` };
  }
  const dataDir = join(ht, "plugin-data");
  let after = [];
  try {
    after = readdirSync(dataDir).sort().map((name) => {
      const st = lstatSync(join(dataDir, name));
      return [name, st.isSymbolicLink() ? "link" : st.isDirectory() ? "dir" : "file"];
    });
  } catch {}
  const rows = db.prepare("SELECT plugin_name, path, created_at FROM plugin_data_dirs ORDER BY plugin_name").all().map((r) => [r.plugin_name, r.path, r.created_at]);
  cases.push({ home, layout, tree, resources, pre, out, after, rows });
  rmSync(home, { recursive: true, force: true });
}
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/plugin-data.json", import.meta.url), `${JSON.stringify({ root: ROOT, cases })}\n`);
const n = (f) => cases.filter(f).length;
const warned = (s) => n((c) => c.out.warnings?.some((w) => w.message.includes(s)));
console.log(JSON.stringify({
  cases: cases.length, errors: n((c) => c.out.error),
  made: n((c) => c.rows.some((r) => r[2] === "2026-01-01T00:00:00.000Z")),
  notDir: warned("is not a directory"), notOwned: warned("not owned by HarnessTap"), badName: warned("cannot be used as a plugin data directory"),
}));
