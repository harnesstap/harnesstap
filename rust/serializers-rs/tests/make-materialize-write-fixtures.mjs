// Records the write half of the apply (src/services/applier.ts) for
// tests/materialize_write_fixtures.rs: materializeFiles for real (the Cursor local plugin prune,
// the legacy emit repair, then each file written through writeSerializedFile, with the Claude
// plugin registry and shared config backups and the Claude settings key records), then
// removeStaleProjectDeployedFiles (removeGlobalMaterializedFiles), over random trees: owned,
// modified, preexisting and unowned files, host plugin folders with their records, read-only
// files and folders, a file where a folder is needed, links out of the root at the leaf and
// above it, Cursor local plugin folders (the current one and a previous one with the same
// sidecar), and legacy Roo and Antigravity emits (missing, owned, edited, through a folder link
// out of the root). After each call the whole tree under HOME and the outside folder (every file,
// folder and link with its mode and bytes, the trash included, the database file left out), every
// database row, the result or error and the stderr lines are recorded.
// ulid() counts and the clock is pinned, so ids and times are the test's own.
// Record on Linux, under Node, as a user who is not root, from the main checkout (node_modules
// there, linked as ./node_modules here), with SHELL unset:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-materialize-write-fixtures.mjs
import { chmodSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import Module, { registerHooks } from "node:module";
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

// ulid() as a counter the test repeats: `01J` and the count on 23 digits.
let ulidCount = 0;
globalThis.__htUlid = () => `01J${String(++ulidCount).padStart(23, "0")}`;
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "ulid") {
      return {
        shortCircuit: true,
        url: `data:text/javascript,${encodeURIComponent("export const ulid = () => globalThis.__htUlid(); export const monotonicFactory = () => globalThis.__htUlid; export default { ulid };")}`,
      };
    }
    return next(specifier, context);
  },
});

// The clock, pinned.
const RealDate = Date;
const FIXED = RealDate.parse("2026-01-01T00:00:00.000Z");
globalThis.Date = class extends RealDate {
  constructor(...args) {
    super(...(args.length > 0 ? args : [FIXED]));
  }
  static now() {
    return FIXED;
  }
};

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
if (process.env.SHELL) throw new Error("run with SHELL unset");
if (process.getuid?.() === 0) throw new Error("run as a user who is not root");

const HOME = "/tmp/ht-materialize-write-fixture";
const DB_HOME = `${HOME}/.harnesstap`;
const PROJECT = `${HOME}/proj`;
const OUTSIDE = "/tmp/ht-materialize-write-outside";
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = DB_HOME;
delete process.env.DSH_HOME;

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const { recordResourceMaterialization } = await import("../../../src/models/resource-materialization.ts");
const { recordPreexistingPath } = await import("../../../src/models/preexisting-path.ts");
const { hashGeneratedContent } = await import("../../../src/services/materialization-ownership.ts");
const applier = await import("../../../src/services/applier.ts");

let seed = 0x5eed17;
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
const LOCAL = ".cursor/plugins/local";
const SIDECAR = (origin) => `${JSON.stringify({ schema: "urn:harnesstap:cursor-local-plugin:v1", origin_ref: origin }, null, 2)}\n`;

// [path, planned contents, other contents]. A `b64:` prefix is a base64 file.
const TARGETS = [
  ["AGENTS.md", ["# Agents\n", "# Ünïcode 日本\n"], ["mine\n", "# Agents\r\n\n"]],
  ["CLAUDE.md", ["Hello\n"], ["Other\n"]],
  [".claude/skills/review/SKILL.md", ["---\nname: review\n---\nBody\n"], ["edited\n"]],
  ["docs/日本.md", ["# 日本\n"], ["x\n"]],
  ["bin/tool", ["b64:IyEvYmluL3NoCg=="], ["b64:AAEC"]],
  [".mcp.json", ['{"mcpServers":{"one":{"command":"npx"}}}'], ['{"mcpServers":{}}', '{"mcpServers":{"one":{"type":"stdio","command":"npx"}}}']],
  [".claude/settings.json", ['{"enabledPlugins":{"a@m":true},"extraKnownMarketplaces":{"m":{"source":{"source":"github","repo":"o/m"}}}}', '{"enabledPlugins":{"b@m":true}}'], ['{"enabledPlugins":{"user@x":true}}', "not json"]],
  [".claude.json", ['{"mcpServers":{"s":{"command":"uvx"}}}'], ['{"projects":{}}']],
  [".claude/plugins/installed_plugins.json", ['{"version":2,"plugins":{}}'], ['{"version":2,"plugins":{"x@y":[]}}']],
  [".codex/config.toml", ['model = "o3"\n'], ['model = "gpt"\n']],
  [`${VIEW}/skills/x/SKILL.md`, ["view skill\n"], ["user skill\n"]],
  [`${VIEW}/README.md`, ["readme\n"], ["user readme\n"]],
  ["leaf-out.md", ["out\n"], []],
  ["leaf-in.md", ["in\n"], ["old in\n"]],
  // Dangling leaf links: out of the root, inside it, through a folder link out of the root,
  // and through a second link that dangles outside.
  ["leaf-dangling-out.md", ["d\n"], []],
  ["leaf-dangling-in.md", ["d\n"], []],
  ["leaf-escape.md", ["e\n"], []],
  ["leaf-chain.md", ["c\n"], []],
  ["out/file.md", ["x\n"], []],
  ["ro.md", ["ro\n"], ["old ro\n"]],
  ["locked/x.md", ["x\n"], []],
  ["blocker/x.md", ["x\n"], []],
  [".harnesstap/cache/native-agent-plugins/codex/a.json", ['{"a":1}'], []],
];

