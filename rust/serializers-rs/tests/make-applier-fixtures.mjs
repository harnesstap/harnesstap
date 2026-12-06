// Records generateFiles (src/services/applier.ts) for tests/applier_fixtures.rs: random resources
// (some saved in the library, some plugin linked, some only passed in) applied to random sets
// of harnesses, project and global, over live trees that already hold skills (unmanaged,
// previously written, linked out of the tree, in a link loop), shared instruction files (one of
// them not UTF-8), host configs (some broken) and unicode names, with materialization rows,
// managed entry records, preexisting paths and settings (native agent plugins on or off) in
// the database, and each option generateFiles reads (resolved environments included). Each scenario also records
// pinSkillEmitsToExistingLivePaths alone on made-up results; the pure shared-emit-paths helpers
// are recorded on their own at the end.
// Each scenario runs against a fresh database and tree; the test rebuilds both from what is
// recorded here (the rows are dumped after seeding).
// Record on Linux, under Node, as a user who is not root (readdirSync must sort as libuv does,
// and Linux CI's file system is case-sensitive). From the main checkout (node_modules there,
// linked as ./node_modules here), with SHELL unset:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-applier-fixtures.mjs
// better-sqlite3 stands on node:sqlite here, so its native build is not needed.
import { mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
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

const HOME = "/tmp/ht-applier-fixture";
const DB_HOME = `${HOME}/.harnesstap`;
const PROJECT = `${HOME}/proj`;
const OUTSIDE = "/tmp/ht-applier-outside";
const SRC = "/tmp/ht-applier-src";
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = DB_HOME;
delete process.env.DSH_HOME;

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { createResource } = await import("../../../src/models/resource.ts");
const { createPlugin, addResourceToPlugin } = await import("../../../src/models/plugin-model.ts");
const { recordResourceMaterialization, setManagedEntriesAt } = await import("../../../src/models/resource-materialization.ts");
const { recordPreexistingPath } = await import("../../../src/models/preexisting-path.ts");
const { getPlatformIds } = await import("../../../src/platforms/registry.ts");
const { generateFiles } = await import("../../../src/services/applier.ts");
const shared = await import("../../../src/services/shared-emit-paths.ts");

let seed = 0x0a991e5;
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

const SKILLS = ["review", "deploy", "é-skill", "日本"];
const T = "2026-01-01T00:00:00.000Z";

const KINDS = [
  () => ({ type: "instruction", name: pick(["main", "AGENTS"]), content: pick(["# Do this\n", "Second\n", "", "# Do this\n\nMore\n"]), source: pick(["", "AGENTS.md", "CLAUDE.md"]) }),
  () => ({ type: "rule", name: pick(["style", "tests", "é"]), content: pick(["Use tabs.", "---\nglobs: ['*.ts']\n---\nTyped"]), metadata: pick([{ globs: ["*.ts"], always_apply: false }, { globs: [], always_apply: true }, { globs: ["src/**", "*.md"], always_apply: false }]) }),
  () => {
    const name = pick(SKILLS);
    return {
      type: "skill",
      name,
      content: pick([`---\nname: ${name}\ndescription: S\n---\nSkill body\n`, "Plain skill\n"]),
      metadata: pick([{}, { files: { "scripts/run.sh": "echo hi\n" } }, { imported_from: { plugin_name: pick(["demo", " demo ", ""]) } }]),
      source: pick(["", `.claude/skills/${name}/SKILL.md`, `.agents/skills/${name}/SKILL.md`, `skills/${name}`]),
      origin_kind: pick(["manual", "local_snapshot", "marketplace_link", "marketplace_link"]),
      origin_ref: pick(["", "", PROJECT, SRC, SRC, "demo@mkt", "other@mkt", "review@local"]),
    };
  },
  () => ({ type: "agent", name: pick(["helper", "planner"]), content: pick(["You help.", "---\nname: x\n---\nLive doc"]), metadata: pick([{}, { model: "sonnet", tools: ["Read"] }]), origin_kind: pick(["manual", "marketplace_link"]), origin_ref: pick(["", "demo@mkt", PROJECT, SRC]) }),
  () => ({ type: "command", name: pick(["deploy", "review", "ship", "日本"]), content: pick(["Run it.", "---\ndescription: D\n---\nB"]) }),
  () => ({ type: "hook", name: pick(["lint", "fmt check", "root"]), metadata: pick([
    { event: "PostToolUse", script: "npm run lint", matcher: "*", timeout: 30 },
    { event: "Stop", script: "done" },
    { event: "PreToolUse", script: "${CLAUDE_PLUGIN_ROOT}/x.sh", matcher: "Bash" },
    { event: "Stop", script: "x", requires_plugin_root: true },
    { event: "Stop", hook_entry: { command: "${CLAUDE_PLUGIN_ROOT}/y" } },
  ]) }),
  () => ({ type: "mcp_server", name: pick(["one", "docs", "10", "srv-é"]), metadata: pick([
    { transport: "stdio", command: "npx", args: ["-y", "pkg"] },
    { transport: "stdio", command: "uvx", args: ["srv"], env: { K: "v" }, cwd: "./work" },
    { transport: "http", url: "https://mcp.example", http_transport: "sse" },
    { transport: "sse", url: "https://sse.example", connection_type: "sse" },
    { transport: "stdio", command: "./bin/windows/run.cmd" },
    { transport: "stdio", command: "./bin/posix/run.sh" },
    { transport: "stdio", command: "x", cwd: 0 },
    { transport: "stdio", command: "x", cwd: "" },
    { transport: "stdio", command: "x", cwd: 1 },
  ]), origin_kind: pick(["manual", "marketplace_link"]), origin_ref: pick(["", "", "demo@mkt"]) }),
  () => ({ type: "permission", name: pick(["p1", "p2"]), metadata: pick([{ action: "allow", pattern: "Bash(ls)" }, { action: "deny", pattern: "Write" }]) }),
  () => ({ type: "env_var", name: "e1", metadata: { key: "HT", value: "1" } }),
  () => ({ type: "plugin", name: pick(["demo", "review"]), metadata: pick([{ source_kind: "marketplace" }, { source_kind: "local" }, { source_kind: "catalog" }, {}]), origin_ref: pick(["demo@mkt", "", "review@local"]) }),
];

// What the original throws on (null metadata read, a command that is not a string): rare.
const RARE = [
  () => ({ type: pick(["hook", "mcp_server"]), name: "nul", metadata: null }),
  () => ({ type: "mcp_server", name: "num", metadata: { transport: "stdio", command: 7 } }),
];

let n = 0;
function loose(fields) {
  const r = {
    id: `r${n++}`,
    type: fields.type,
    name: fields.name,
    description: pick(["", "Does a thing"]),
    content: fields.content ?? "",
    metadata: fields.metadata === undefined ? {} : fields.metadata,
    source: fields.source ?? "",
    namespace: pick(["", "", "acme"]),
    origin_kind: fields.origin_kind ?? "manual",
    origin_ref: fields.origin_ref ?? "",
    content_hash: "",
    content_blob_ref: "",
    created_at: T,
    updated_at: T,
  };
  if (chance(0.15)) r.harness_scope = pick([{ kind: "all" }, { kind: "subset", harnesses: ["claude-code", "codex"] }, { kind: "subset", harnesses: ["cursor"] }]);
  return r;
}

function saved(fields) {
  try {
    return createResource({
      type: fields.type,
      name: fields.name,
      namespace: pick(["", "acme"]),
      description: "",
      content: fields.content ?? "",
      metadata: fields.metadata === undefined ? {} : fields.metadata,
      source: fields.source ?? "",
      origin_kind: fields.origin_kind ?? "manual",
      origin_ref: fields.origin_ref ?? "",
    });
  } catch {
    return loose(fields);
  }
}

function live(root) {
  const ops = [];
  for (const name of SKILLS) {
    if (chance(0.15)) ops.push(["file", `.agents/skills/${name}/SKILL.md`, `---\nname: ${name}\n---\nLive ${name}\n`]);
    if (chance(0.15)) ops.push(["file", `.claude/skills/${name}/SKILL.md`, `Live claude ${name}\n`]);
    if (chance(0.05)) ops.push(["link", `.claude/skills/${name}`, OUTSIDE]);
    if (chance(0.03)) ops.push(["link", `.agents/skills/${name}`, `${root}/.agents/skills/${name}`]);
  }
  for (const name of SKILLS) {
    if (chance(0.1)) ops.push(["file", `.claude/skills/${name}/scripts/run.sh`, "echo live\n"]);
    for (const dir of [".gemini/skills", ".copilot/skills", ".cursor/skills", ".github/skills"]) {
      if (chance(0.08)) ops.push(["file", `${dir}/${name}/SKILL.md`, `Live ${dir} ${name}\n`]);
    }
  }
  if (chance(0.3)) ops.push(["file", "AGENTS.md", pick(["Live agents\n", "# Do this\n"])]);
  if (chance(0.05)) ops.push(["bytes", "AGENTS.md", [0xff, 0xfe, 0x41, 0x0a]]);
  if (chance(0.2)) ops.push(["file", "CLAUDE.md", "Live claude\n"]);
  if (chance(0.2)) ops.push(["file", ".mcp.json", pick(['{"mcpServers":{"mine":{"command":"x"}}}', "{}", "not json"])]);
  if (chance(0.2)) ops.push(["file", ".claude/settings.json", pick(['{"permissions":{"allow":["Read"]}}', '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"keep"}]}]}}', "{"])]);
  if (chance(0.1)) ops.push(["file", ".codex/config.toml", pick(['[mcp_servers.mine]\ncommand = "x"\n', 'model = "o3"\n', "= broken"])]);
  if (chance(0.1)) ops.push(["file", ".cursor/mcp.json", '{"mcpServers":{}}']);
  if (chance(0.1)) ops.push(["file", "opencode.json", '{"mcp":{}}']);
  if (chance(0.1)) ops.push(["file", ".claude.json", '{"mcpServers":{"mine":{"command":"y"}}}']);
  return ops;
}

function build(root, ops) {
  const kept = [];
  for (const op of ops) {
    const full = `${root}/${op[1]}`;
    try {
      mkdirSync(dirname(full), { recursive: true });
      if (op[0] === "file") writeFileSync(full, op[2]);
      else if (op[0] === "bytes") writeFileSync(full, Buffer.from(op[2]));
      else symlinkSync(op[2], full);
      kept.push(op);
    } catch {
      // a file where a folder is planned (or the other way): left out of the tree
    }
  }
  return kept;
}

// A scan origin holding skill trees with companion files (read through `skillSourceRoot`).
function sourceTree() {
  const ops = [];
  for (const name of SKILLS) {
    if (!chance(0.5)) continue;
    const dir = pick([`.claude/skills/${name}`, `.agents/skills/${name}`, `skills/${name}`]);
    ops.push(["file", `${dir}/SKILL.md`, `---\nname: ${name}\n---\nSource ${name}\n`]);
    ops.push(["file", `${dir}/scripts/run.sh`, `echo ${name}\n`]);
    if (chance(0.3)) ops.push(["bytes", `${dir}/assets/logo.bin`, [0x89, 0x50, 0xff, 0x00]]);
  }
  return ops;
}

const PIN_DIRS = [".claude/skills/", ".agents/skills/", ".cursor/skills/", ".github/skills/", ".codex/skills/", ".gemini/skills/", ".copilot/skills/", "skills/"];
function pinResults(platforms) {
  return platforms.map((platformId) => {
    const files = [];
    for (const name of SKILLS) {
      if (!chance(0.4)) continue;
      const dir = pick(PIN_DIRS);
      files.push({ path: `${dir}${name}/SKILL.md`, content: `${platformId} ${name}\n` });
      if (chance(0.4)) files.push({ path: `${dir}${name}/scripts/run.sh`, content: `run ${platformId}\n`, mode: 493 });
      if (chance(0.15)) files.push({ path: `${pick(PIN_DIRS)}${name}/SKILL.md`, content: `again ${platformId}\n` });
    }
    if (chance(0.3)) files.push({ path: "AGENTS.md", content: `${platformId} agents\n` });
    if (chance(0.1)) files.push({ path: `.claude/plugins/x/skills/${pick(SKILLS)}/SKILL.md`, content: "plugin\n" });
    return { platformId, files };
  });
}

function dump() {
  const db = getDb();
  const out = {};
  for (const name of ["resources", "plugins", "plugin_resources", "resource_materializations", "preexisting_paths"]) {
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length > 0) out[name] = JSON.parse(JSON.stringify(rows));
  }
  return out;
}

