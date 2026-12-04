// Records scanProjectWithPluginSource and persistMergedProjectScan (src/services/scanner.ts) for
// tests/merged_scan_fixtures.rs, over random projects that hold harness files, a plugin manifest
// (some of them broken) with its own skills, agents and commands, manifest paths that point at
// the harness' skill folders (so dropHarnessSkillsDuplicatingPluginSource drops some), and a
// library seeded with rows those scans collide with (each conflict policy, namespaces, origins,
// live library refs, rows whose metadata is `null`).
// Each scenario runs against a fresh database, with `new Date()` pinned per call; ULIDs are
// compared after renaming them in order of appearance, as in models-rs.
// Record on Linux, under Node, as a user who is not root (readdirSync must sort as libuv does,
// and Linux CI's file system is case-sensitive). From the main checkout (node_modules there,
// linked as ./node_modules here):
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-merged-scan-fixtures.mjs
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
const BASE = Date.UTC(2026, 0, 1);
let now = BASE;
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(now);
    else super(...args);
  }
  static now() {
    return now;
  }
};

const ROOT = "/tmp/ht-merged-scan-fixture";
const HOME = "/tmp/ht-merged-scan-fixture-db";
process.env.HARNESSTAP_HOME = HOME;
rmSync(HOME, { recursive: true, force: true });

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const scanner = await import("../../../src/services/scanner.ts");

let seed = 0x3e6ed5ca;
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

const NAMES = ["alpha", "beta", "gamma"];
const PLUGINS = ["demo", "p1"];
const md = (name) => pick([
  `---\nname: ${name}\ndescription: d ${name}\n---\nBody of ${name}\n`,
  `# ${name}\n\nText\n`,
  `---\nname: ${name}\n---\n`,
  "",
]);
const MANIFESTS = [".claude-plugin/plugin.json", ".codex-plugin/plugin.json", ".cursor-plugin/plugin.json", ".plugin/plugin.json", "plugin.json", ".github/plugin/plugin.json", ".goose-plugin/plugin.json"];

function harness() {
  const ops = [];
  const some = (dir, file) => {
    for (const name of NAMES.filter(() => chance(0.5))) ops.push(["file", `${dir}/${file(name)}`, md(name)]);
  };
  if (chance(0.5)) some(".claude/skills", (n) => `${n}/SKILL.md`);
  if (chance(0.5)) some(".agents/skills", (n) => `${n}/SKILL.md`);
  if (chance(0.3)) some(".claude/agents", (n) => `${n}.md`);
  if (chance(0.3)) some(".claude/commands", (n) => `${n}.md`);
  if (chance(0.25)) some(".cursor/rules", (n) => `${n}.mdc`);
  if (chance(0.5)) ops.push(["file", "AGENTS.md", pick(["Shared\n", md("alpha"), " \n"])]);
  if (chance(0.3)) ops.push(["file", "CLAUDE.md", pick(["Claude\n", "Shared\n"])]);
  if (chance(0.25)) ops.push(["file", ".mcp.json", pick(['{"mcpServers":{"alpha":{"command":"npx","args":["-y","a"]}}}', "{}"])]);
  if (chance(0.15)) ops.push(["file", ".codex/config.toml", pick(['[mcp_servers.beta]\ncommand = "x"\n', 'model = "o3"\n'])]);
  if (chance(0.1)) ops.push(["file", ".harnesstapignore", pick([".claude/skills/beta/**", "AGENTS.md", "*.mdc"])]);
  return ops;
}

function plugin() {
  if (!chance(0.7)) return [];
  const name = pick(PLUGINS);
  const manifest = { name, ...(chance(0.6) ? { version: pick(["1.0.0", "2.1.0"]) } : {}), ...(chance(0.5) ? { description: "A plugin" } : {}) };
  // manifest paths into the harness' own folders: the harness copies of those skills drop
  if (chance(0.3)) manifest.skills = pick(["./.claude/skills/", ".agents/skills", ["./.claude/skills/", "./.agents/skills/"], "./skills/"]);
  if (chance(0.15)) manifest.commands = pick(["./.claude/commands", "cmds"]);
  const ops = [["file", pick(MANIFESTS), pick([
    JSON.stringify(manifest),
    JSON.stringify(manifest),
    JSON.stringify(manifest),
    "{}",
    "not json",
    JSON.stringify({ ...manifest, name: "Bad Name!" }),
  ])]];
  for (const n of NAMES.filter(() => chance(0.4))) ops.push(["file", `skills/${n}/SKILL.md`, md(n)]);
  for (const n of NAMES.filter(() => chance(0.25))) ops.push(["file", `agents/${n}.md`, md(n)]);
  for (const n of NAMES.filter(() => chance(0.2))) ops.push(["file", `commands/${n}.md`, md(n)]);
  if (chance(0.15)) ops.push(["file", "hooks/hooks.json", '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo"}]}]}}']);
  return ops;
}

