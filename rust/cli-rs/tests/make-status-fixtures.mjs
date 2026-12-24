// Records `ht status` (dist/bin.js, built with HT_RELEASE=1) for tests/fixtures.rs
// (`status_runs_match_the_original`), in the format of scan-runs.json: each case gets its own
// HOME under a fixed folder, writes the tree's files, runs the state's setup argv, then `sql` on
// the database and the `post` files, then the argv from HOME/proj. It records the files under
// HOME and every database row before the argv (paths as $HOME), stdout and stderr (ULIDs as
// <id>, times as <ts>), and what HOME holds after it, or `null` when that did not change.
// Writes tests/fixtures/status-runs.json.
// Record on Linux, as a user who is not root (readdirSync sorts as libuv does, and CI's file
// system is case-sensitive), through rust/run-sandboxed.sh, with better-sqlite3 built for
// Linux and loaded in place of the macOS one:
//   NODE_OPTIONS="--require <redirect.cjs>" node rust/cli-rs/tests/make-status-fixtures.mjs
import { execFile } from "node:child_process";
import { cpSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");

const skill = (name, extra = "") => `---\nname: ${name}\ndescription: Skill ${name}${extra}\n---\nUse ${name}.\n`;
const agent = (name) => `---\nname: ${name}\ndescription: Agent ${name}\n---\nYou are ${name}.\n`;
const command = (name) => `---\ndescription: Command ${name}\n---\nRun ${name}.\n`;
const pluginJson = (name, extra = {}) => `${JSON.stringify({ name, version: "1.0.0", description: `Plugin ${name}`, ...extra }, null, 2)}\n`;

const trees = {
  empty: {},
  claude: {
    "proj/CLAUDE.md": "# Project\n\nBe brief.\n",
    "proj/.claude/skills/review/SKILL.md": skill("review"),
    "proj/.claude/agents/helper.md": agent("helper"),
    "proj/.claude/commands/ship.md": command("ship"),
    "proj/.mcp.json": '{"mcpServers":{"files":{"command":"npx","args":["-y","files-server"]}}}\n',
  },
  multi: {
    "proj/AGENTS.md": "Shared rules.\n",
    "proj/.agents/skills/lint/SKILL.md": skill("lint"),
    "proj/.cursor/rules/style.mdc": "---\ndescription: Style\nalwaysApply: true\n---\nUse tabs.\n",
    "proj/.claude/skills/lint/SKILL.md": skill("lint"),
  },
  unicode: {
    "proj/.claude/skills/caf\u00e9/SKILL.md": skill("caf\u00e9", " \u2014 \u00e9t\u00e9"),
    "proj/AGENTS.md": "R\u00e8gles \u{1f680}\n",
  },
  plugin: {
    "proj/.claude-plugin/plugin.json": pluginJson("demo"),
    "proj/skills/greet/SKILL.md": skill("greet"),
    "proj/commands/hello.md": command("hello"),
  },
  brokenPlugin: {
    "proj/.claude-plugin/plugin.json": "{ not json\n",
    "proj/skills/x/SKILL.md": skill("x"),
  },
  // A lone surrogate escape: JSON.parse reads it, the port holds the plugin scan.
  heldPlugin: {
    "proj/.claude-plugin/plugin.json": '{"name":"odd","version":"1.0.0","description":"bad \\ud800"}\n',
    "proj/skills/s/SKILL.md": skill("s"),
  },
  merged: {
    "proj/.claude/skills/review/SKILL.md": skill("review"),
    "proj/.claude-plugin/plugin.json": pluginJson("both", { skills: "./.claude/skills/" }),
    "proj/agents/pal.md": agent("pal"),
  },
  origin: {
    "proj/.git/HEAD": "ref: refs/heads/main\n",
    "proj/.git/objects/": true,
    "proj/.git/refs/heads/": true,
    "proj/.git/config": "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[remote \"origin\"]\n\turl = https://example.invalid/team/repo.git\n",
    "proj/CLAUDE.md": "Hi.\n",
  },
  lock: {
    "proj/CLAUDE.md": "Hi.\n",
    "proj/apm.lock.yaml": "lockfile_version: \"1\"\nroot: demo\nplugins: []\n",
  },
};

// Library states: none, an empty database, an import without a project (`scan --format json`
// does not link one), that import gone stale (an edit, a deletion), a linked project, a
// pending upstream update, an active profile or environment.
const states = {
  fresh: {},
  db: { setup: [["resource", "list"]] },
  imported: { setup: [["scan", "--format", "json"]] },
  edited: { setup: [["scan", "--format", "json"]], post: {
    "proj/.claude/skills/review/SKILL.md": skill("review", " v2"),
    "proj/.agents/skills/lint/SKILL.md": skill("lint", " v2"),
    "proj/AGENTS.md": "R\u00e8gles v2\n",
  }, add: { "proj/.claude/skills/extra/SKILL.md": skill("extra") } },
  removed: { setup: [["scan", "--format", "json"]], rm: ["proj/.claude/agents/helper.md", "proj/CLAUDE.md", "proj/.cursor"] },
  tracked: { setup: [["scan"]] },
  upstream: { setup: [["resource", "list"]], sql: "INSERT INTO upstream_checks (plugin_name, ref, local_version, latest_in_range, latest_major, status, checked_at, dismissed_version, message) VALUES ('demo', 'demo@^1.0.0', '1.0.0', '1.1.0', '1.1.0', 'update', '2026-01-01T00:00:00.000Z', '', '');" },
  profile: { add: { ".harnesstap/active-profile.json": '{\n  "name": "work"\n}\n' } },
  environment: { add: { ".harnesstap/active-environment.json": '{\n  "name": "dev"\n}\n' } },
};

const argvs = [
  ["status"], ["status", "--format", "json"], ["status", "--check"], ["status", "--check", "--format", "json"],
  ["status", "."], ["status", "missing"], ["status", "--check", "missing"], ["status", "~/proj"],
  ["status", "--format", "xml"], ["status", ".."], ["status", "", "--format", "json"],
];

// Every argv on a fresh library; the main ones on the other states.
const cases = [];
for (const tree of Object.keys(trees)) {
  for (const args of argvs) cases.push({ tree, state: "fresh", args });
  for (const state of Object.keys(states).filter((s) => s !== "fresh")) {
    for (const args of [["status"], ["status", "--format", "json"], ["status", "--check"]]) cases.push({ tree, state, args });
  }
}

const BASE = "/tmp/ht-cli-status";
function normHome(text, home) {
  for (const from of [realpathSync(home), home]) text = text.split(from).join("$HOME");
  return text;
}
const normAll = (text, home) => normHome(text, home)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>");
function snapshot(home, norm) {
  const files = {};
  const walk = (dir, rel) => {
    for (const name of readdirSync(dir).sort()) {
      const full = join(dir, name);
      const r = `${rel}${name}`;
      if (lstatSync(full).isSymbolicLink()) files[r] = { $link: readlinkSync(full) };
      else if (statSync(full).isDirectory()) {
        files[`${r}/`] = true;
        walk(full, `${r}/`);
      } else {
        files[r] = /\.db(-wal|-shm|-journal)?$/.test(name) ? "<db>" : readFileSync(full, "utf8");
      }
    }
  };
  walk(home, "");
  const tables = {};
  const dbPath = join(home, ".harnesstap", "harnesstap.db");
  if (existsSync(dbPath)) {
    const db = new DatabaseSync(dbPath);
    const names = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all();
    for (const { name } of names) {
      const rows = db.prepare(`SELECT * FROM "${name}"`).all().map((row) =>
        Object.fromEntries(Object.entries(row).map(([k, v]) => [k, v instanceof Uint8Array ? { $blob: Buffer.from(v).toString("hex") } : v])));
      if (rows.length) tables[name] = rows;
    }
    db.close();
  }
  return JSON.parse(norm(JSON.stringify({ files, tables }), home));
}
function writeFiles(home, files = {}) {
  for (const [path, content] of Object.entries(files)) {
    const full = join(home, path);
    if (content === true) mkdirSync(full, { recursive: true });
    else if (content.$link !== undefined) {
      mkdirSync(resolve(full, ".."), { recursive: true });
      symlinkSync(content.$link, full);
    } else {
      mkdirSync(resolve(full, ".."), { recursive: true });
      writeFileSync(full, content);
    }
  }
}
// run-sandboxed.sh sets NO_COLOR and FORCE_COLOR, so the colored runs' values go through `env`
// (null unsets).
async function sandboxed(home, args, color = {}) {
  const envArgs = Object.entries(color).flatMap(([k, v]) => (v === null ? ["-u", k] : [`${k}=${v}`]));
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...envArgs, "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
    });
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}