function fileFor(path, content, mode) {
  const file = content.startsWith("b64:") ? { path, content: content.slice(4), encoding: "base64" } : { path, content };
  if (mode !== undefined) file.mode = mode;
  return file;
}
function bytesOf(content) {
  return content.startsWith("b64:") ? Buffer.from(content.slice(4), "base64") : Buffer.from(content);
}
// The hash an apply row holds for these bytes (base64 files as the on-disk check reads them).
const rowHash = (content) => hashGeneratedContent(content.startsWith("b64:") ? bytesOf(content).toString("utf8") : content);

function build(ops) {
  const kept = [];
  for (const op of ops) {
    const full = op[1];
    try {
      if (op[0] === "chmod") chmodSync(full, op[2]);
      else {
        mkdirSync(dirname(full), { recursive: true });
        if (op[0] === "file") writeFileSync(full, Buffer.from(op[2], "base64"));
        else if (op[0] === "dir") mkdirSync(full, { recursive: true });
        else symlinkSync(op[2], full);
      }
      kept.push(op);
    } catch {
      // a file where a folder is planned (or the other way): left out
    }
  }
  return kept;
}

function unlockAll(dir) {
  let st;
  try {
    st = lstatSync(dir);
  } catch {
    return;
  }
  if (st.isSymbolicLink() || !st.isDirectory()) return;
  try {
    chmodSync(dir, 0o755);
  } catch {}
  for (const name of readdirSync(dir)) unlockAll(join(dir, name));
}

function tree() {
  const out = [];
  const walk = (dir, prefix) => {
    let names;
    try {
      names = readdirSync(dir).sort();
    } catch {
      out.push({ path: prefix, unreadable: true });
      return;
    }
    for (const name of names) {
      const full = join(dir, name);
      const rel = `${prefix}/${name}`;
      if (rel.startsWith("~/.harnesstap/harnesstap.db")) continue;
      const st = lstatSync(full);
      const mode = st.mode & 0o7777;
      if (st.isSymbolicLink()) out.push({ path: rel, link: readlinkSync(full) });
      else if (st.isDirectory()) {
        out.push({ path: rel, dir: true, mode });
        walk(full, rel);
      } else {
        let bytes = null;
        try {
          bytes = readFileSync(full).toString("base64");
        } catch {}
        out.push({ path: rel, mode, bytes });
      }
    }
  };
  walk(HOME, "~");
  walk(OUTSIDE, "<outside>");
  return out;
}

function dump() {
  const db = getDb();
  const out = {};
  const tables = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all().map((r) => r.name);
  for (const name of tables) {
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length === 0) continue;
    out[name] = rows.map((row) => Object.fromEntries(Object.entries(row).map(([k, v]) => [k, v instanceof Uint8Array ? { blob: Buffer.from(v).toString("base64") } : v])));
  }
  return out;
}

const errorOf = (e) => `${e?.name}: ${e?.message}`;
async function capture(fn) {
  const stderr = [];
  const real = console.error;
  console.error = (...args) => stderr.push(args.join(" "));
  try {
    return { ok: JSON.parse(JSON.stringify(await fn())), stderr };
  } catch (e) {
    return { error: errorOf(e), stderr };
  } finally {
    console.error = real;
  }
}

