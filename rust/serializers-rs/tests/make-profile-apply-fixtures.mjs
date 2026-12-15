// Records a global profile apply and its dry run, for tests/profile_apply_fixtures.rs:
// `applyProfilePlugin(selector, { dryRun: true })` of src/services/profile-apply.ts over random
// libraries (three profiles, a plugin that is none, dependencies between them, environments) and
// homes: none to three real applies by the original first, then edits by hand (files changed,
// deleted, added), another active profile, and changes to the library. The files of the home, every
// database row, the drift of the active profile, and the dry run's result or error and stderr
// lines are recorded. Then the same
// profile is applied for real at a pinned time: what it returns and prints, and every file and
// row it added, changed or deleted. Ids it drew are numbered in the order they appear, the rows
// first: they keep the order they were drawn in.
// Run from the repo root under Node (linux, with node_modules):
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-profile-apply-fixtures.mjs
import { lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, rmSync, writeFileSync } from "node:fs";
import Module from "node:module";
import { dirname, join } from "node:path";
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
    const run = (...args) => {
      this.db.exec("BEGIN");
      try {
        const result = fn(...args);
        this.db.exec("COMMIT");
        return result;
      } catch (error) {
        this.db.exec("ROLLBACK");
        throw error;
      }
    };
    return Object.assign(run, { immediate: run, deferred: run, exclusive: run });
  }
}
const load = Module._load;
Module._load = function (request, ...rest) {
  return request === "better-sqlite3" ? SqliteShim : load.call(this, request, ...rest);
};

const HOME = "/tmp/ht-profile-dry-run-fixture";
const HT = `${HOME}/.harnesstap`;
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = HT;
delete process.env.DSH_HOME;
delete process.env.SHELL;
mkdirSync(HT, { recursive: true });
process.chdir("/tmp");

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const { createPlugin, addResourceToPlugin, setPluginDefaultEnvironment } = await import("../../../src/models/plugin-model.ts");
const { createEnvironment, upsertEnvironmentEnvVar } = await import("../../../src/models/environment.ts");
const { setHarnessPreference } = await import("../../../src/models/harness.ts");
const { addDependency } = await import("../../../src/services/plugin-dependency.ts");
const { setActiveProfileName } = await import("../../../src/services/active-profile.ts");
const { hashGeneratedContent } = await import("../../../src/services/materialization-ownership.ts");
const { loadGlobalProfileStatusSnapshot } = await import("../../../src/services/global-profile-drift.ts");
const { applyProfilePlugin } = await import("../../../src/services/profile-apply.ts");

let seed = 0xd4a;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const chance = (p) => rand() < p;

const some = (xs, p) => xs.filter(() => chance(p));

const HARNESSES = ["claude-code", "cursor", "codex", "gemini-cli", "copilot-cli", "opencode", "windsurf"];
const RESOURCES = [
  { type: "skill", name: "review", description: "Reviews", content: "# Review\n\nRead it.\n" },
  { type: "skill", name: "review", namespace: "alt", description: "", content: "# Review, the other way\n" },
  { type: "skill", name: "deploy", description: "Deploys \"it\"", content: "Ship it: \u65e5\u672c\n" },
  { type: "skill", name: "hidden", description: "", content: "plain\u{e0041} text\n" },
  { type: "instruction", name: "context", description: "", content: "Be brief.\n" },
  { type: "instruction", name: "style", description: "", content: "Two spaces.\n" },
  { type: "agent", name: "critic", description: "Criticises", content: "You criticise.\n" },
  { type: "command", name: "ship", description: "Ships", content: "Ship $ARGUMENTS\n" },
  { type: "rule", name: "ts", description: "TypeScript", content: "Strict.\n", metadata: { globs: ["*.ts"] } },
  { type: "mcp_server", name: "files", description: "", content: "", metadata: { transport: "stdio", command: "npx", args: ["-y", "files"], env: { TOKEN: "${HT_TOKEN}" } } },
  { type: "mcp_server", name: "web", description: "", content: "", metadata: { transport: "http", url: "https://example.com/mcp" } },
  { type: "env_var", name: "HT_MODE", description: "", content: "", metadata: { key: "HT_MODE", value: "fast" } },
];
const CLAUDE = [
  { plugins: [{ id: "demo@mp" }], marketplaces: { mp: { source: { source: "github", repo: "o/mp" } } } },
  { plugins: [{ id: "demo@mp", enabled: false }, { id: "other@official" }] },
  { marketplaces: { gl: { source: { source: "git", url: "https://gitlab.com/o/gl.git" }, autoUpdate: true } } },
];
const PROFILES = ["work", "home", "oss"];