function build(ops) {
  rmSync(ROOT, { recursive: true, force: true });
  mkdirSync(ROOT, { recursive: true });
  const kept = [];
  for (const op of ops) {
    const full = `${ROOT}/${op[1]}`;
    try {
      mkdirSync(dirname(full), { recursive: true });
      writeFileSync(full, op[2]);
      kept.push(op);
    } catch {
      // a file where a folder is planned (or the other way): left out of the tree
    }
  }
  return kept;
}

function seedRow() {
  const type = pick(["skill", "skill", "agent", "command", "instruction", "rule", "mcp_server"]);
  const pluginRow = chance(0.3);
  const ns = pluginRow ? pick(PLUGINS) : pick(["project", "project", "", "p1"]);
  return {
    type,
    name: type === "instruction" ? pick(["agents-instructions", "claude-code-instructions", "codex-instructions"]) : pick(NAMES),
    namespace: ns,
    description: pick(["", "d"]),
    content: pick(["Body\n", "Shared\n", ""]),
    metadata: chance(0.04) ? null : pick([{}, { content_status: "live" }, { k: 1 }]),
    source: type === "instruction" ? pick(["AGENTS.md", "CLAUDE.md"]) : `.claude/skills/${pick(NAMES)}/SKILL.md`,
    origin_kind: pluginRow ? "marketplace_link" : pick(["local_snapshot", "local_snapshot", "manual", "marketplace_link"]),
    origin_ref: pluginRow ? `${ns}@${ns}` : pick([ROOT, ROOT, "/w/q", ""]),
  };
}

function options() {
  if (chance(0.15)) return undefined;
  const o = {};
  if (chance(0.8)) o.conflictPolicy = pick(["skip", "overwrite", "fail", "prompt"]);
  if (chance(0.4)) o.namespace = pick(["project", "", "p1"]);
  if (chance(0.4)) o.originRef = pick([ROOT, "/w/q", ""]);
  return o;
}

function plain(value) {
  return JSON.parse(JSON.stringify(value ?? null, (_k, v) => (v instanceof Map ? [...v] : v)));
}

function dump() {
  const db = getDb();
  const out = {};
  for (const name of ["resources", "imported_snapshots"]) {
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length > 0) out[name] = plain(rows);
  }
  return out;
}

const FILTERS = [undefined, undefined, undefined, "claude-code", "codex", "cursor"];
const scenarios = [];
for (let s = 0; s < 500; s++) {
  const tree = build([...harness(), ...plugin()]);
  const seeds = Array.from({ length: int(7) }, seedRow);
  const plan = [{ fn: "scanProjectWithPluginSource", args: [pick(FILTERS) ?? null] }];
  for (let i = 1 + int(2); i > 0; i--) plan.push({ fn: "persistMergedProjectScan", args: [pick(FILTERS) ?? null, options() ?? null] });
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  now = BASE;
  initializeSchema(getDb());
  const calls = [];
  const run = async (fn, args, body) => {
    try {
      calls.push({ fn, args, result: plain(await body()) });
    } catch (error) {
      calls.push({ fn, args, error: { name: error.name, message: error.message } });
    }
  };
  for (const row of seeds) await run("createResource", [row], () => createResource(row));
  for (const { fn, args } of plan) {
    now = BASE + calls.length * 1000;
    const [filter, opts] = args;
    await run(fn, args, () => scanner[fn](ROOT, filter ?? undefined, ...(fn === "persistMergedProjectScan" ? [opts ?? undefined] : [])));
  }
  scenarios.push({ name: `s${s}`, tree, calls, dump: dump() });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/merged-scan.json", import.meta.url), `${JSON.stringify({ root: ROOT, home: HOME, base: new RealDate(BASE).toISOString(), scenarios })}\n`);
const calls = scenarios.flatMap((s) => s.calls);
const count = (f) => calls.filter((c) => c.fn === f).length;
console.log(
  `${scenarios.length} scenarios, ${calls.length} calls, ${calls.filter((c) => c.error).length} errors`,
  { createResource: count("createResource"), scanProjectWithPluginSource: count("scanProjectWithPluginSource"), persistMergedProjectScan: count("persistMergedProjectScan") },
  `plugin results: ${calls.filter((c) => c.result?.plugin?.length || c.result?.scan?.plugin?.length).length}`,
);