const scenarios = [];
for (let s = 0; s < 320; s++) {
  closeDb();
  unlockAll(HOME);
  unlockAll(OUTSIDE);
  rmSync(HOME, { recursive: true, force: true });
  rmSync(OUTSIDE, { recursive: true, force: true });
  mkdirSync(DB_HOME, { recursive: true });
  mkdirSync(OUTSIDE, { recursive: true });
  writeFileSync(`${OUTSIDE}/file.md`, "Hello\n");
  ulidCount = 0;
  const target = pick(["global", "project"]);
  const root = target === "global" ? HOME : PROJECT;
  mkdirSync(root, { recursive: true });

  const files = [];
  const ops = [];
  const owned = []; // [path, contents, platform]
  const preexisting = [];
  const resources = []; // [name, content]
  for (const [path, planned, others] of TARGETS) {
    // Paths whose write fails (or whose plan fails) end the call: rare, so most calls get through.
    const rare = ["out/file.md", ".harnesstap/cache/native-agent-plugins/codex/a.json", "ro.md", "locked/x.md", "blocker/x.md", "leaf-escape.md", "leaf-chain.md"].includes(path);
    if (!chance(rare ? 0.05 : 0.4)) continue;
    const content = pick(planned);
    const mode = path === "bin/tool" || chance(0.1) ? pick([0o755, 0o100644, 0o600, 493.9]) : undefined;
    files.push(fileFor(path, content, mode));
    const state = pick(["none", "planned", "other", "other"]);
    const live = state === "planned" ? content : state === "other" && others.length > 0 ? pick(others) : null;
    if (path === "out/file.md") ops.push(["link", "out", OUTSIDE]);
    else if (path === "leaf-out.md") ops.push(["link", "leaf-out.md", `${OUTSIDE}/file.md`]);
    else if (path === "leaf-dangling-out.md") ops.push(["link", path, `${OUTSIDE}/dangling-new.md`]);
    else if (path === "leaf-dangling-in.md") ops.push(["link", path, pick([`${root}/dangling-target.md`, "dangling-target.md"])]);
    else if (path === "leaf-escape.md") {
      ops.push(["link", "sub-out", OUTSIDE]);
      ops.push(["link", path, "sub-out/escape-new.md"]);
    } else if (path === "leaf-chain.md") {
      ops.push(["link", "chain-mid", pick([`${OUTSIDE}/chain-new.md`, `${OUTSIDE}/file.md`])]);
      ops.push(["link", path, "chain-mid"]);
    } else if (path === "leaf-in.md") {
      ops.push(["file", "leaf-target.md", bytesOf(live ?? "old in\n").toString("base64")]);
      ops.push(["link", "leaf-in.md", `${root}/leaf-target.md`]);
    } else if (path === "locked/x.md") {
      ops.push(["dir", "locked"]);
      ops.push(["chmod", "locked", 0o555]);
    } else if (path === "blocker/x.md") ops.push(["file", "blocker", Buffer.from("a file\n").toString("base64")]);
    else if (path.startsWith(".harnesstap/cache/native") && target === "project") ops.push(["link", ".harnesstap", OUTSIDE]);
    else if (path === ".mcp.json" && chance(0.08)) {
      // A folder where the shared config goes, or a config nobody can read.
      if (chance(0.5)) ops.push(["dir", ".mcp.json"]);
      else {
        ops.push(["file", path, bytesOf(pick(others)).toString("base64")]);
        ops.push(["chmod", path, 0]);
      }
    } else if (live !== null) {
      ops.push(["file", path, bytesOf(live).toString("base64")]);
      const readOnly = path === "ro.md" || (path === ".claude/plugins/installed_plugins.json" && chance(0.15)) || chance(0.01);
      if (readOnly) ops.push(["chmod", path, 0o444]);
    }
    if (chance(0.35)) owned.push([path, pick([content, live ?? content, "older\n"]), "claude-code"]);
    else if (live !== null && chance(0.15)) preexisting.push([path, chance(0.5) ? rowHash(live) : ""]);
  }

  // A Cursor local plugin this apply writes, with stale files in its folder and in the folder
  // an earlier apply used for the same plugin.
  if (chance(0.3)) {
    const folder = pick(["demo", "demo--mkt"]);
    const origin = pick(["demo@mkt", "nope"]);
    files.push({ path: `${LOCAL}/${folder}/.harnesstap-plugin.json`, content: SIDECAR(origin) });
    files.push({ path: `${LOCAL}/${folder}/skills/a/SKILL.md`, content: "a\n" });
    if (chance(0.3)) {
      // A second plugin's folder in the same apply.
      files.push({ path: `${LOCAL}/other/.harnesstap-plugin.json`, content: SIDECAR("other@mkt") });
      ops.push(["file", `${LOCAL}/other/skills/gone/SKILL.md`, Buffer.from("gone\n").toString("base64")]);
      if (chance(0.7)) owned.push([`${LOCAL}/other/skills/gone/SKILL.md`, "gone\n", "cursor"]);
    }
    if (chance(0.7)) {
      ops.push(["file", `${LOCAL}/${folder}/skills/stale/SKILL.md`, Buffer.from("stale\n").toString("base64")]);
      if (chance(0.6)) owned.push([`${LOCAL}/${folder}/skills/stale/SKILL.md`, pick(["stale\n", "older\n"]), "cursor"]);
      if (chance(0.3)) ops.push(["link", `${LOCAL}/${folder}/linked.md`, `${OUTSIDE}/file.md`]);
    }
    if (chance(0.6)) {
      const old = pick(["old", "demo-old"]);
      ops.push(["file", `${LOCAL}/${old}/.harnesstap-plugin.json`, Buffer.from(SIDECAR("demo@mkt")).toString("base64")]);
      ops.push(["file", `${LOCAL}/${old}/rules/r.md`, Buffer.from("r\n").toString("base64")]);
      if (chance(0.6)) owned.push([`${LOCAL}/${old}/rules/r.md`, "r\n", "cursor"]);
      if (chance(0.4)) owned.push([`${LOCAL}/${old}/.harnesstap-plugin.json`, SIDECAR("demo@mkt"), "cursor"]);
    }
  }

  // Legacy emits: Roo rules concatenated into .roomodes, Antigravity workflows.
  if (chance(0.35)) {
    const n = 1 + Math.floor(rand() * 2);
    for (let i = 0; i < n; i++) resources.push([pick(["Style", "Tests", "日本"]) + i, pick(["Use tabs.", "Write tests.\n\nAlways.", "# Inner\ntext"])]);
    const sections = resources.map(([name, content]) => `## ${name}\n\n${content}`);
    const generated = sections.join("\n\n");
    const state = pick(["missing", "owned", "edited", "edited", "whitespace", "blank", "link-out"]);
    if (state === "owned") ops.push(["file", ".roomodes", Buffer.from(generated).toString("base64")]);
    else if (state === "edited") ops.push(["file", ".roomodes", Buffer.from(`${pick(["My modes\n\n", ""])}${sections.map((x) => (chance(0.25) ? `${x} changed` : x)).join("\n\n")}${pick(["\n\nmine", "\r\n", ""])}`).toString("base64")]);
    else if (state === "whitespace") ops.push(["file", ".roomodes", Buffer.from(`${generated}\n\n\n`).toString("base64")]);
    else if (state === "blank") ops.push(["file", ".roomodes", Buffer.from(pick(["  \n", "\n\n", ""])).toString("base64")]);
    else if (state === "link-out") {
      writeFileSync(`${OUTSIDE}/roomodes`, `${generated}\n\nmine`);
      ops.push(["link", ".roomodes", `${OUTSIDE}/roomodes`]);
    }
    owned.push([".roomodes", generated, "roo"]);
    if (chance(0.15)) preexisting.push([".roomodes", ""]);
  }
  if (chance(0.3)) {
    const dir = pick([".agents/workflows/", ".gemini/config/workflows/", ".gemini/config/global_workflows/"]);
    const viaLink = dir === ".agents/workflows/" && chance(0.3);
    if (viaLink) {
      mkdirSync(`${OUTSIDE}/agents/workflows`, { recursive: true });
      writeFileSync(`${OUTSIDE}/agents/workflows/old.md`, "old workflow\n");
      ops.push(["link", ".agents", `${OUTSIDE}/agents`]);
    } else if (chance(0.8)) ops.push(["file", `${dir}old.md`, Buffer.from(pick(["old workflow\n", "edited\n"])).toString("base64")]);
    owned.push([`${dir}old.md`, "old workflow\n", "antigravity"]);
    if (chance(0.5)) owned.push([`${dir}../../escape.md`, "x\n", "antigravity"]);
    if (!viaLink && chance(0.5)) ops.push(["file", `${dir}user.md`, Buffer.from("mine\n").toString("base64")]);
  }

  // Host plugin view records.
  if (chance(0.4)) {
    const view = `${root}/${VIEW}`;
    const records = pick([
      { version: 2, views: { [view]: { created: chance(0.5), files: chance(0.5) ? { "skills/x/SKILL.md": hashGeneratedContent(pick(["user skill\n", "older\n"])) } : {} } } },
      { version: 2, views: { [view]: { created: true, files: {}, legacy: true } } },
      [view],
    ]);
    ops.push(["file", "@db/cache/host-plugin-views.json", Buffer.from(JSON.stringify(records)).toString("base64")]);
  }

  const built = build(ops.map((op) => [op[0], op[1].startsWith("@db/") ? `${DB_HOME}/${op[1].slice(4)}` : `${root}/${op[1]}`, ...op.slice(2)]));
  const outsideStart = tree().filter((e) => e.path.startsWith("<outside>"));
  initializeSchema(getDb());
  const anchor = createResource({ type: "skill", name: "anchor", namespace: "", description: "", content: "x", metadata: {}, source: "", origin_kind: "manual", origin_ref: "" });
  const rules = resources.map(([name, content]) => createResource({ type: "rule", name, namespace: "", description: "", content, metadata: {}, source: "", origin_kind: "manual", origin_ref: "" }));
  for (const [path, content, platform] of owned) {
    const ids = platform === "roo" ? rules.map((r) => r.id) : [anchor.id];
    for (const id of ids) {
      recordResourceMaterialization({
        resource_id: id,
        scope: target,
        project_id: null,
        root_path: root,
        platform_id: platform,
        path,
        action: "edit-file",
        ownership_key: `k:${path}:${id}`,
        generated_hash: rowHash(content),
      });
    }
  }
  for (const [path, hash] of preexisting) recordPreexistingPath({ root_path: root, path, content_hash: hash });
  // A rule deleted after its rows were written (the rows stay, as with foreign keys off).
  if (rules.length > 0 && chance(0.2)) {
    const db = getDb();
    db.exec("PRAGMA foreign_keys = OFF");
    db.prepare("DELETE FROM resources WHERE id = ?").run(rules[0].id);
    db.exec("PRAGMA foreign_keys = ON");
  }

  const policy = pick(["replace", "replace", "replace", "skip", "prompt"]);
  const answers = policy === "prompt" ? Array.from({ length: 1 + Math.floor(rand() * 3) }, () => pick(["replace", "skip"])) : null;
  const options = { policy, answers };
  const opts = () => {
    let i = 0;
    return { conflictPolicy: policy, ...(answers ? { conflictResolver: () => answers[i++ % answers.length] } : {}) };
  };
  const rowsBefore = dump();
  // The blob files the seeded resources wrote.
  const blobs = tree().filter((e) => e.path.startsWith("~/.harnesstap/blobs"));
  const ulidStart = ulidCount;
  const materialized = await capture(() => applier.materializeFiles(files, root, opts()));
  // Rows and trees are kept only where they changed.
  const after1 = { tree: tree(), rows: dump() };
  const afterMaterialize = { tree: after1.tree, rows: JSON.stringify(after1.rows) === JSON.stringify(rowsBefore) ? null : after1.rows, ulids: ulidCount };

  // Then the stale removal: paths deployed before (owned, made up, outside, Cursor's own skills).
  const previous = [...new Set([...owned.map(([p]) => p), ...files.map((f) => f.path)])].filter(() => chance(0.6));
  if (chance(0.3)) previous.push("./AGENTS.md", "docs\\日本.md", "", ".cursor/skills-cursor/x/SKILL.md", "out/file.md", "../up.md");
  const desired = files.map((f) => f.path).filter(() => chance(0.5));
  const removalOptions = pick([{}, { applyId: "01JFIXEDAPPLY0000000000000", snapshotId: "snap1" }, { forceRemove: true }]);
  const removed = await capture(() => applier.removeStaleProjectDeployedFiles(root, previous, desired, removalOptions));
  const after2 = { tree: tree(), rows: dump() };
  const afterRemoval = {
    tree: JSON.stringify(after2.tree) === JSON.stringify(after1.tree) ? null : after2.tree,
    rows: JSON.stringify(after2.rows) === JSON.stringify(after1.rows) ? null : after2.rows,
    ulids: ulidCount,
  };

  scenarios.push({ name: `s${s}`, target, root, tree: built, outsideStart, blobs, rowsBefore, ulidStart, files, options, materialized, afterMaterialize, previous, desired, removalOptions, removed, afterRemoval });
}
closeDb();
unlockAll(HOME);
unlockAll(OUTSIDE);
rmSync(HOME, { recursive: true, force: true });
rmSync(OUTSIDE, { recursive: true, force: true });

writeFileSync(new URL("./fixtures/materialize-write.json", import.meta.url), `${JSON.stringify({ home: HOME, outside: OUTSIDE, scenarios })}\n`);
console.log(`${scenarios.length} scenarios`);
