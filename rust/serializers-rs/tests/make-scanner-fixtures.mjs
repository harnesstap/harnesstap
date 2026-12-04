// Records the scanning half of src/services/scanner.ts (with scanner-ignore.ts, scan-dedup.ts and
// dropPluginTranslatedResources) for tests/scanner_fixtures.rs: detectHomePlatforms, scanProject,
// scanHomeDefaults (with its console.warn lines), hasSharedProject*Files, isPluginSourcePath,
// loadScanIgnore().ignores and dropHarnessSkillsDuplicatingPluginSource, over random trees built
// from every path the registry configures, with .harnesstapignore files, plugin translation
// markers, plugin pin materialization rows, symlinks, plugin manifests and unreadable files.
// The test rebuilds each tree at the same ROOT and the rows in a database at the same DB folder.
// Record on Linux, under Node, as a user who is not root (unreadable files must stay unreadable):
// bun's readdirSync does not sort names the way libuv does, and on macOS' case-insensitive file
// system a registry path such as `Agents.md` would also answer a lookup of `AGENTS.md`, which
// Linux CI does not. From the main checkout (node_modules there, linked as ./node_modules here):
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-scanner-fixtures.mjs
// better-sqlite3 stands on node:sqlite here, so its native build is not needed: the scan only
// reads plugin_pin_materializations, and the recorder only writes those rows.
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
const ROOT = "/tmp/ht-scanner-fixture";
const DB = "/tmp/ht-scanner-fixture-db";
process.env.HARNESSTAP_HOME = DB;
rmSync(DB, { recursive: true, force: true });

const { getAllPlatforms } = await import("../../../src/platforms/registry.ts");
const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
initializeSchema(getDb());
const scanner = await import("../../../src/services/scanner.ts");
const { loadScanIgnore } = await import("../../../src/services/scanner-ignore.ts");
const { dropHarnessSkillsDuplicatingPluginSource } = await import("../../../src/services/scan-dedup.ts");

let seed = 0x5ca77e5;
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

async function capture(fn) {
  const warns = [];
  const warn = console.warn;
  console.warn = (...a) => warns.push(a.join(" "));
  try {
    const result = await fn();
    return { result: result === undefined ? null : JSON.parse(JSON.stringify(result)), ...(warns.length ? { warns } : {}) };
  } catch (error) {
    return { error: `${error.name}: ${error.message}` };
  } finally {
    console.warn = warn;
  }
}

const platforms = getAllPlatforms();
const ids = platforms.map((p) => p.id);
const strip = (p) => (p.startsWith("~/") ? p.slice(2) : p);
const pathsOf = (paths) => [
  ...Object.entries(paths).filter(([k, v]) => k !== "pathAlternates" && typeof v === "string" && v).map(([, v]) => v),
  ...Object.values(paths.pathAlternates ?? {}).flat(),
];
const ALL_PATHS = [...new Set(platforms.flatMap((p) => [
  ...pathsOf(p.projectPaths),
  ...pathsOf(p.globalPaths),
  ...(p.detectionPaths?.project ?? []),
  ...(p.detectionPaths?.global ?? []),
]).map(strip))];

const NAMES = ["alpha", "beta", "gamma"];
const md = (name) => pick([
  `---\nname: ${name}\ndescription: d ${name}\n---\nBody of ${name}\n`,
  `# ${name}\n\nText\n`,
  "",
  "   \n",
  `---\nname: ${name}\n---\n`,
]);
const json = () => pick([
  '{"mcpServers":{"alpha":{"command":"npx","args":["-y","a"]}}}',
  '{"mcpServers":{}}',
  "{}",
  '{"hooks":{"PreToolUse":[{"matcher":"x","hooks":[{"type":"command","command":"echo"}]}]}}',
  "not json",
]);

function opsFor(path) {
  const ops = [];
  if (path.endsWith("/")) {
    if (chance(0.2)) return [["dir", path]];
    for (const name of NAMES.filter(() => chance(0.5))) {
      if (/skills\/$/.test(path)) ops.push(["file", `${path}${name}/SKILL.md`, md(name)]);
      else ops.push(["file", `${path}${name}.md`, md(name)]);
    }
    return ops.length ? ops : [["dir", path]];
  }
  if (path.endsWith(".json") || path.endsWith(".jsonc")) return [["file", path, json()]];
  if (path.endsWith(".toml")) return [["file", path, pick(['[mcp_servers.alpha]\ncommand = "x"\n', 'model = "o3"\n', "bad = [\n"])]];
  if (path.endsWith(".yaml") || path.endsWith(".yml")) return [["file", path, pick(["extensions: {}\n", "a: 1\n", ": :\n"])]];
  if (/\.(md|mdc|txt)$|^[A-Z.]/.test(path.split("/").pop() ?? "")) return [["file", path, md(pick(NAMES))]];
  return chance(0.5) ? [["dir", path]] : [["file", path, "x\n"]];
}

