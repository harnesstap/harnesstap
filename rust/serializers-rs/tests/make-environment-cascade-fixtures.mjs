// Records src/services/environment-cascade.ts (and the secret-resolver.ts it calls) for
// tests/environment_cascade_fixtures.rs. Each scenario seeds a fresh database (environments with
// env vars, model configs, permissions and secret refs; plugins with a default environment) and
// writes active-environment files, environment files and secret files under the home's and the
// project's .harnesstap (broken JSON, a BOM, folders, array-index keys, values that are not
// strings), sets secret variables, then records the four loaders. The pure helpers are
// recorded on their own at the end (merged resources with their timestamps set to "NOW").
// Record on Linux, under Node, as a user who is not root. From the main checkout (node_modules
// there, linked as ./node_modules here), with SHELL unset:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-environment-cascade-fixtures.mjs
// better-sqlite3 stands on node:sqlite here, so its native build is not needed.
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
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

const HOME = "/tmp/ht-envc-fixture";
const DB_HOME = `${HOME}/.harnesstap`;
const PROJECT = `${HOME}/proj`;
const SECRETS = "/tmp/ht-envc-secrets";
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = DB_HOME;
delete process.env.DSH_HOME;

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { createPlugin } = await import("../../../src/models/plugin-model.ts");
const envModel = await import("../../../src/models/environment.ts");
const cascade = await import("../../../src/services/environment-cascade.ts");

let seed = 0x0e9c4de;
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

const NAMES = ["dev", "prod", "日本", "sp ace", "../outside"];
const KEYS = ["API", "HT", "10", "2", "é", "PATH_X"];
const SECRET_VARS = ["SECRET_A", "SECRET_B", "SECRET_MISSING"];
const SECRET_FILES = [`${SECRETS}/a`, `${SECRETS}/b`, `${SECRETS}/c`, `${SECRETS}/bin`, `${SECRETS}/dir`, `${SECRETS}/missing`, "relative-missing"];
const REF = () => {
  switch (int(6)) {
    case 0:
    case 1:
      return { provider: "env", ref: pick(SECRET_VARS) };
    case 2:
    case 3:
      return { provider: "file", ref: pick(SECRET_FILES) };
    case 4:
      return { provider: "keychain", ref: pick(["svc/acct", "svc", "/acct", "svc/"]) };
    default:
      return pick([{ provider: "vault", ref: "x" }, { provider: "env" }, null, "plain", { provider: 5, ref: "x" }]);
  }
};

function keyed(make, n) {
  const out = {};
  for (let i = int(n); i > 0; i--) out[pick(KEYS)] = make();
  return out;
}

const ENV_FILES = [
  () => JSON.stringify({ values: keyed(() => pick(["v", "", "two words"]), 4), secret_refs: chance(0.4) ? keyed(REF, 3) : undefined }),
  () => JSON.stringify({ values: {} }),
  () => JSON.stringify({ values: [1, 2] }),
  () => JSON.stringify({ values: "str", secret_refs: 7 }),
  () => JSON.stringify({ values: null, secret_refs: keyed(REF, 3) }),
  () => JSON.stringify({ values: { N: 1, B: false, O: { a: 1 } } }),
  () => JSON.stringify({ secret_refs: [{ provider: "env", ref: "SECRET_A" }] }),
  () => '{"values":{"X":1e999}}',
  () => '{"values":{"K":"a","K":"b"}}',
  () => "﻿" + JSON.stringify({ values: { BOM: "x" } }),
  () => "not json",
  () => "null",
  () => "[]",
];

function write(path, content) {
  mkdirSync(dirname(path), { recursive: true });
  if (content === "<dir>") mkdirSync(path, { recursive: true });
  else writeFileSync(path, content);
}

function baseTree(base) {
  const ops = [];
  if (chance(0.6)) ops.push(["active-environment.json", pick([JSON.stringify({ name: pick(NAMES) }), '{"name":""}', '{"name":7}', "not json", "null", '"dev"', "<dir>"])]);
  if (chance(0.5)) ops.push(["active-environment", pick([`${pick(NAMES)}\n`, `  ${pick(NAMES)}  `, "", "\n", "<dir>", "  dev "])]);
  for (const name of NAMES) {
    if (chance(0.35)) ops.push([`environments/${name}.json`, chance(0.05) ? "<dir>" : pick(ENV_FILES)()]);
  }
  for (const [rel, content] of ops) write(`${base}/${rel}`, content);
  return ops;
}

function dump() {
  const db = getDb();
  const out = {};
  for (const name of ["environments", "resources", "environment_resources", "environment_secret_refs", "plugins"]) {
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length > 0) out[name] = JSON.parse(JSON.stringify(rows));
  }
  return out;
}

function run(fn) {
  try {
    const value = fn();
    return { ok: value === undefined ? null : JSON.parse(JSON.stringify(value)) };
  } catch (error) {
    return { err: `${error?.name}: ${error?.message}` };
  }
}