const write = (rel, text) => {
  mkdirSync(dirname(join(HOME, rel)), { recursive: true });
  writeFileSync(join(HOME, rel), text);
};

function tree(trash = false) {
  const out = [];
  const linked = new Map(); // hard links: the first path of each file
  const walk = (rel) => {
    for (const name of readdirSync(join(HOME, rel)).sort()) {
      const child = rel ? `${rel}/${name}` : name;
      if (child.startsWith(".harnesstap/harnesstap.db") || (!trash && child === ".harnesstap/trash")) continue;
      const st = lstatSync(join(HOME, child));
      if (st.isSymbolicLink()) out.push({ path: child, link: readlinkSync(join(HOME, child)) });
      else if (st.isDirectory()) walk(child);
      else if (linked.has(st.ino)) out.push({ path: child, same: linked.get(st.ino) });
      else if (st.nlink > 1 && linked.set(st.ino, child)) out.push({ path: child, text: readFileSync(join(HOME, child), "utf8") });
      else out.push({ path: child, text: readFileSync(join(HOME, child), "utf8") });
    }
  };
  walk("");
  return out;
}

function dump() {
  const db = getDb();
  const out = {};
  for (const { name } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all()) {
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length === 0 || name === "schema_version") continue;
    out[name] = rows.map((row) => Object.fromEntries(Object.entries(row).filter(([, v]) => v !== null).map(([k, v]) => [k, v instanceof Uint8Array ? { blob: Buffer.from(v).toString("base64") } : v])));
  }
  return out;
}

const RealDate = Date;
const APPLY_TIME = RealDate.parse("2027-01-01T00:00:00.000Z");
async function pinned(fn) {
  globalThis.Date = class extends RealDate {
    constructor(...args) {
      super(...(args.length > 0 ? args : [APPLY_TIME]));
    }
    static now() {
      return APPLY_TIME;
    }
  };
  try {
    return await fn();
  } finally {
    globalThis.Date = RealDate;
  }
}

// Entries of `after` that `before` lacks, and the other way.
const entries = (rows) => Object.entries(rows).flatMap(([table, list]) => list.map((row) => JSON.stringify({ table, row })));
const minus = (xs, ys) => {
  const had = new Set(ys);
  return xs.filter((x) => !had.has(x)).map((x) => JSON.parse(x));
};
const ULID = /01[0-9A-HJKMNP-TV-Z]{24}/g;
function numbered(value, before) {
  const names = new Map();
  return JSON.parse(JSON.stringify(value).replace(ULID, (id) => {
    if (before.includes(id)) return id;
    if (!names.has(id)) names.set(id, `new-${names.size + 1}`);
    return names.get(id);
  }));
}

async function capture(fn) {
  const stderr = [];
  const stdout = [];
  const real = [console.error, console.warn, console.log];
  console.error = console.warn = (...args) => stderr.push(args.join(" "));
  console.log = (...args) => stdout.push(args.join(" "));
  try {
    return { ok: JSON.parse(JSON.stringify(await fn())), stderr, stdout };
  } catch (e) {
    return { error: { name: e.name, message: e.message, ...(e.hints?.length ? { hints: e.hints } : {}) }, stderr, stdout };
  } finally {
    [console.error, console.warn, console.log] = real;
  }
}