const DEDICATED = ["claude-code", "cursor", "codex", "goose", "opencode", "github-copilot", "copilot-cli", "gemini-cli", "grok-build", "deepseek-harness", "muse-code", "minimax-code"];
const GENERIC = getPlatformIds().filter((id) => !DEDICATED.includes(id));
const COMMON = ["claude-code", "cursor", "codex", "copilot-cli", "opencode", "gemini-cli"];

// Fixed states the random ones rarely reach: two rank-0 skill folders tied with an unmanaged
// copy each, and one skill a previous apply placed in two folders.
const SKILL_MD = (name) => `---\nname: ${name}\n---\nLive\n`;
const FIXED = [
  { target: "global", platforms: ["cursor", "gemini-cli"], tree: [["file", ".cursor/skills/review/SKILL.md", SKILL_MD("review")], ["file", ".gemini/skills/review/SKILL.md", SKILL_MD("review")]], skill: "review" },
  { target: "project", platforms: ["windsurf"], tree: [["file", ".devin/skills/deploy/SKILL.md", SKILL_MD("deploy")], ["file", ".windsurf/skills/deploy/SKILL.md", SKILL_MD("deploy")]], skill: "deploy" },
  { target: "project", platforms: ["claude-code", "codex"], tree: [], skill: "review", placed: [[".claude/skills/review/SKILL.md", "claude-code"], [".agents/skills/review/SKILL.md", "codex"]] },
];

