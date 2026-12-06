// Records the planning half of the apply writes (src/services/applier.ts) for
// tests/materialize_fixtures.rs: planMaterializationConflicts, planMaterialization (every
// conflict policy, a resolver answering from a list, snapshot owners that auto-replace),
// materializeFiles as a dry run and for a cancelled plan, and planMaterializationAcrossHarnesses,
// over random live trees: files with the planned bytes, with contents drift treats as the same
// (JSON, TOML, MCP, line endings), with other bytes, unreadable ones, links out of the root at the
// leaf and above it, link loops, host plugin folders with their records, paths that leave the
// root, and materialization rows, imported snapshot installs and the host plugin view records
// that make a file owned, modified or someone else's. The pure fileContentsEquivalentForDrift is
// recorded on its own at the end. Nothing recorded here writes.
// Each scenario runs against a fresh database and tree; the test rebuilds both from what is
// recorded here (the rows are dumped after seeding).
// Record on Linux, under Node, as a user who is not root (unreadable files must stay unreadable).
// From the main checkout (node_modules there, linked as ./node_modules here), with SHELL unset:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-materialize-fixtures.mjs
// better-sqlite3 stands on node:sqlite here, so its native build is not needed.
import { chmodSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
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
if (process.getuid?.() === 0) throw new Error("run as a user who is not root");

const HOME = "/tmp/ht-materialize-fixture";
const DB_HOME = `${HOME}/.harnesstap`;
const PROJECT = `${HOME}/proj`;
const OUTSIDE = "/tmp/ht-materialize-outside";
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = DB_HOME;
delete process.env.DSH_HOME;

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const { recordResourceMaterialization } = await import("../../../src/models/resource-materialization.ts");
const { createImportedSnapshot, recordImportedSnapshotInstall } = await import("../../../src/models/imported-snapshot.ts");
const { hashGeneratedContent } = await import("../../../src/services/materialization-ownership.ts");
const { fileContentsEquivalentForDrift } = await import("../../../src/services/file-contents-drift.ts");
const applier = await import("../../../src/services/applier.ts");

let seed = 0x3a7e41;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const chance = (p) => rand() < p;

const VIEW = ".claude/plugins/cache/mkt/demo/1.0";

// Each planned path with the contents it may be planned with and the contents a live file may
// hold: [planned, same-by-drift, different]. A `b64:` prefix is a base64 file.
const KINDS = {
  md: [["Hello\n", "Hello\r\n\n\n", "Other\n"], ["# Ünïcode 日本\n", "# Ünïcode 日本", "# other\n"]],
  json: [
    ['{"a":1,"b":[1,2]}', '{"b":[1,2],"a":1.0}\n', '{"a":2}'],
    ['{"z":0}', '{"z":0}\r\n', '{"z":-0}'],
    ['{"k":"\\u00e9"}', '{"k":"é"}', '{"k":"\\ud800"}'],
    ['{"x":1,"x":2}', '{"x":2}', "not json"],
    ['{"n":null,"t":true}', '{ "t": true, "n": null }', '{"n":false,"t":true}'],
  ],
  mcp: [
    ['{"mcpServers":{"one":{"command":"npx","args":["-y"]}}}', '{"mcpServers":{"one":{"type":"stdio","command":"npx","args":["-y"]}}}', '{"mcpServers":{"one":{"command":"uvx"}}}'],
    ['{"mcpServers":{}}', "{}", '{"mcpServers":{"n":{"command":"x","n":1e999}}}'],
  ],
  toml: [
    ['a = 1\nb = "x"\n', 'b = "x"\na = 1.0\n', "a = 2\n"],
    ['d = 1979-05-27T07:32:00Z\n', 'd = 1979-05-27T07:32:00Z', "= broken"],
    ["n = -0.0\n", "n = 0\n", "n = nan\n"],
  ],
  bin: [["b64:AAEC/w==", "b64:AAEC/w", "b64:AAEC"]],
};

// [path, kind]. The registry, settings and MCP paths are kept when unowned and the user's.
const PATHS = [
  [".claude/skills/review/SKILL.md", "md"],
  [".agents/skills/é/SKILL.md", "md"],
  ["AGENTS.md", "md"],
  ["CLAUDE.md", "md"],
  ["docs/日本.md", "md"],
  ["rules/style.mdc", "md"],
  [".mcp.json", "mcp"],
  [".cursor/mcp.json", "mcp"],
  ["opencode.json", "mcp"],
  [".claude.json", "mcp"],
  ["tools/MCP_config.json", "mcp"],
  [".claude/settings.json", "json"],
  ["config/app.JSONC", "json"],
  [".claude/plugins/installed_plugins.json", "json"],
  [".cursor/plugins/installed.json", "json"],
  [".claude/plugins/known_marketplaces.json", "json"],
  [".cursor/plugins/installed_plugins.json", "json"],
  [".codex/config.toml", "toml"],
  ["conf/x.toml", "toml"],
  ["bin/tool", "bin"],
  [`${VIEW}/skills/x/SKILL.md`, "md"],
  [`${VIEW}/README.md`, "md"],
  [".harnesstap/cache/native-agent-plugins/codex/a.json", "json"],
  ["out/file.md", "md"],
  ["in/file.md", "md"],
  ["leaf-out.md", "md"],
  ["leaf-in.md", "md"],
  ["dangling.md", "md"],
  ["loop/x.md", "md"],
  ["locked/x.md", "md"],
  ["unreadable.md", "md"],
];
const BAD_PATHS = ["../escape.md", "/abs.md", "", "sub/../x.md", "a\\..\\b.md", "\\win.md", "./ok.md"];

function fileFor(path, content) {
  if (content.startsWith("b64:")) return { path, content: content.slice(4), encoding: "base64" };
  return { path, content };
}
function bytesOf(content) {
  return content.startsWith("b64:") ? Buffer.from(content.slice(4), "base64") : Buffer.from(content);
}

// Ops name absolute paths.
function build(ops) {
  const kept = [];
  for (const op of ops) {
    const full = op[1];
    try {
      if (op[0] === "chmod") {
        chmodSync(full, op[2]);
      } else {
        mkdirSync(dirname(full), { recursive: true });
        if (op[0] === "file") writeFileSync(full, Buffer.from(op[2], "base64"));
        else if (op[0] === "dir") mkdirSync(full, { recursive: true });
        else symlinkSync(op[2], full);
      }
      kept.push(op);
    } catch {
      // a file where a folder is planned (or the other way): left out of the tree
    }
  }
  return kept;
}

function unlock(root) {
  for (const p of [`${root}/locked`, `${root}/unreadable.md`]) {
    try {
      chmodSync(p, 0o755);
    } catch {
      // not there
    }
  }
}

function dump() {
  const db = getDb();
  const out = {};
  for (const name of ["resources", "resource_materializations", "imported_snapshots", "imported_snapshot_installs"]) {
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length > 0) out[name] = JSON.parse(JSON.stringify(rows));
  }
  return out;
}