const cases = [];
for (let i = 0; i < 110; i++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HT, { recursive: true });
  initializeSchema(getDb());

  const made = RESOURCES.filter((r) => chance(r.name === "hidden" ? 0.1 : 0.7)).map((r) => createResource({ metadata: {}, source: "manual", ...r }));
  const plugins = {};
  for (const name of [...PROFILES, "base", "extra"]) {
    const profile = PROFILES.includes(name) && chance(0.95);
    plugins[name] = createPlugin({
      name, version: "1.0.0", description: "", tags: profile ? ["profile"] : [],
      ...(chance(0.3) ? { claude: pick(CLAUDE) } : {}),
    });
    for (const r of some(made, name === "base" ? 0.25 : 0.4)) addResourceToPlugin(plugins[name].id, r.id, chance(0.15) ? [pick(HARNESSES)] : undefined);
  }
  for (const name of PROFILES) {
    if (chance(0.4)) addDependency(plugins[name].id, "base");
    if (chance(0.2)) addDependency(plugins[name].id, "extra");
    if (chance(0.05)) addDependency(plugins[name].id, "missing");
    if (chance(0.05)) addDependency(plugins[name].id, "@org/pub");
    if (chance(0.04)) addDependency(plugins[name].id, "tool@market");
  }
  if (chance(0.3)) addDependency(plugins.extra.id, "base");
  if (chance(0.5)) {
    const env = createEnvironment({ name: "dev" });
    upsertEnvironmentEnvVar(env.id, "HT_TOKEN", "t-1");
    setPluginDefaultEnvironment(plugins[pick(PROFILES)].id, env.id);
  }
  if (chance(0.95)) setHarnessPreference({ registered_harnesses: some(HARNESSES, 0.45).concat(pick(HARNESSES)).filter((h, k, all) => all.indexOf(h) === k) });
  for (const path of some([".claude/CLAUDE.md", ".claude/settings.json", ".cursor/mcp.json", ".codex/config.toml", ".claude/skills/review/SKILL.md"], 0.15)) {
    write(path, path.endsWith(".json") ? '{"mine":true}\n' : path.endsWith(".toml") ? 'model = "o3"\n' : "mine\n");
  }

  // A host plugin folder HarnessTap installed, and its marketplace folder.
  if (chance(0.3)) {
    const view = ".claude/plugins/cache/mp/demo/1.0";
    const files = { "README.md": "demo\n", "skills/x/SKILL.md": "x\n" };
    for (const [path, text] of Object.entries(files)) write(`${view}/${path}`, text);
    const hashes = Object.fromEntries(Object.entries(files).map(([path, text]) => [path, hashGeneratedContent(text)]));
    write(".harnesstap/cache/host-plugin-views.json", JSON.stringify({ version: 2, views: { [`${HOME}/${view}`]: { created: true, files: hashes } } }));
    write(".claude/plugins/marketplaces/mp/.claude-plugin/marketplace.json", JSON.stringify({ name: "mp", owner: { name: "HarnessTap" }, plugins: [{ name: "demo", version: "1.0", source: "./plugins/demo" }] }));
    if (chance(0.7)) write(".claude/plugins/installed_plugins.json", JSON.stringify({ version: 2, plugins: { "demo@mp": [{ scope: "user", installPath: `${HOME}/${view}`, version: "1.0" }] } }));
  }

  // What was applied before, by the original.
  const applied = [];
  for (let n = pick([0, 1, 1, 2, 3]); n > 0; n--) {
    const name = pick(PROFILES);
    const run = await capture(() => applyProfilePlugin(name, { conflictPolicy: "replace", pull: false, yes: true, forceUnicode: true }));
    if (run.error) continue;
    applied.push(name);
    if (chance(0.95)) setActiveProfileName(name);
  }
  if (chance(0.05)) setActiveProfileName(pick(["gone", "base"]));

  // Then the user's edits, in the home and in the library.
  const emitted = tree().map((e) => e.path).filter((p) => !p.startsWith(".harnesstap/"));
  for (const path of some(emitted, 0.12)) {
    if (chance(0.4)) rmSync(join(HOME, path));
    else if (path.endsWith(".json")) write(path, '{"edited":1}\n');
    else write(path, `${readFileSync(join(HOME, path), "utf8")}edited\n`);
  }
  const changed = some(PROFILES, 0.3);
  for (const name of changed) {
    if (chance(0.5)) getDb().prepare("DELETE FROM plugin_resources WHERE plugin_id = ? AND \"order\" = 0").run(plugins[name].id);
    else if (made.length) addResourceToPlugin(plugins[name].id, pick(made).id);
  }

  const selector = chance(0.04) ? pick(["empty", "nope", "base"]) : pick(PROFILES);
  const options = {
    conflictPolicy: pick(["replace", "replace", "skip", "cancel"]),
    ...(chance(0.6) ? { pull: false } : {}),
    ...(chance(0.15) ? { harness: pick(["cursor", "claude-code,codex", "no-such", "codex,codex"]) } : {}),
    ...(chance(0.15) ? { recordActiveProfile: false } : {}),
    ...(chance(0.2) ? { forceUnicode: true } : {}),
    ...(chance(0.15) ? { forceRemove: true } : {}),
    ...(chance(0.3) ? { pinSkillEmits: false, mergeLiveSkillMarkdown: false } : {}),
    ...(chance(0.3) ? { planPluginFolders: true } : {}),
  };
  const before = { tree: tree(), rows: dump() };
  // A dependency to pull goes to the network, which the port holds before.
  const pulls = options.pull === undefined && Object.values(before.rows.resources ?? []).some((r) => r.type === "plugin" && r.name.includes("pub"));
  if (pulls) options.pull = false;
  // The drift of the active profile, as the status reads it before its live harness rows.
  const drift = await capture(async () => {
    const { value } = await loadGlobalProfileStatusSnapshot({ depth: "fast", harness: options.harness });
    const { active_profile, profile_exists, applied, snapshot_id, snapshot_at, stack_in_sync, has_drift, changes, warning } = value;
    return { active_profile, profile_exists, applied, snapshot_id, snapshot_at, stack_in_sync, has_drift, warning, changes: changes.map(({ affected_resources, ...change }) => change) };
  });
  const out = await capture(() => applyProfilePlugin(selector, { ...options, dryRun: true }));
  if (JSON.stringify(tree()) !== JSON.stringify(before.tree)) throw new Error(`case ${i}: the dry run wrote`);
  delete out.stdout;
  delete drift.stdout;
  // For real. The trash of the applies before is left out.
  rmSync(join(HT, "trash"), { recursive: true, force: true });
  const ran = await pinned(() => capture(() => applyProfilePlugin(selector, options)));
  const files = [tree(true), before.tree].map((list) => list.map((e) => JSON.stringify(e)));
  const rows = [dump(), before.rows].map(entries);
  const real = numbered({
    ...ran, rows: minus(rows[0], rows[1]), goneRows: minus(rows[1], rows[0]), added: minus(files[0], files[1]), gone: minus(files[1], files[0]),
  }, JSON.stringify(before));
  cases.push({ selector, options, applied, ...before, drift, out, real });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/profile-apply.json", import.meta.url), `${JSON.stringify({ home: HOME, cases })}\n`);