// Resolved environments: array-index keys (enumerated first), a key an env_var resource also
// sets, values that are not strings, an empty one (it still drops the environment resources),
// `vars` missing or null (the original throws), and a null environment (no environment).
const ENVIRONMENTS = [
  { vars: { K: "v" }, secretRefs: {} },
  { vars: { HT: "2", 10: "a", 2: "b", "é": "x" }, secretRefs: { S: { provider: "env", ref: "X" } } },
  { vars: {}, secretRefs: {} },
  { vars: { N: 1, B: true, O: { a: 1 }, Z: null }, secretRefs: {} },
  { vars: { main: "x", review: "y" }, secretRefs: {} },
  { secretRefs: {} },
  { vars: null, secretRefs: {} },
  null,
];

const scenarios = [];
for (let s = 0; s < 360 + FIXED.length; s++) {
  const fx = FIXED[s - 360];
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  rmSync(OUTSIDE, { recursive: true, force: true });
  rmSync(SRC, { recursive: true, force: true });
  mkdirSync(SRC, { recursive: true });
  const srcTree = build(SRC, sourceTree());
  mkdirSync(`${OUTSIDE}`, { recursive: true });
  writeFileSync(`${OUTSIDE}/SKILL.md`, "outside\n");
  mkdirSync(PROJECT, { recursive: true });
  initializeSchema(getDb());
  n = 0;
  const target = fx ? fx.target : chance(0.3) ? "global" : "project";
  const root = target === "global" ? HOME : PROJECT;
  const tree = build(root, fx ? fx.tree : live(root));
  const settings = chance(0.15) ? { harnessSync: { nativeAgentPlugins: chance(0.7) } } : undefined;
  if (settings) writeFileSync(`${DB_HOME}/config.json`, JSON.stringify(settings));

  const resources = [];
  if (fx) {
    const skill = saved({ type: "skill", name: fx.skill, content: SKILL_MD(fx.skill) });
    resources.push(skill);
    for (const [path, platform_id] of fx.placed ?? []) {
      recordResourceMaterialization({ resource_id: skill.id, scope: target, root_path: root, platform_id, path, action: "delete-file", ownership_key: `k:${platform_id}`, generated_hash: "h" });
    }
  }
  for (let i = fx ? 0 : int(9); i > 0; i--) {
    const fields = chance(0.02) ? pick(RARE)() : pick(KINDS)();
    resources.push(chance(0.4) ? saved(fields) : loose(fields));
  }
  const ids = resources.filter((r) => !r.id.startsWith("r")).map((r) => r.id);
  if (!fx && ids.length > 0 && chance(0.2)) {
    const plugin = createPlugin({ name: pick(["demo", "p1"]) });
    addResourceToPlugin(plugin.id, pick(ids));
  }
  // rows a previous apply left: placements, managed entries, preexisting paths
  for (const id of ids) {
    if (fx || !chance(0.4)) continue;
    const platform_id = pick(COMMON);
    const path = pick([`.claude/skills/${pick(SKILLS.slice(0, 2))}/SKILL.md`, `.agents/skills/${pick(SKILLS.slice(0, 2))}/SKILL.md`, `.cursor/skills/${pick(SKILLS)}/SKILL.md`, ".mcp.json", ".claude/settings.json", "AGENTS.md"]);
    try {
      recordResourceMaterialization({ resource_id: id, scope: target, root_path: root, platform_id, path, action: "delete-file", ownership_key: `k:${id}`, generated_hash: "h" });
      if (!path.endsWith(".md") && chance(0.6)) setManagedEntriesAt(root, platform_id, path, { "mcpServers.mine": ["abc"], "permissions.allow": ["def"] });
    } catch {
      // a duplicate row
    }
  }
  if (!fx && chance(0.2)) recordPreexistingPath({ root_path: root, path: `.agents/skills/${pick(SKILLS)}/SKILL.md` });

  const platforms = fx ? fx.platforms : chance(0.08)
    ? [pick([...GENERIC, "no-such-harness"])]
    : Array.from({ length: 1 + int(3) }, () => pick(chance(0.8) ? COMMON : DEDICATED));
  const options = { target };
  if (chance(0.3)) options.skillCursorMode = pick(["agents-skills", "agent-requested", "always-on"]);
  if (chance(0.25)) options.skillSourceRoot = pick([PROJECT, OUTSIDE, SRC, SRC]);
  if (chance(0.3)) options.mergeLiveSkillMarkdown = chance(0.5);
  if (chance(0.15)) options.pinSkillEmits = false;
  if (chance(0.15)) options.previousManagedPlacements = [[pick(SKILLS), [pick([".claude/skills/", ".agents/skills/", ".cursor/skills/"])]]];
  // Picked by scenario, not by rand(), so the other draws stay where they were.
  if (chance(0.25)) options.resolvedEnvironment = ENVIRONMENTS[s % ENVIRONMENTS.length];
  if (chance(0.06)) options.claudeConfig = { plugins: ["x@y"] };
  if (chance(0.1)) options.replacesHarnessTapRegistrations = true;

  const call = {
    ...options,
    ...(options.previousManagedPlacements ? { previousManagedPlacements: new Map(options.previousManagedPlacements) } : {}),
  };
  let result;
  try {
    result = { ok: JSON.parse(JSON.stringify(await generateFiles(resources, platforms, root, call))) };
  } catch (error) {
    result = { err: `${error?.name}: ${error?.message}` };
  }
  // pinSkillEmitsToExistingLivePaths alone, on made-up results, against the same tree and rows
  const pinIn = fx
    ? platforms.map((platformId) => ({ platformId, files: [{ path: `.agents/skills/${fx.skill}/SKILL.md`, content: `${platformId}\n` }, { path: `.agents/skills/${fx.skill}/scripts/a.sh`, content: "a\n" }] }))
    : pinResults(platforms);
  const pinPrevious = chance(0.3) ? [[pick(SKILLS), [pick(PIN_DIRS), pick(PIN_DIRS)]]] : null;
  let pin;
  try {
    pin = { ok: JSON.parse(JSON.stringify(shared.pinSkillEmitsToExistingLivePaths(root, pinIn, platforms, target, pinPrevious ? { previousManagedPlacements: new Map(pinPrevious) } : undefined))) };
  } catch (error) {
    pin = { err: `${error?.name}: ${error?.message}` };
  }
  scenarios.push({ name: `s${s}`, target, root, tree, srcTree, settings: settings ?? null, rows: dump(), resources, platforms, options, result, pin: { results: pinIn, previous: pinPrevious, out: pin } });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
rmSync(OUTSIDE, { recursive: true, force: true });
rmSync(SRC, { recursive: true, force: true });

// The pure helpers, on their own.
const ALL_IDS = [...getPlatformIds(), "no-such-harness"];
const DIRS = ["", "/", "~/", ".agents/skills", ".agents/skills/", "~/.agents/skills//", ".claude\\skills", "./.claude/skills/", ".cursor/skills/", "skills"];
const PATHS = [".claude/skills/a/SKILL.md", "x/skills/a/skills/b/c", "skills/a/SKILL.md", "a/plugins/b/skills/c/d", "plugins/skills/a/b", ".agents\\skills\\é\\SKILL.md", "x/skills//b", "x/skills/a/", "x/skills/a\nb/c", "x\ny/skills/a/b", "x/skills/a/b\nc"];
function mergeInput() {
  const MERGE_IDS = ["cursor", "windsurf", "goose", "codex", "claude-code", "github-copilot", "gemini-cli"];
  const ids = Array.from({ length: 1 + int(4) }, () => pick(chance(0.7) ? MERGE_IDS : ALL_IDS));
  const texts = ["A\n", "A\n\n", "B\n", "A\nB\n", "", "Shared"];
  return ids.map((platformId) => {
    const files = [];
    for (const path of ["AGENTS.md", "./AGENTS.md", "CLAUDE.md", ".github/copilot-instructions.md", "GEMINI.md", ".goosehints", ".cursorrules", ".windsurfrules", ".config/goose/.goosehints", "AGENTS.MD", ".\\AGENTS.md"]) {
      if (!chance(0.35)) continue;
      files.push(chance(0.1) ? { path, content: "QUFB", encoding: "base64" } : { path, content: pick(texts) });
    }
    return { platformId, files };
  });
}
const units = {
  consume: ALL_IDS.flatMap((id) => ["project", "global"].map((target) => [id, target, shared.skillConsumeDirs(id, target)])),
  rank: DIRS.map((d) => [d, shared.sharedSkillDirRank(d)]),
  normalize: DIRS.map((d) => [d, shared.normalizeSkillDir(d) ?? null]),
  parse: PATHS.map((p) => [p, shared.parseSkillEmitPath(p) ?? null]),
  merge: Array.from({ length: 300 }, () => {
    const input = mergeInput();
    return [input, JSON.parse(JSON.stringify(shared.mergeSharedInstructionEmits(input)))];
  }),
};
writeFileSync(new URL("./fixtures/applier.json", import.meta.url), `${JSON.stringify({ home: HOME, outside: OUTSIDE, src: SRC, scenarios, units })}\n`);
console.log(
  `${scenarios.length} scenarios, ${scenarios.filter((s) => s.result.err).length} errors,`,
  `${scenarios.reduce((a, s) => a + (s.result.ok ?? []).reduce((b, r) => b + r.files.length, 0), 0)} files`,
);