const IGNORE_LINES = ["AGENTS.md", "!AGENTS.md", ".claude/**", "!.claude/skills/**", "# comment", "*.md", ".agents/skills/alpha/**", "**/beta.md", "", "!", ".cursor", ".github/**/*.md", "  .codex/**  "];
const MANIFESTS = [".goose-plugin/plugin.json", ".plugin/plugin.json", "plugin.json", ".cursor-plugin/plugin.json", ".claude-plugin/plugin.json", ".codex-plugin/plugin.json", ".github/plugin/plugin.json", "sub/marketplace.json"];

function tree() {
  const ops = [];
  for (const path of ALL_PATHS) if (chance(0.06)) ops.push(...opsFor(path));
  if (chance(0.6)) {
    ops.push(pick([
      ["file", "AGENTS.md", md(pick(NAMES))],
      ["file", "AGENTS.md", "  \n"],
      ["dir", "AGENTS.md"],
      ["file", "AGENTS.md", "Shared\n"],
      ["link", "AGENTS.md", "OTHER.md"],
    ]));
    if (chance(0.3)) ops.push(["file", "OTHER.md", "Other\n"]);
  }
  if (chance(0.4)) for (const name of NAMES.filter(() => chance(0.5))) ops.push(["file", `.agents/skills/${name}/SKILL.md`, md(name)]);
  if (chance(0.3)) ops.push(["file", ".agents/AGENTS.md", pick(["Home shared\n", "", " \n"])]);
  if (chance(0.3)) ops.push(["file", ".harnesstapignore", Array.from({ length: 1 + int(4) }, () => pick(IGNORE_LINES)).join(pick(["\n", "\r\n"]))]);
  if (chance(0.3)) {
    // a plugin translation marker beside the resources it names (or names others)
    const [dir, type, files] = pick([
      [".claude/skills/alpha", "skill", ["SKILL.md"]],
      [".agents/skills/beta", "skill", ["SKILL.md"]],
      [".codex/skills/gamma", "skill", ["SKILL.md"]],
      [".claude/agents", "agent", NAMES.map((n) => `${n}.md`)],
      [".cursor/rules", "rule", NAMES.map((n) => `${n}.mdc`)],
      [".claude/commands", "command", NAMES.map((n) => `${n}.md`)],
    ]);
    for (const f of files) ops.push(["file", `${dir}/${f}`, md(f === "SKILL.md" ? dir.split("/").pop() : f.split(".")[0])]);
    const entry = (n) => ({ type: chance(0.8) ? type : pick(["skill", "agent", "rule", "command"]), name: n, plugin: "p", marketplace: "m", origin_ref: "p@m" });
    const names = [...NAMES, "SKILL"];
    const marker = pick([
      JSON.stringify({ schema: "urn:harnesstap:plugin-translation:v1", entries: names.filter(() => chance(0.5)).map(entry) }),
      JSON.stringify({ schema: "urn:harnesstap:plugin-translation:v1", entries: [entry(pick(NAMES)), { ...entry(pick(NAMES)), plugin: 3 }] }),
      JSON.stringify({ schema: "other", entries: NAMES.map(entry) }),
      '{"schema":"urn:harnesstap:plugin-translation:v1","entries":[{"type":"skill","name":"alpha"}]}',
      '{"schema":"urn:harnesstap:plugin-translation:v1","entries":{}}',
      "broken",
      null,
    ]);
    ops.push(marker === null ? ["dir", `${dir}/.harnesstap`] : ["file", `${dir}/.harnesstap`, marker]);
  }
  if (chance(0.15)) ops.push(["file", pick(MANIFESTS), "{}"]);
  if (chance(0.05)) ops.push(["link", pick([".claude/skills/linked", ".agents/skills/linked"]), "/tmp/ht-scanner-nowhere"]);
  if (chance(0.04)) ops.push(["file", ".agents/AGENTS.md", "secret\n"], ["chmod", ".agents/AGENTS.md"]);
  // goose's scanGlobal throws on an unreadable plugins folder, which scanHomeDefaults skips
  if (chance(0.08)) ops.push(["dir", ".agents/plugins/x"], ["chmod", ".agents/plugins"]);
  // an unreadable file or folder the tree already holds (restored before the tree is removed)
  if (chance(0.12) && ops.length) ops.push(["chmod", pick(ops)[1]]);
  return ops;
}

function pins() {
  if (!chance(0.25)) return [];
  return Array.from({ length: 1 + int(3) }, () => {
    const name = pick(NAMES);
    return [pick([`.claude/skills/${name}/SKILL.md`, `.claude/skills/${name}`, `.agents/skills/${name}/SKILL.md`, `.claude/agents/${name}.md`, `.codex/skills/${name}`]), pick(["skill", "agent"]), name];
  });
}