// `--colored-only` (tests/fixtures/status-colored-runs.json): the human `status` and
// `status --check` runs above, under the color settings chalk and the `preAction` hook read
// (stdout is no terminal), with each state's files and rows once, like plugin-colored-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-status-fixtures.mjs --colored-only'
const coloredOnly = process.argv.includes("--colored-only");
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const human = cases.splice(0, cases.length).filter((c) => !c.args.includes("--format") && c.args.length <= 2 && [undefined, "--check"].includes(c.args[1]));
  for (const { tree, state, args } of human) {
    for (const [color, before = [], after = []] of settings) cases.push({ tree, state, args: [...before, ...args, ...after], color });
  }
}
// `--tracked-only` (tests/fixtures/status-tracked-runs.json, same format): a project `apply` and
// `profile use` wrote to, then edited files, plugins, lockfiles, pins, environments and upstream
// checks. `applied_at` is set in 2020: the date is then printed as such.
const trackedOnly = process.argv.includes("--tracked-only");
if (trackedOnly) {
  const base = [
    ["scan"], ["plugin", "create", "one"], ["plugin", "create", "two"],
    ["plugin", "edit", "one", "--add", "skill:review"], ["plugin", "edit", "two", "--add", "agent:helper"],
    ["profile", "create", "work"], ["profile", "create", "bare"], ["plugin", "edit", "work", "--add", "skill:review"],
    ["environment", "create", "dev", "--blank"], ["environment", "edit", "dev", "--var", "A=b", "--var", "B=c"],
  ];
  const applied = [...base, ["apply", "one", "--harness", "claude-code"]];
  // The first apply saves no snapshot to compare with; the second does.
  const again = [...applied, ["apply", "two", "--harness", "claude-code,cursor"]];
  const dated = "UPDATE project_plugins SET applied_at = '2020-01-02T03:04:05.000Z';";
  const check = (name, status, range, major, dismissed = "") =>
    `INSERT INTO upstream_checks (plugin_name, ref, local_version, latest_in_range, latest_major, status, checked_at, dismissed_version, message) VALUES ('${name}', '${name}@^1.0.0', '1.0.0', '${range}', '${major}', '${status}', '2026-01-01T00:00:00.000Z', '${dismissed}', '');`;
  const profile = (name) => ({ ".harnesstap/active-profile.json": `${JSON.stringify({ name })}\n` });
  const pin = (metadata) => `${dated} UPDATE resources SET metadata = '${JSON.stringify(metadata)}', namespace = '^1.0.0' WHERE type = 'plugin';`;
  const depends = [...base, ["plugin", "add", "two", "--to", "one"], ["apply", "one", "--harness", "claude-code"]];
  const lock = (text) => ({ "proj/apm.lock.yaml": text });
  for (const key of Object.keys(states)) delete states[key];
  Object.assign(states, {
    scanned: { setup: base },
    applied: { setup: applied, sql: dated },
    twice: { setup: again, sql: dated },
    modified: { setup: again, sql: dated, add: { "proj/.claude/agents/helper.md": "v2\n", "proj/.cursor/agents/helper.md": "v2\n", "proj/.claude/skills/review/SKILL.md": skill("review", " v2") } },
    deleted: { setup: again, sql: dated, rm: ["proj/.claude"] },
    library: { setup: [...again, ["plugin", "edit", "one", "--add", "agent:helper"]], sql: dated },
    gone: { setup: applied, sql: `${dated} DELETE FROM project_plugins; DELETE FROM snapshots;` },
    odd: { setup: again, sql: `${dated} UPDATE snapshots SET state = '{}';` },
    noLock: { setup: applied, sql: dated, rm: ["proj/apm.lock.yaml"] },
    depends: { setup: depends, sql: dated },
    pinSynced: { setup: depends, sql: pin({ resolved_version: "1.0.0", version_constraint: "^1.0.0" }) },
    pinStale: { setup: depends, sql: pin({ resolved_version: "3.0.0", version_constraint: "^1.0.0" }) },
    lockVersions: { setup: depends, sql: dated, add: lock('lockfile_version: "1"\nroot: one\nresource_map_hash: x\nplugins:\n  - name: two\n    version: 0.9.0\n  - name: old\n    version: 1.0.0\n') },
    lockAdded: { setup: depends, sql: dated, add: lock('lockfile_version: "1"\nroot: one\nresource_map_hash: x\nplugins: []\n') },
    lockGone: { setup: base, add: lock('lockfile_version: "1"\nroot: lost\nplugins:\n  - name: two\n    version: 0.9.0\n') },
    lockBad: { setup: base, add: lock("- a\n") },
    lockOld: { setup: base, add: lock('lockfile_version: "9"\n') },
    profileWork: { setup: applied, sql: dated, add: profile("work") },
    profileUsed: { setup: [...applied, ["profile", "use", "work", "--harness", "claude-code"]], sql: dated },
    profileBare: { setup: base, add: profile("bare") },
    profileMissing: { setup: base, add: profile("lost") },
    profilePlugin: { setup: base, add: profile("one") },
    environment: { setup: [...applied, ["environment", "use", "dev"]], sql: `${dated} INSERT INTO environment_secret_refs (environment_id, key, provider, ref) SELECT id, 'TOKEN', 'env', 'HT_TOKEN' FROM environments WHERE name = 'dev';` },
    environmentFile: { setup: applied, sql: dated, add: {
      ".harnesstap/active-environment": "own\n",
      ".harnesstap/environments/own.json": '{"values":{"Z":"1","2":"x","A":"y"},"secret_refs":{"S":{"provider":"env","ref":"S"}}}\n',
    } },
    environmentDefault: { setup: applied, sql: `${dated} UPDATE plugins SET default_environment_id = (SELECT id FROM environments WHERE name = 'dev') WHERE name = 'one';` },
    upstream: { setup: base, sql: check("two", "update", "1.1.0", "1.1.0") },
    upstreamMany: { setup: base, add: profile("work"), sql: [
      check("a", "major", "1.0.0", "2.0.0"), check("b", "update", "1.2.0", "1.2.0"), check("c", "update", "1.3.0", "1.3.0", "1.3.0"),
      check("d", "update", "1.4.0", "1.4.0", "1.3.0"), check("e", "major", "1.0.0", "3.0.0", "3.0.0"), check("f", "major", "1.0.0", "4.0.0", "3.0.0"),
      check("g", "update", "1.1.0", "1.1.0"), check("h", "update", "1.1.0", "1.1.0"), check("i", "current", "1.0.0", "1.0.0"), check("j", "update", "1.9.0", "1.9.0"),
    ].join(" ") },
  });
  trees.origin["proj/.claude/skills/review/SKILL.md"] = trees.claude["proj/.claude/skills/review/SKILL.md"];
  trees.origin["proj/.claude/agents/helper.md"] = trees.claude["proj/.claude/agents/helper.md"];
  cases.length = 0;
  const colored = { NO_COLOR: null, FORCE_COLOR: "3" };
  for (const state of Object.keys(states)) {
    for (const args of [["status"], ["status", "--format", "json"], ["status", "--check"], ["status", "--check", "--format", "json"]]) {
      cases.push({ tree: "claude", state, args, color: {} });
      if (!args.includes("json")) cases.push({ tree: "claude", state, args, color: colored });
      if (["applied", "modified", "environment"].includes(state)) cases.push({ tree: "origin", state, args, color: {} });
    }
  }
}
// `--revert-only` (tests/fixtures/revert-runs.json, same format, `after` included): `history` and
// `revert` on projects and homes with snapshots. `<snapshot>` in an argv is the id of the latest
// one, `<prefix>` its first 12 characters: every run of a state starts from a copy of one home.
const revertOnly = process.argv.includes("--revert-only");
if (revertOnly) {
  const base = [
    ["scan"], ["plugin", "create", "one"], ["plugin", "create", "two"],
    ["plugin", "edit", "one", "--add", "skill:review"], ["plugin", "edit", "two", "--add", "agent:helper"],
    ["profile", "create", "work"], ["profile", "create", "home"],
    ["plugin", "edit", "work", "--add", "skill:review"], ["plugin", "edit", "home", "--add", "agent:helper"],
  ];
  const twice = [...base, ["apply", "one", "--harness", "claude-code"], ["apply", "two", "--harness", "claude-code,cursor"]];
  const used = [...base, ["profile", "use", "work", "--harness", "claude-code"], ["profile", "use", "home", "--harness", "claude-code"]];
  const old = "UPDATE snapshots SET created_at = '2020-01-02T03:04:05.000Z';";
  const label = (text) => `${old} UPDATE snapshots SET label = '${text}';`;
  const backups = (id) => ({ ".harnesstap/cache/host-plugin-view-backups.json": `${JSON.stringify({ backups: { [id]: { home_root: "/x", host_view: "/x/y", files: [], created_at: "" } } })}\n` });
  for (const key of Object.keys(states)) delete states[key];
  Object.assign(states, {
    scanned: { setup: base },
    twice: { setup: twice, sql: old },
    edited: { setup: twice, sql: old, add: { "proj/.cursor/agents/helper.md": "mine\n", "proj/.claude/skills/review/SKILL.md": "mine\n" } },
    deleted: { setup: twice, sql: old, rm: ["proj/.claude", "proj/.cursor"] },
    blocked: { setup: twice, sql: old, rm: ["proj/.claude"], add: { "proj/.claude": "a file\n" } },
    stateless: { setup: twice, sql: `${old} UPDATE snapshots SET state = '{}';` },
    orphan: { setup: twice, sql: `${old} PRAGMA foreign_keys = OFF; DELETE FROM projects;` },
    accents: { setup: twice, sql: label("\u00e9t\u00e9") },
    long: { setup: twice, sql: label("a label that is longer than the fifty columns the table gives it, so it wraps") },
    backups: { setup: twice, sql: old, add: backups("folder-1") },
    global: { setup: used },
    globalEdited: { setup: used, add: { ".claude/agents/helper.md": "mine\n" } },
    globalDeleted: { setup: used, rm: [".claude"] },
  });
  cases.length = 0;
  const colored = { NO_COLOR: null, FORCE_COLOR: "3" };
  const id = "<snapshot>";
  for (const state of Object.keys(states)) {
    for (const args of [["history"], ["history", "--show-id"], ["revert", id], ["revert", id, "--dry-run"]]) {
      cases.push({ tree: "claude", state, args, color: {} }, { tree: "claude", state, args, color: colored });
    }
    const all = ["scanned", "twice", "backups", "global"].includes(state);
    for (const args of [
      ["revert", id, "--format", "json"], ["revert", id, "--force-remove"],
      ...(all ? [
        ["history", "--format", "json"], ["revert"], ["revert", "folder-1"], ["revert", "nosuchsnapshot"], ["revert", "<prefix>"],
        ["revert", id, "--format", "xml"], ["revert", id, "--dry-run", "--format", "json"],
      ] : []),
    ]) cases.push({ tree: "claude", state, args, color: {} });
  }
}
// `--mirror-only` (tests/fixtures/mirror-runs.json, same format as `--revert-only`): `mirror` on
// projects with registered harnesses, whose alias files are missing, linked, copied, edited or
// something else.
const mirrorOnly = process.argv.includes("--mirror-only");
if (mirrorOnly) {
  const both = { ...trees.claude, "proj/.claude/skills/review/notes.md": "Notes.\n" };
  Object.assign(trees, {
    both,
    codex: { ...both, "proj/AGENTS.md": "Codex rules.\n", "proj/.agents/skills/lint/SKILL.md": skill("lint"), "proj/.codex/config.toml": 'model = "x"\n' },
    cursor: { ...both, "proj/.cursor/rules/style.mdc": "---\ndescription: Style\nalwaysApply: true\n---\nUse tabs.\n", "proj/.cursor/skills/lint/SKILL.md": skill("lint") },
    surfaces: {
      ...both, ...trees.plugin, "proj/.opencode/plugins/x.js": "export default {};\n", "proj/opencode.json": "{}\n",
      "proj/pi-extension/index.ts": "export {};\n", "proj/gemini-extension.json": '{"name":"demo","version":"1.0.0"}\n',
      "proj/hooks/statusline.sh": "echo hi\n",
    },
    inner: { ...both, "proj/shared/keep.md": "Keep.\n", "proj/.cursor": { $link: "shared" } },
  });
  const set = (...slugs) => ["harness", "project", "set", "--harnesses", slugs.join(",")];
  const base = [["scan"], set("claude-code", "cursor", "codex")];
  const config = (change) => `UPDATE project_harnesses SET ${change};`;
  for (const key of Object.keys(states)) delete states[key];
  Object.assign(states, {
    set: { setup: base },
    unset: { setup: [["scan"]] },
    alone: { setup: [["scan"], set("claude-code")] },
    many: { setup: [["scan"], set("claude-code", "gemini-cli", "opencode", "windsurf", "github-copilot")] },
    copy: { setup: base, sql: config("materialization_strategy = 'copy'") },
    agentsSkills: { setup: base, sql: config("cursor_skill_mode = 'agents-skills'") },
    alwaysOn: { setup: base, sql: config("cursor_skill_mode = 'always-on'") },
    again: { setup: [...base, ["mirror"]] },
    copiedAgain: { setup: [["scan"], [...set("claude-code", "cursor", "codex"), "--materialization-strategy", "copy"], ["mirror"]] },
    edited: { setup: [...base, ["mirror"]], rm: ["proj/AGENTS.md"], add: { "proj/AGENTS.md": "Mine.\n" } },
    dangling: { setup: base, add: { "proj/AGENTS.md": { $link: "gone.md" } } },
    folder: { setup: base, add: { "proj/AGENTS.md/keep.txt": "Keep.\n" } },
    gone: { setup: base, rm: ["proj/CLAUDE.md", "proj/.claude"] },
  });
  cases.length = 0;
  const colored = { NO_COLOR: null, FORCE_COLOR: "3" };
  const main = [["mirror"], ["mirror", "--dry-run"], ["mirror", "--format", "json"], ["mirror", "--dry-run", "--format", "json"]];
  const from = [["mirror", "--from", "codex"], ["mirror", "--from", "cursor", "--format", "json"], ["mirror", "--reference", "auto"], ["mirror", "--reference", "agents"], ["mirror", "--reference", "plugin", "--format", "json"]];
  const add = (tree, state, list) => {
    for (const args of list) {
      cases.push({ tree, state, args, color: {} });
      if (args.length === 1 || args[1] === "--dry-run" && args.length === 2) cases.push({ tree, state, args, color: colored });
    }
  };
  for (const state of Object.keys(states)) add("both", state, main);
  for (const state of ["set", "copy"]) add("both", state, from);
  // Not `--from` a mirrored harness: Rust does that differently (ADR-027, tested in fixtures.rs).
  add("both", "again", from.filter((args) => !args.includes("--from")));
  for (const tree of ["codex", "cursor", "surfaces"]) add(tree, "set", [...main, ...from]);
  for (const tree of ["unicode", "inner", "origin", "merged"]) add(tree, "set", main);
}
// `--order-only` (tests/fixtures/order-runs.json, same format as `--revert-only`): `migrate
// resolve-order` where two plugins provide `skill:review` and the last snapshot holds either.
const orderOnly = process.argv.includes("--order-only");
if (orderOnly) {
  const base = [
    ["scan"], ["plugin", "create", "dep"], ["plugin", "create", "root"], ["plugin", "edit", "dep", "--add", "command:ship"],
    ["plugin", "edit", "root", "--add", "skill:review"], ["plugin", "edit", "root", "--add", "agent:helper"],
    ["plugin", "edit", "root", "--add", "plugin:dep"],
  ];
  // Only an apply that changes files saves a snapshot, and it holds the plugin then applied.
  const applied = [
    ...base, ["plugin", "create", "two"], ["plugin", "edit", "two", "--add", "agent:helper"],
    ["apply", "two", "--harness", "claude-code"], ["apply", "root", "--harness", "claude-code,cursor"],
  ];
  // `dep` gets its own copy of the two resources of `root`: both are contested.
  const both = `CREATE TEMP TABLE copied AS SELECT * FROM resources WHERE name IN ('review', 'helper');
    UPDATE copied SET id = substr(id, 1, 23) || 'A0T', namespace = 'alt';
    INSERT INTO resources SELECT * FROM copied;
    INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) SELECT (SELECT id FROM plugins WHERE name = 'dep'), id, rowid, 'all' FROM copied;
    DROP TABLE copied;`;
  // The last plugin of the saved list is taken for the root: `dep`, unless only `root` stays.
  const rooted = `${both} UPDATE snapshots SET state = json_remove(state, '$.plugins[1]');`;
  const id = (name, namespace) => `(SELECT id FROM resources WHERE name = '${name}' AND namespace ${namespace === "alt" ? "=" : "<>"} 'alt')`;
  const swap = (name) => `UPDATE snapshots SET state = replace(state, ${id(name, "project")}, ${id(name, "alt")});`;
  const other = "INSERT INTO projects (id, git_origin, name, local_path, created_at) SELECT 'other', 'example.invalid/other', 'other', '/nowhere', '2020-01-01T00:00:00.000Z' FROM projects LIMIT 1;";
  const overrides = (text) => `UPDATE plugins SET overrides = '${text}' WHERE name = 'root';`;
  const alone = "DELETE FROM plugin_resources WHERE plugin_id = (SELECT id FROM plugins WHERE name = 'root');";
  for (const key of Object.keys(states)) delete states[key];
  Object.assign(states, {
    db: { setup: [["resource", "list"]] },
    scanned: { setup: [["scan"]] },
    contested: { setup: base, sql: both },
    contestedTwo: { setup: base, sql: `${both} ${other}` },
    dependencyLast: { setup: applied, sql: both },
    aligned: { setup: applied, sql: rooted },
    swapped: { setup: applied, sql: `${rooted} ${swap("review")}` },
    swappedBoth: { setup: applied, sql: `${rooted} ${swap("review")} ${swap("helper")} ${other}` },
    overridden: { setup: applied, sql: `${rooted} ${swap("review")} ${overrides('{"versions":{"b":"1"},"resources":{"agent:helper":"dep"},"more":1}')}` },
    settled: { setup: applied, sql: `${rooted} ${swap("review")} ${overrides('{"versions":{},"resources":{"skill:review":"dep"}}')}` },
    nullOverrides: { setup: applied, sql: `${rooted} ${swap("review")} ${overrides('{"versions":null}')}` },
    oddOverrides: { setup: applied, sql: `${rooted} ${swap("review")} ${overrides('{"versions":[1]}')}` },
    detached: { setup: applied, sql: `${rooted} ${swap("review")} ${alone}` },
    gone: { setup: applied, sql: `${rooted} PRAGMA foreign_keys = OFF; DELETE FROM plugins WHERE name = 'root';` },
    noDependency: { setup: applied, sql: `${rooted} PRAGMA foreign_keys = OFF; DELETE FROM plugins WHERE name = 'dep'; ${other}` },
    stateless: { setup: applied, sql: `${both} UPDATE snapshots SET state = '{}';` },
    noPlugins: { setup: applied, sql: `${both} UPDATE snapshots SET state = '{"plugins":[],"resources":[]}'; ${other}` },
  });
  cases.length = 0;
  const colored = { NO_COLOR: null, FORCE_COLOR: "3" };
  const command = ["migrate", "resolve-order"];
  for (const state of Object.keys(states)) {
    for (const flags of [[], ["--dry-run"]]) {
      cases.push({ tree: "claude", state, args: [...command, ...flags], color: {} }, { tree: "claude", state, args: [...command, ...flags], color: colored });
      cases.push({ tree: "claude", state, args: [...command, ...flags, "--format", "json"], color: {} });
    }
  }
  cases.push({ tree: "claude", state: "swapped", args: [...command, "--format", "xml"], color: {} });
}
const oneFile = coloredOnly ? "status-colored-runs.json" : trackedOnly ? "status-tracked-runs.json" : revertOnly ? "revert-runs.json" : mirrorOnly ? "mirror-runs.json" : orderOnly ? "order-runs.json" : null;
const befores = {};
const results = new Array(cases.length);
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function prepare(home, tree, def) {
  mkdirSync(join(home, "proj"), { recursive: true });
  writeFiles(home, trees[tree]);
  for (const setup of def.setup ?? []) await sandboxed(home, setup);
  if (def.sql && existsSync(join(home, ".harnesstap", "harnesstap.db"))) {
    const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
    db.exec(def.sql);
    db.close();
  }
  // Edits only to the files the tree has; `add` files always.
  writeFiles(home, Object.fromEntries(Object.entries(def.post ?? {}).filter(([p]) => p in trees[tree])));
  for (const path of def.rm ?? []) rmSync(join(home, path), { recursive: true, force: true });
  writeFiles(home, def.add);
  return snapshot(home, normHome);
}
// `--tracked-only` compares the library's order, which two setups in one millisecond may give
// differently: the runs of a state then share one home (`status` leaves it unchanged).
async function sharedWorker(groups) {
  for (let group = groups.pop(); group; group = groups.pop()) {
    const { tree, state } = cases[group[0]];
    const home = join(BASE, String(group[0]));
    const before = await prepare(home, tree, states[state]);
    befores[`${tree}/${state}`] = before;
    const unchanged = JSON.stringify(snapshot(home, normAll));
    for (const i of group) {
      const { args, color } = cases[i];
      const out = await sandboxed(home, args, color);
      if (JSON.stringify(snapshot(home, normAll)) !== unchanged) throw new Error(`${state} ${args.join(" ")} wrote`);
      results[i] = { state: `${tree}/${state}`, args, env: color, stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    }
    rmSync(home, { recursive: true, force: true });
  }
}
async function copyWorker(groups) {
  for (let group = groups.pop(); group; group = groups.pop()) {
    const { tree, state } = cases[group[0]];
    const home = join(BASE, String(group[0]));
    befores[`${tree}/${state}`] = await prepare(home, tree, states[state]);
    const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
    const latest = (table) => db.prepare(`SELECT id FROM ${table} ORDER BY created_at DESC, rowid DESC`).get()?.id;
    const id = latest("snapshots") ?? latest("global_apply_snapshots") ?? "none-saved-yet";
    db.close();
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const kept = `${home}-kept`;
    cpSync(home, kept, { recursive: true, preserveTimestamps: true, verbatimSymlinks: true });
    for (const i of group) {
      const { color } = cases[i];
      const args = cases[i].args.map((a) => a.replace("<snapshot>", id).replace("<prefix>", id.slice(0, 12)));
      const out = await sandboxed(home, args, color);
      const after = snapshot(home, normAll);
      const changed = JSON.stringify(after) === unchanged ? null : after;
      results[i] = { state: `${tree}/${state}`, args, env: color, stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code, ...(changed ? { after: changed } : {}) };
      rmSync(home, { recursive: true, force: true });
      cpSync(kept, home, { recursive: true, preserveTimestamps: true, verbatimSymlinks: true });
    }
  }
}
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { tree, state, args, color } = cases[i];
    const home = join(BASE, String(i));
    const before = await prepare(home, tree, states[state]);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args, color);
    const after = snapshot(home, normAll);
    const changed = JSON.stringify(after) === unchanged ? null : after;
    const output = { stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (oneFile) {
      // Every run of a state starts from the first one's files and rows.
      befores[`${tree}/${state}`] ??= before;
      results[i] = { state: `${tree}/${state}`, args, env: color, ...output, ...(changed ? { after: changed } : {}) };
    } else {
      results[i] = { state: `${tree}/${state}`, args, before, ...output, after: changed };
    }
    rmSync(home, { recursive: true, force: true });
  }
}
const groups = Object.values(Object.groupBy(cases.keys(), (i) => `${cases[i].tree}/${cases[i].state}`));
await Promise.all(Array.from({ length: 8 }, trackedOnly ? () => sharedWorker(groups) : revertOnly || mirrorOnly || orderOnly ? () => copyWorker(groups) : worker));
rmSync(BASE, { recursive: true, force: true });
if (oneFile) {
  if (!results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
  writeFileSync(join(here, "fixtures", oneFile), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
  console.log(`${results.length} runs in ${oneFile}`);
} else {
  writeFileSync(join(here, "fixtures", "status-runs.json"), `${JSON.stringify(results, null, 1)}\n`);
  console.log(`${results.length} status runs`);
}