const n = (f) => cases.filter(f).length;
const errors = {};
for (const c of cases) if (c.out.error) errors[c.out.error.message.slice(0, 60)] = (errors[c.out.error.message.slice(0, 60)] ?? 0) + 1;
console.log(JSON.stringify({
  cases: cases.length, ok: n((c) => c.out.ok), applied: n((c) => c.applied.length), removed: n((c) => c.out.ok?.removed_files?.length), skippedRemovals: n((c) => c.out.ok?.skipped_removals?.length),
  conflicts: n((c) => c.out.ok?.conflicts.length), skipped: n((c) => c.out.ok?.skipped_files.length), drift: n((c) => c.drift.ok?.changes.length), deleted: n((c) => c.drift.ok?.changes.some((x) => x.type === "deleted")), keptDrift: n((c) => c.drift.ok?.changes.some((x) => x.removal_group)), driftWarned: n((c) => c.drift.ok?.warning), driftStderr: n((c) => c.drift.stderr.length), driftErrors: n((c) => c.drift.error), realOk: n((c) => c.real.ok), snapshots: n((c) => c.real.ok?.snapshot_id), cancelled: n((c) => c.real.ok?.cancelled), realRemoved: n((c) => c.real.ok?.removed_files?.length), noticed: n((c) => c.real.stdout.length), realErrors: [...new Set(cases.map((c) => c.real.error?.message.slice(0, 50)))].length, env: n((c) => c.out.ok?.default_environment_name), stderr: n((c) => c.out.stderr.length), errors,
}));
