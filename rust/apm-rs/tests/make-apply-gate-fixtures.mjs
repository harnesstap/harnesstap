// Records the two gates an apply runs on its resolution, for tests/apply_gate_fixtures.rs:
// evaluateApplyPolicy (src/services/apm-policy.ts) and applyExecutableTrustGate with
// executableTrustResponseFields (src/services/executable-trust.ts), plus overlappingDeployedHashes.
//
// Random libraries (plugins with hooks, MCP servers and other resources, local dependencies,
// git and path origins, Claude configs) are built through the original's model in a fresh
// database and dumped as SQL. Each call restores the library, resolves random roots with
// resolveComposition, writes a project tree (an apm-policy.yml, an apm.yml with grants, a user
// config) and runs both gates on the resolution, with git locks at times. The test runs the
// same SQL, reads the recorded resolution and makes the same tree.
//
// Record on Linux, under Node, as a user who is not root, from the main checkout (node_modules
// there, linked as ./node_modules here), with SHELL unset:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 sh -c 'unset SHELL; \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-rs/tests/make-apply-gate-fixtures.mjs'
import { copyFileSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import Module from "node:module";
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

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
if (process.env.SHELL) throw new Error("run with SHELL unset");
if (process.getuid?.() === 0) throw new Error("run as a user who is not root");

const HOME = "/tmp/ht-apply-gate-fixture";
const PROJ = "/tmp/ht-apply-gate-proj";
const PKG = "/tmp/ht-apply-gate-pkg";
const BACKUP = "/tmp/ht-apply-gate-backup.db";
for (const dir of [HOME, PROJ, PKG]) rmSync(dir, { recursive: true, force: true });
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = `${HOME}/.harnesstap`;
mkdirSync(HOME, { recursive: true });
mkdirSync(`${PKG}/with-bin/bin`, { recursive: true });
mkdirSync(`${PKG}/no-bin`, { recursive: true });

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const model = await import("../../../src/models/plugin-model.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const { resolveComposition } = await import("../../../src/services/resolve/index.ts");
const { evaluateApplyPolicy } = await import("../../../src/services/apm-policy.ts");
const trust = await import("../../../src/services/executable-trust.ts");

let seed = 0x6a7e5;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;
const err = (error) => ({ name: error?.name, message: String(error?.message ?? error) });

const DB = `${HOME}/.harnesstap/harnesstap.db`;
const NAMES = ["base", "tool", "kit", "shared"];
const VERSIONS = ["1.0.0", "1.2.0", "2.0.0"];
const RESOURCES = [
  { type: "skill", name: "lint", metadata: {} },
  { type: "rule", name: "style", metadata: {} },
  { type: "hook", name: "stop", metadata: { event: "Stop" } },
  { type: "hook", name: "pre", metadata: { event: "PreToolUse" } },
  { type: "mcp_server", name: "gh", metadata: { command: "npx" } },
  { type: "mcp_server", name: "remote", metadata: { url: "https://mcp.example.test" } },
  { type: "mcp_server", name: "inert", metadata: {} },
  { type: "command", name: "ship", metadata: {} },
];
const ORIGINS = [
  "https://github.com/acme/kit.git", "git@github.com:Acme/Tools.git", "https://gitlab.example.test/team/shared",
  `${PKG}/with-bin`, `${PKG}/no-bin`, "tool@market", "acme/main/kit",
];

function library() {
  const plugins = [];
  for (let i = 0, n = 2 + int(5); i < n; i++) {
    try {
      plugins.push(model.createPlugin({ name: pick(NAMES), version: pick(VERSIONS) }));
    } catch {}
  }
  const db = getDb();
  for (const plugin of plugins) {
    for (let k = 0, n = int(4); k < n; k++) {
      const r = pick(RESOURCES);
      let resource;
      try {
        resource = createResource({ type: r.type, name: r.name, description: "", content: "{}", metadata: r.metadata, source: "manual" });
      } catch {
        resource = db.prepare("SELECT id FROM resources WHERE type = ? AND name = ?").get(r.type, r.name);
      }
      if (!resource) continue;
      try {
        model.addResourceToPlugin(plugin.id, resource.id);
      } catch {}
    }
    for (let k = 0, n = int(3); k < n; k++) {
      try {
        model.addDependencyToPlugin(plugin.id, pick(NAMES), pick(["", "*", "^1.0.0", "2.0.0"]));
      } catch {}
    }
    if (chance(0.5)) {
      db.prepare("UPDATE plugins SET origin = ?, origin_locator = ? WHERE id = ?").run(pick(["upstream", "catalog", "authored"]), pick(ORIGINS), plugin.id);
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
  for (const { name } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all()) {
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

const POLICIES = [
  null,
  "name: org\nversion: 1.0.0\nenforcement: block\ndependencies:\n  deny: [\"tool\", \"github.com/**\"]\n",
  "name: org\nversion: 1.0.0\nenforcement: warn\ndependencies:\n  allow: [\"base\", \"kit\", \"acme/*\"]\nmanifest:\n  content_types:\n    allow: [skill, hook]\n",
  "name: org\nversion: 1.0.0\nmcp:\n  deny: [\"remote\"]\n  trust_transitive: false\n",
  "name: org\nversion: 1.0.0\nmcp:\n  allow: [\"gh\"]\n  trust_transitive: true\n",
  "name: org\nversion: 1.0.0\nexecutables:\n  deny: [\"kit\", \"acme/*\"]\n  recommend: [\"tool\"]\n",
  "name: org\nversion: 1.0.0\nbin_deploy:\n  deny: [\"tool*\", \"github.com/acme/kit\"]\n",
  "name: org\nversion: 1.0.0\nexecutables:\n  deny_all: true\n",
];
const APMS = [
  null,
  "name: demo\nversion: 1.0.0\n",
  "name: demo\nversion: 1.0.0\nexecutables:\n  allow:\n    kit: { hooks: true, mcp: true }\n    tool: { bin: true }\n",
  "name: demo\nversion: 1.0.0\nexecutables:\n  allow:\n    acme/kit: { hooks: true }\n  deny:\n    shared: { hooks: true, mcp: true }\n",
  "name: demo\nversion: 1.0.0\nexecutables:\n  allow:\n    base#2.0.0: { mcp: true }\n    Acme/Tools: { hooks: true, mcp: true, bin: true }\n",
];
const USERS = [
  null,
  "{\n  \"executables\": { \"allow\": { \"shared\": { \"hooks\": true, \"mcp\": true } } }\n}\n",
  "{ \"executables\": { \"deny\": { \"kit\": { \"mcp\": true } } } }\n",
];
const LOCKS = [
  undefined,
  [{ name: "kit", repo_url: "https://github.com/acme/kit.git" }],
  [{ name: "tool", repo_url: "" }, { name: "tool", repo_url: "https://github.com/other/tool" }],
  [{ name: "shared", repo_url: "git@github.com:acme/shared.git" }],
];

function project(n, files) {
  const root = `${PROJ}/${n}`;
  rmSync(root, { recursive: true, force: true });
  mkdirSync(root, { recursive: true });
  if (files.policy) writeFileSync(`${root}/apm-policy.yml`, files.policy);
  if (files.apm) writeFileSync(`${root}/apm.yml`, files.apm);
  rmSync(`${HOME}/.harnesstap/config.jsonc`, { force: true });
  if (files.user) writeFileSync(`${HOME}/.harnesstap/config.jsonc`, files.user);
  return root;
}

const scenarios = [];
for (let s = 0; s < 70; s++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  initializeSchema(getDb());
  const plugins = library();
  const sql = dump();
  closeDb();
  copyFileSync(DB, BACKUP);
  const calls = [];
  for (let k = 0; k < 10 && plugins.length > 0; k++) {
    restore();
    const selectors = [pick(plugins).id, ...(chance(0.3) ? [pick(plugins).id] : [])];
    let resolution;
    try {
      resolution = resolveComposition({ rootSelectors: selectors });
    } catch {
      continue;
    }
    if (!resolution.selected.some((p) => p.depth > 0)) {
      if (chance(0.7)) continue;
    }
    const files = { policy: pick(POLICIES), apm: pick(APMS), user: pick(USERS) };
    const root = project(s * 10 + k, files);
    const gitLocks = pick(LOCKS);
    const resources = resolution.resources;
    const call = { resolution: JSON.parse(JSON.stringify(resolution)), files, ...(gitLocks ? { gitLocks } : {}) };
    try {
      call.policy = evaluateApplyPolicy({ projectRoot: root, resolution, resources, ...(gitLocks ? { gitLocks } : {}) });
    } catch (error) {
      call.policyError = err(error);
    }
    try {
      const gate = trust.applyExecutableTrustGate({ projectRoot: root, resolution, resources, ...(gitLocks ? { gitLocks } : {}) });
      call.gate = { ...gate, resources: gate.resources.map((r) => r.id), response: trust.executableTrustResponseFields(gate) };
    } catch (error) {
      call.gateError = err(error);
    }
    calls.push(call);
  }
  scenarios.push({ sql, calls });
}
closeDb();

const overlap = [];
const PATHS = ["a.md", "skills/x/SKILL.md", ".claude/settings.json", "b.md"];
for (let i = 0; i < 60; i++) {
  const expected = Object.fromEntries(PATHS.filter(() => chance(0.6)).map((p) => [p, `sha256:${int(9)}`]));
  const files = PATHS.filter(() => chance(0.5)).map((path) => ({ path }));
  overlap.push({ expected: Object.entries(expected), files: files.map((f) => f.path), out: Object.entries(trust.overlappingDeployedHashes(expected, files)) });
}

for (const dir of [HOME, PROJ, PKG]) rmSync(dir, { recursive: true, force: true });
rmSync(BACKUP, { force: true });
writeFileSync(
  new URL("./fixtures/apply-gate.json", import.meta.url),
  `${JSON.stringify({ home: HOME, proj: PROJ, pkg: PKG, scenarios, overlap })}\n`,
);
