// Records what handleProjectApplyCommand (src/cli/commands/plugin.ts) resolves before it writes,
// for tests/apply_resolve_fixtures.rs:
//
// - Libraries: random plugins, material resources, local dependencies, marketplace and git pins
//   (some with a resolved version) and Claude configs, built through the original's model in a
//   fresh database, then dumped as SQL the test runs on its own database.
// - Calls, each on the library as dumped: resolveApplyRootSelectors (never prompting),
//   resolveApplyPlugins on those roots (with locked versions at times), collectPluginPinsForPrepare
//   and preparePluginPinsForApply where it neither installs nor syncs. fetch is stubbed to fail.
// - resolveApplyHarnessTargets over project trees, flags and harness preferences, with the
//   warnings it prints; resolveApplyConflictPolicy and resolvePluginInstallScope over their
//   inputs.
//
// resolveApplyRootSelectors, resolveApplyPlugins and resolveApplyHarnessTargets are not exported:
// a load hook exports them from plugin.ts as it is read.
//
// Record on Linux, under Node, as a user who is not root, from the main checkout (node_modules
// there, linked as ./node_modules here), with SHELL unset:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 sh -c 'unset SHELL; \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/cli-rs/tests/make-apply-resolve-fixtures.mjs'
import { copyFileSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import Module, { registerHooks } from "node:module";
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

registerHooks({
  load(url, context, next) {
    const result = next(url, context);
    if (url.endsWith("/src/cli/commands/plugin.ts")) {
      return {
        ...result,
        source: `${String(result.source)}\nexport { resolveApplyRootSelectors, resolveApplyPlugins, resolveApplyHarnessTargets };\n`,
      };
    }
    return result;
  },
});

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
if (process.env.SHELL) throw new Error("run with SHELL unset");
if (process.getuid?.() === 0) throw new Error("run as a user who is not root");

const realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (fn, _ms, ...args) => realSetTimeout(fn, 0, ...args);
let fetched = false;
globalThis.fetch = async () => {
  fetched = true;
  throw new TypeError("fetch failed");
};

const HOME = "/tmp/ht-apply-resolve-fixture";
const PROJ = "/tmp/ht-apply-resolve-proj";
const BACKUP = "/tmp/ht-apply-resolve-backup.db";
rmSync(HOME, { recursive: true, force: true });
rmSync(PROJ, { recursive: true, force: true });
process.env.HARNESSTAP_HOME = `${HOME}/.harnesstap`;
process.env.HOME = HOME;
delete process.env.CI;
delete process.env.HARNESSTAP_NO_INTERACTIVE;
mkdirSync(HOME, { recursive: true });

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const model = await import("../../../src/models/plugin-model.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const { addDependency } = await import("../../../src/services/plugin-dependency.ts");
const pinApply = await import("../../../src/services/plugin-pin-apply.ts");
const { resolveApplyConflictPolicy } = await import("../../../src/services/materialization-conflicts.ts");
const { resolvePluginInstallScope } = await import("../../../src/services/plugin-install.ts");
const { ui } = await import("../../../src/ui/index.ts");
const commands = await import("../../../src/cli/commands/plugin.ts");

let warnings = [];
ui.warn = (message) => {
  warnings.push(String(message));
};

let seed = 0xa991e;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

const err = (error) => ({ name: error?.name, message: String(error?.message ?? error), hints: error?.hints ?? [] });

// ---- libraries ----

const DB = `${HOME}/.harnesstap/harnesstap.db`;
const NAMES = ["base", "tool", "kit", "shared", "été"];
const VERSIONS = ["1.0.0", "1.2.0", "2.0.0", "2.0.0-beta.1", "dev"];
const TYPES = ["skill", "rule", "command", "agent"];
const RNAMES = ["lint", "deploy", "style", "review"];
const CONSTRAINTS = ["", "^1.0.0", "2.0.0", "*", "latest", ">=1 <2", "~1.2", "not a range"];
const PINS = ["tool@mk", "kit@mk", "other@mk2", "https://github.com/acme/kit.git", "git@github.com:acme/tool.git", "acme/main/shared"];
const PIN_CONSTRAINTS = ["", "^1.0.0", "1.2.0", "v1.0.0", "*", "abc1234"];
const RESOLVED = ["1.0.0", "1.2.0", "2.5.0", "", "unknown", "abc1234"];
const CLAUDES = [
  { marketplaces: { m: { source: "github", repo: "acme/m" } } },
  { marketplaces: { n: { source: "git", url: "https://example.test/n.git" } }, plugins: ["p@n"] },
  { plugins: ["q@m"] },
];

function library() {
  const plugins = [];
  for (let i = 0, n = 1 + int(6); i < n; i++) {
    try {
      plugins.push(model.createPlugin({
        name: pick(NAMES),
        version: pick(VERSIONS),
        ...(chance(0.25) ? { claude: pick(CLAUDES) } : {}),
      }));
    } catch {}
  }
  for (const plugin of plugins) {
    for (let k = 0, n = int(4); k < n; k++) {
      let resource;
      try {
        resource = createResource({ type: pick(TYPES), name: pick(RNAMES), description: "", content: `c${int(4)}`, metadata: {}, source: "manual" });
      } catch {
        continue;
      }
      try {
        model.addResourceToPlugin(plugin.id, resource.id);
      } catch {}
    }
    for (let k = 0, n = int(3); k < n; k++) {
      try {
        model.addDependencyToPlugin(plugin.id, pick(NAMES), pick(CONSTRAINTS));
      } catch {}
    }
    for (let k = 0, n = chance(0.4) ? int(3) : 0; k < n; k++) {
      try {
        const constraint = pick(PIN_CONSTRAINTS);
        addDependency(plugin.id, pick(PINS), { ...(constraint ? { versionConstraint: constraint } : {}), markDirty: false });
      } catch {}
    }
  }
  const db = getDb();
  for (const row of db.prepare("SELECT id FROM resources WHERE type = 'plugin' ORDER BY rowid").all()) {
    if (chance(0.5)) {
      db.prepare("UPDATE resources SET metadata = json_set(metadata, '$.resolved_version', ?) WHERE id = ?").run(pick(RESOLVED), row.id);
    }
  }
  return plugins;
}

function sqlValue(v) {
  if (v === null || v === undefined) return "NULL";
  if (typeof v === "number" || typeof v === "bigint") return String(v);
  if (v instanceof Uint8Array) return `X'${Buffer.from(v).toString("hex")}'`;
  return `'${String(v).replaceAll("'", "''")}'`;
}

function dump() {
  const db = getDb();
  const out = [];
  const tables = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all();
  for (const { name } of tables) {
    if (name === "schema_migrations" || name === "schema_version") continue;
    for (const row of db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all()) {
      const cols = Object.keys(row);
      out.push(`INSERT OR REPLACE INTO "${name}" (${cols.map((c) => `"${c}"`).join(", ")}) VALUES (${cols.map((c) => sqlValue(row[c])).join(", ")});`);
    }
  }
  return out.join("\n");
}

function restore() {
  closeDb();
  for (const x of ["", "-wal", "-shm"]) rmSync(`${DB}${x}`, { force: true });
  copyFileSync(BACKUP, DB);
}

function selectorLists(plugins) {
  const one = ["missing", "", "base", "tool@1.0.0", "kit@^1", "./pkg.zip", "acme/main/shared"];
  for (const p of plugins) one.push(p.id, p.name, `${p.name}@${p.version}`);
  const lists = one.map((s) => [s]);
  for (let i = 0; i < 6; i++) lists.push([pick(one), pick(one)]);
  for (let i = 0; i < 3 && plugins.length > 1; i++) {
    lists.push([pick(plugins).id, pick(plugins).id, ...(chance(0.5) ? [pick(plugins).id] : [])]);
  }
  return lists;
}

const scenarios = [];
for (let s = 0; s < 80; s++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  initializeSchema(getDb());
  const plugins = library();
  const sql = dump();
  closeDb();
  copyFileSync(DB, BACKUP);
  const calls = [];
  for (const names of selectorLists(plugins)) {
    restore();
    fetched = false;
    const call = { names };
    let roots;
    try {
      roots = await commands.resolveApplyRootSelectors(names, PROJ, { noInteractive: true, format: "human" });
      call.roots = roots;
    } catch (error) {
      call.rootsError = err(error);
    }
    call.fetched = fetched;
    if (roots) {
      const locked = chance(0.3) ? Object.fromEntries(plugins.filter(() => chance(0.5)).map((p) => [p.name, pick(VERSIONS)])) : undefined;
      if (locked) call.locked = locked;
      try {
        const applied = await commands.resolveApplyPlugins(names, PROJ, {
          noInteractive: true,
          resolvedRoots: roots,
          ...(locked ? { lockedVersions: new Map(Object.entries(locked)) } : {}),
        });
        call.plugins = JSON.parse(JSON.stringify(applied));
        const pins = pinApply.collectPluginPinsForPrepare(applied.configuredPluginIds);
        call.pins = pins;
        const prepared = await pinApply.preparePluginPinsForApply({ pins, baseResources: [], projectRoot: PROJ, skipSync: true });
        call.issues = prepared.validationIssues;
        if (pins.length === 0 && !applied.claude) {
          const bare = await pinApply.preparePluginPinsForApply({ pins, baseResources: [], projectRoot: PROJ, claudeConfig: applied.claude });
          call.bareIssues = bare.validationIssues;
        }
      } catch (error) {
        call.pluginsError = err(error);
      }
    }
    calls.push(call);
  }
  // Pins of random plugin ids, the library's own included.
  restore();
  const ids = [...plugins.map((p) => p.id), "missing-id"].filter(() => chance(0.7));
  const pins = pinApply.collectPluginPinsForPrepare(ids);
  const prepare = { ids, pins };
  try {
    prepare.issues = (await pinApply.preparePluginPinsForApply({ pins, baseResources: [], projectRoot: PROJ, skipSync: true })).validationIssues;
  } catch (error) {
    prepare.error = err(error);
  }
  scenarios.push({ sql, calls, prepare });
}
closeDb();

// ---- harness targets ----

const TREES = {
  none: {},
  claude: { ".claude/settings.json": "{}" },
  both: { ".claude/settings.json": "{}", ".cursor/rules/a.mdc": "x" },
  github: { ".github/copilot-instructions.md": "x" },
  manifest: { "apm.yml": "name: p\nversion: 1.0.0\ntargets: [claude, cursor]\n" },
  target: { "apm.yml": "name: p\nversion: 1.0.0\ntarget: copilot\n" },
  unknown: { "apm.yml": "name: p\nversion: 1.0.0\ntargets: [nope]\n" },
  badyaml: { "apm.yml": "name: [\n" },
  list: { "apm.yml": "- 1\n" },
  empty: { "apm.yml": "name: p\nversion: 1.0.0\ntargets: []\n", ".cursor/x": "y" },
};
const PREFS = [null, ["claude-code"], ["cursor", "codex"], ["nope"], []];
const FLAGS = [
  {}, { target: "claude" }, { target: "all" }, { target: "claude,cursor" }, { target: "nope" }, { target: "  " },
  { all: true }, { harness: "cursor" }, { harness: "nope" }, { all: true, target: "claude" }, { harness: "codex", target: "claude" },
];
const targets = [];
for (const [tree, files] of Object.entries(TREES)) {
  for (const pref of PREFS) {
    closeDb();
    rmSync(HOME, { recursive: true, force: true });
    mkdirSync(HOME, { recursive: true });
    initializeSchema(getDb());
    if (pref) {
      getDb().prepare("INSERT INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', ?, '2026-01-01T00:00:00.000Z')").run(JSON.stringify(pref));
    }
    const root = `${PROJ}/${tree}`;
    rmSync(root, { recursive: true, force: true });
    mkdirSync(root, { recursive: true });
    for (const [path, content] of Object.entries(files)) {
      mkdirSync(`${root}/${path}`.replace(/\/[^/]*$/, ""), { recursive: true });
      writeFileSync(`${root}/${path}`, content);
    }
    for (const flags of FLAGS) {
      warnings = [];
      const call = { tree, pref, flags };
      try {
        call.harnesses = commands.resolveApplyHarnessTargets(root, flags);
      } catch (error) {
        call.error = err(error);
      }
      call.warnings = warnings;
      targets.push(call);
    }
  }
}
closeDb();

// ---- conflict policy and install scope ----

const conflict = [];
for (const onConflict of [undefined, "", "replace", "overwrite", "skip", "ignore", "prompt", "cancel", "fail", "merge", "bogus"]) {
  for (const noInteractive of [undefined, true]) {
    for (const ci of [undefined, "true", "1"]) {
      for (const ni of [undefined, "1"]) {
        for (const [stdin, stdout] of [[true, true], [true, false], [false, true], [undefined, true]]) {
          if (ci === undefined) delete process.env.CI; else process.env.CI = ci;
          if (ni === undefined) delete process.env.HARNESSTAP_NO_INTERACTIVE; else process.env.HARNESSTAP_NO_INTERACTIVE = ni;
          Object.defineProperty(process.stdin, "isTTY", { value: stdin, configurable: true });
          Object.defineProperty(process.stdout, "isTTY", { value: stdout, configurable: true });
          const call = { onConflict, noInteractive, ci, ni, stdin, stdout };
          try {
            call.policy = resolveApplyConflictPolicy({ onConflict, noInteractive });
          } catch (error) {
            call.error = err(error);
          }
          conflict.push(call);
        }
      }
    }
  }
}
const scope = [];
for (const projectRoot of ["", "/p", "."]) {
  for (const hasGitOrigin of [false, true]) scope.push({ projectRoot, hasGitOrigin, scope: resolvePluginInstallScope(projectRoot, hasGitOrigin) });
}

rmSync(HOME, { recursive: true, force: true });
rmSync(PROJ, { recursive: true, force: true });
rmSync(BACKUP, { force: true });
writeFileSync(
  new URL("./fixtures/apply-resolve.json", import.meta.url),
  `${JSON.stringify({ home: HOME, proj: PROJ, scenarios, targets, trees: TREES, conflict, scope })}\n`,
);