const errorOf = (e) => `${e?.name}: ${e?.message}`;
async function capture(fn) {
  try {
    return { ok: JSON.parse(JSON.stringify(await fn())) };
  } catch (e) {
    return { error: errorOf(e) };
  }
}
function planOut(plan) {
  return { cancelled: plan.cancelled, conflicts: plan.conflicts, decisions: [...plan.decisions.entries()] };
}

const scenarios = [];
for (let s = 0; s < 400; s++) {
  closeDb();
  unlock(HOME);
  unlock(PROJECT);
  rmSync(HOME, { recursive: true, force: true });
  rmSync(OUTSIDE, { recursive: true, force: true });
  mkdirSync(DB_HOME, { recursive: true });
  mkdirSync(OUTSIDE, { recursive: true });
  writeFileSync(`${OUTSIDE}/file.md`, "Hello\n");
  const target = pick(["global", "project"]);
  const root = target === "global" ? HOME : PROJECT;
  mkdirSync(root, { recursive: true });

  // The planned files, some paths twice, some leaving the root.
  const files = [];
  const live = [];
  const ops = [];
  const owned = [];
  for (const [path, kind] of PATHS) {
    // A folder link out of the root fails the whole plan: rare, so most scenarios get past it.
    if (!chance(path === "out/file.md" ? 0.06 : 0.45)) continue;
    const [planned, same, other] = pick(KINDS[kind]);
    files.push(fileFor(path, planned));
    if (chance(0.08)) files.push(fileFor(path, pick([planned, same, other])));
    const state = pick(["none", "planned", "same", "other", "other"]);
    const content = { none: null, planned, same, other }[state];
    if (path === "out/file.md") ops.push(["link", "out", OUTSIDE]);
    else if (path === "in/file.md") {
      ops.push(["dir", "real-in"]);
      ops.push(["link", "in", `${root}/real-in`]);
      if (content !== null) ops.push(["file", "real-in/file.md", bytesOf(content).toString("base64")]);
    } else if (path === "leaf-out.md") ops.push(["link", "leaf-out.md", `${OUTSIDE}/file.md`]);
    else if (path === "leaf-in.md") {
      ops.push(["file", "leaf-target.md", bytesOf(content ?? planned).toString("base64")]);
      ops.push(["link", "leaf-in.md", `${root}/leaf-target.md`]);
    } else if (path === "dangling.md") ops.push(["link", "dangling.md", pick([`${OUTSIDE}/gone.md`, "gone.md"])]);
    else if (path === "loop/x.md") ops.push(["link", "loop", `${root}/loop`]);
    else if (path === "locked/x.md") {
      ops.push(["dir", "locked"]);
      ops.push(["chmod", "locked", 0]);
    } else if (content !== null) {
      ops.push(["file", path, bytesOf(content).toString("base64")]);
      if (path === "unreadable.md" || chance(0.04)) ops.push(["chmod", path, 0]);
    }
    if (content !== null) live.push([path, content]);
    // An apply row: the planned bytes, the live bytes (owned) or older bytes (modified).
    if (chance(0.35)) owned.push([path, pick([planned, content ?? planned, "older\n"])]);
  }
  if (chance(0.12)) for (const bad of BAD_PATHS) if (chance(0.3)) files.push({ path: bad, content: "x\n" });
  // Host plugin view records: version 2 (created or not, a hash for the skill or not), a
  // version 1 array, or a broken file.
  if (chance(0.5)) {
    const view = `${root}/${VIEW}`;
    const skill = live.find(([p]) => p === `${VIEW}/skills/x/SKILL.md`);
    const records = pick([
      { version: 2, views: { [view]: { created: chance(0.5), files: skill && chance(0.6) ? { "skills/x/SKILL.md": hashGeneratedContent(pick([skill[1], "older\n"])) } : {} } } },
      { version: 2, views: { [view]: { created: true, files: {}, legacy: true } } },
      [view],
      "not json",
    ]);
    ops.push(["file", "@db/cache/host-plugin-views.json", Buffer.from(typeof records === "string" ? records : JSON.stringify(records)).toString("base64")]);
  }

  const tree = build(ops.map((op) => [op[0], op[1].startsWith("@db/") ? `${DB_HOME}/${op[1].slice(4)}` : `${root}/${op[1]}`, ...op.slice(2)]));
  initializeSchema(getDb());
  const resource = createResource({ type: "skill", name: "anchor", namespace: "", description: "", content: "x", metadata: {}, source: "", origin_kind: "manual", origin_ref: "" });
  for (const [path, content] of owned) {
    recordResourceMaterialization({
      resource_id: resource.id,
      scope: target,
      project_id: null,
      root_path: root,
      platform_id: "claude-code",
      path,
      action: pick(["edit-file", "delete-file"]),
      ownership_key: `k:${path}`,
      generated_hash: hashGeneratedContent(content.startsWith("b64:") ? bytesOf(content).toString("utf8") : content),
    });
  }
  const snapshots = [];
  for (let i = 0; i < 2; i++) {
    if (!chance(0.6)) continue;
    const snap = createImportedSnapshot({ source_kind: "marketplace", source_label: "mkt", plugin_name: `p${i}`, ...(chance(0.5) ? { plugin_version: "1.0.0" } : {}), resource_ids: [], metadata: {} });
    snapshots.push(snap.id);
    const installed = files.map((f) => f.path).filter(() => chance(0.4));
    if (installed.length > 0) recordImportedSnapshotInstall({ snapshot_id: snap.id, platform_id: pick(["claude-code", "cursor"]), files: installed });
  }
  const policy = pick([undefined, "prompt", "prompt", "replace", "skip", "cancel"]);
  const answers = policy === "prompt" && chance(0.6) ? Array.from({ length: 1 + Math.floor(rand() * 3) }, () => pick(["replace", "skip", "skip", "cancel"])) : null;
  const options = {
    policy,
    answers,
    currentSnapshotId: pick([undefined, "", ...snapshots]),
    replaceOwnedSnapshotIds: snapshots.filter(() => chance(0.4)),
  };
  const asked = [];
  const opts = () => {
    let i = 0;
    const calls = [];
    asked.push(calls);
    return {
      ...(options.policy ? { conflictPolicy: options.policy } : {}),
      ...(options.answers ? { conflictResolver: (c) => { calls.push(c.path); return options.answers[i++ % options.answers.length]; } } : {}),
      ...(options.currentSnapshotId !== undefined ? { currentSnapshotId: options.currentSnapshotId } : {}),
      replaceOwnedSnapshotIds: options.replaceOwnedSnapshotIds,
    };
  };

  const conflicts = await capture(() => applier.planMaterializationConflicts(files, root));
  let plan = null;
  const planned = await capture(async () => {
    plan = await applier.planMaterialization(files, root, opts());
    return planOut(plan);
  });
  const dry = await capture(() => applier.materializeFiles(files, root, { ...opts(), dryRun: true }));
  // Only a cancelled plan is run for real: it writes nothing.
  const cancelled = plan?.cancelled
    ? { withPlan: await capture(() => applier.materializeFiles(files, root, { ...opts(), plan })), fresh: await capture(() => applier.materializeFiles(files, root, opts())) }
    : null;
  // Two harnesses: a file both emit with the same or drift-equal contents counts once.
  const results = [{ platformId: "claude-code", files: [] }, { platformId: "cursor", files: [] }];
  for (const f of files) {
    const r = chance(0.5) ? 0 : 1;
    results[r].files.push(f);
    if (chance(0.25)) {
      const kind = PATHS.find(([p]) => p === f.path)?.[1];
      const variant = kind ? pick(pick(KINDS[kind])) : f.content;
      results[1 - r].files.push(pick([f, fileFor(f.path, variant), { ...f, encoding: f.encoding ? undefined : "base64" }]));
    }
  }
  const across = await capture(async () => planOut(await applier.planMaterializationAcrossHarnesses(results, root, opts())));
  scenarios.push({ name: `s${s}`, target, root, tree, rows: dump(), files, options, results, conflicts, plan: planned, dry, cancelled, across, asked });
}
closeDb();
unlock(HOME);
unlock(PROJECT);
rmSync(HOME, { recursive: true, force: true });
rmSync(OUTSIDE, { recursive: true, force: true });