function restore(ops) {
  for (const op of ops) if (op[0] === "chmod") chmodSync(`${ROOT}/${op[1]}`, 0o755);
}

function build(ops) {
  rmSync(ROOT, { recursive: true, force: true });
  mkdirSync(ROOT, { recursive: true });
  return ops.filter((op) => {
    const full = `${ROOT}/${op[1]}`;
    try {
      if (op[0] === "dir") mkdirSync(full, { recursive: true });
      else if (op[0] === "file") {
        mkdirSync(dirname(full), { recursive: true });
        writeFileSync(full, op[2]);
      } else if (op[0] === "link") {
        mkdirSync(dirname(full), { recursive: true });
        symlinkSync(op[2], full);
      } else if (op[0] === "chmod") chmodSync(full, 0o000);
      return true;
    } catch {
      return false;
    }
  });
}

function seedPins(rows) {
  const db = getDb();
  db.exec("DELETE FROM plugin_pin_materializations");
  rows.forEach(([rel, type, name], i) => {
    db.prepare(`INSERT OR IGNORE INTO plugin_pin_materializations (id, scope, root_path, relative_path, origin_ref, resource_type, resource_name, plugin_pin_resource_id, created_at, updated_at)
      VALUES (?, 'project', ?, ?, 'p@m', ?, ?, NULL, 'x', 'x')`).run(`pin${i}`, ROOT, rel, type, name);
  });
}

const SOURCES = ["AGENTS.md", ".claude/skills/alpha/SKILL.md", ".claude/agents/beta.md", "a/b/c.md", "/abs/x.md", ".agents/skills/alpha/SKILL.md", ".codex/config.toml", ".cursor"];
const scenarios = [];
for (let s = 0; s < 360; s++) {
  const planned = tree();
  // a .harnesstapignore that is a folder (readFileSync throws EISDIR), outside the random stream
  if (s % 45 === 7) planned.push(["dir", ".harnesstapignore"]);
  const ops = build(planned);
  const rows = pins();
  seedPins(rows);
  const calls = [];
  const call = async (fn, args, run) => calls.push({ fn, args, ...(await capture(run)) });
  await call("detectHomePlatforms", [], () => scanner.detectHomePlatforms(ROOT));
  await call("scanProject", [], () => scanner.scanProject(ROOT));
  const pid = pick(ids);
  await call("scanProject", [pid], () => scanner.scanProject(ROOT, pid));
  await call("scanHomeDefaults", [], () => scanner.scanHomeDefaults(undefined, ROOT));
  const hid = pick(ids);
  await call("scanHomeDefaults", [hid], () => scanner.scanHomeDefaults(hid, ROOT));
  await call("hasSharedProjectInstructionFiles", [], () => scanner.hasSharedProjectInstructionFiles(ROOT));
  await call("hasSharedProjectResourceFiles", [], () => scanner.hasSharedProjectResourceFiles(ROOT));
  await call("hasPluginSourceLayout", [], () => scanner.hasPluginSourceLayout(ROOT));
  await call("isPluginSourcePath", [""], () => scanner.isPluginSourcePath(ROOT));
  await call("isPluginSourcePath", ["sub/marketplace.json"], () => scanner.isPluginSourcePath(`${ROOT}/sub/marketplace.json`));
  await call("ignores", [SOURCES], () => {
    const ignore = loadScanIgnore(ROOT);
    return SOURCES.map((source) => ignore.ignores(source));
  });
  restore(ops);
  scenarios.push({ tree: ops, pins: rows, calls });
}
rmSync(ROOT, { recursive: true, force: true });
closeDb();

// dropHarnessSkillsDuplicatingPluginSource on synthetic results.
const dedup = [];
for (let i = 0; i < 300; i++) {
  const res = () => ({ type: pick(["skill", "agent", "skill"]), name: pick(NAMES), source: pick(["skills/a/SKILL.md", "./skills/a/SKILL.md", "skills/b/SKILL.md", "./x.md", "x.md"]) });
  const harness = Array.from({ length: int(3) }, () => ({ platformId: pick(ids), resources: Array.from({ length: int(4) }, res) }));
  const plugin = Array.from({ length: int(3) }, () => ({ resources: Array.from({ length: int(3) }, res) }));
  dedup.push({ harness, plugin, ...(await capture(() => dropHarnessSkillsDuplicatingPluginSource(harness, plugin))) });
}

writeFileSync(new URL("./fixtures/scanner.json", import.meta.url), `${JSON.stringify({ root: ROOT, db: DB, scenarios, dedup })}\n`);
const n = scenarios.reduce((a, s) => a + s.calls.length, 0);
const errors = scenarios.reduce((a, s) => a + s.calls.filter((c) => c.error).length, 0);
console.log(`${scenarios.length} trees, ${n} calls (${errors} errors), ${dedup.length} dedup cases`);