const scenarios = [];
for (let s = 0; s < 240; s++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  rmSync(SECRETS, { recursive: true, force: true });
  mkdirSync(PROJECT, { recursive: true });
  mkdirSync(DB_HOME, { recursive: true });
  write(`${SECRETS}/a`, "s3cret\n");
  write(`${SECRETS}/b`, "two\n\n");
  write(`${SECRETS}/c`, "no newline");
  write(`${SECRETS}/bin`, Buffer.from([0xff, 0x41, 0x0a]));
  write(`${SECRETS}/dir`, "<dir>");
  initializeSchema(getDb());

  const env = {};
  for (const name of SECRET_VARS.slice(0, 2)) {
    if (chance(0.7)) env[name] = pick(["value", "", "line\n", "é"]);
  }
  for (const name of SECRET_VARS) delete process.env[name];
  Object.assign(process.env, env);

  const environmentIds = [];
  for (const name of NAMES) {
    if (!chance(0.4)) continue;
    const environment = envModel.createEnvironment({ name });
    environmentIds.push(environment.id);
    for (let i = int(4); i > 0; i--) envModel.upsertEnvironmentEnvVar(environment.id, pick(KEYS), pick(["v", "", "x y", "日本"]));
    if (chance(0.3)) envModel.upsertEnvironmentModelConfig(environment.id, { model: "sonnet" });
    if (chance(0.3)) envModel.upsertEnvironmentPermission(environment.id, { action: "allow", pattern: "Bash(ls)" });
    for (let i = int(3); i > 0; i--) {
      const ref = REF();
      if (ref && typeof ref === "object" && ["env", "file", "keychain"].includes(ref.provider) && typeof ref.ref === "string") {
        envModel.addSecretRefToEnvironment(environment.id, pick(KEYS), ref.provider, ref.ref);
      }
    }
  }
  const pluginIds = [];
  for (let i = int(4); i > 0; i--) {
    const defaultId = environmentIds.length > 0 && chance(0.7) ? pick(environmentIds) : undefined;
    pluginIds.push(createPlugin({ name: `p${i}`, ...(defaultId ? { default_environment_id: defaultId } : {}) }).id);
  }
  const configured = pluginIds.filter(() => chance(0.8));
  if (chance(0.2)) configured.push("no-such-plugin");

  const home = baseTree(DB_HOME);
  const project = baseTree(`${PROJECT}/.harnesstap`);

  scenarios.push({
    name: `s${s}`,
    env,
    home,
    project,
    rows: dump(),
    configured,
    calls: {
      home: run(() => cascade.loadHomeEnvironmentFragment()),
      project: run(() => cascade.loadProjectActiveEnvironmentFragment(PROJECT)),
      defaults: run(() => cascade.loadPluginDefaultFragments(configured)),
      apply: run(() => cascade.resolveEnvironmentCascadeForApply({ configuredPluginIds: configured })),
    },
  });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
rmSync(SECRETS, { recursive: true, force: true });

// The pure helpers.
const fragment = () => ({ vars: keyed(() => pick(["v", "w", ""]), 4), secretRefs: keyed(() => ({ provider: "env", ref: pick(SECRET_VARS) }), 3) });
const TYPES = ["skill", "rule", "env_var", "model_config", "permission", "instruction"];
const resource = (i) => {
  const type = pick(TYPES);
  return {
    id: `r${i}`,
    type,
    name: pick(["a", "b", "HT", "10"]),
    description: "",
    content: "",
    metadata: type === "env_var" ? { key: pick(KEYS), value: pick(["v", "w"]) } : {},
    source: "",
    namespace: "",
    origin_kind: "manual",
    origin_ref: "",
    content_hash: "",
    content_blob_ref: "",
    created_at: "T",
    updated_at: "T",
  };
};
const resources = () => Array.from({ length: int(7) }, (_, i) => resource(i));
const stamp = (list) => list.map((r) => (r.source === "environment-cascade" ? { ...r, created_at: "NOW", updated_at: "NOW" } : r));
const units = {
  cascade: Array.from({ length: 150 }, () => {
    const input = { home: chance(0.7) ? fragment() : undefined, pluginDefaults: Array.from({ length: int(3) }, fragment) };
    return [input, JSON.parse(JSON.stringify(cascade.resolveEnvironmentCascade(input)))];
  }),
  toFragment: Array.from({ length: 150 }, () => {
    const list = resources();
    const refs = Array.from({ length: int(4) }, () => ({ key: pick(KEYS), provider: pick(["env", "file"]), ref: pick(SECRET_VARS) }));
    return [list, refs, JSON.parse(JSON.stringify(cascade.environmentResourcesToFragment(list, refs)))];
  }),
  merge: Array.from({ length: 150 }, () => {
    const list = resources();
    const frag = fragment();
    return [list, frag, JSON.parse(JSON.stringify(stamp(cascade.mergeResolvedEnvironmentIntoResources(list, frag))))];
  }),
};
writeFileSync(new URL("./fixtures/environment-cascade.json", import.meta.url), `${JSON.stringify({ home: HOME, project: PROJECT, secrets: SECRETS, scenarios, units })}\n`);
const calls = scenarios.flatMap((s) => Object.values(s.calls));
console.log(`${scenarios.length} scenarios, ${calls.length} calls, ${calls.filter((c) => c.err).length} errors`);