// fileContentsEquivalentForDrift on its own.
const units = [];
const UNIT_PATHS = ["a.json", "a.JSONC", "a.toml", ".mcp.json", "x/mcp-config.json", "notes.md", "config.yaml"];
const POOL = [...Object.values(KINDS).flat(2).filter((c) => !c.startsWith("b64:")), "", "\n", "[]", "[1,2]", "[2,1]", "1", "1.0", "-0", "0", "null", '{"__proto__":1}', '{"a":{"b":[{"c":1}]}}', '{"a":{"b":[{"c":1.0}]}}', "[a]\nx = 1\n", "[a]\nx = 1\n[b]\n"];
for (let i = 0; i < 1200; i++) {
  const path = pick(UNIT_PATHS);
  const current = pick(POOL);
  const expected = chance(0.3) ? current : pick(POOL);
  let out;
  try {
    out = { ok: fileContentsEquivalentForDrift(path, current, expected) };
  } catch (e) {
    out = { error: errorOf(e) };
  }
  units.push([path, current, expected, out]);
}

writeFileSync(new URL("./fixtures/materialize.json", import.meta.url), `${JSON.stringify({ home: HOME, outside: OUTSIDE, scenarios, units })}\n`);
console.log(`${scenarios.length} scenarios, ${units.length} units`);
