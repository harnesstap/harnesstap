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
import { existsSync, mkdirSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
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
      if (statSync(full).isDirectory()) {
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
    else {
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
const befores = {};
const results = new Array(cases.length);
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { tree, state, args, color } = cases[i];
    const def = states[state];
    const home = join(BASE, String(i));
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
    writeFiles(home, def.add);
    for (const path of def.rm ?? []) rmSync(join(home, path), { recursive: true, force: true });
    const before = snapshot(home, normHome);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args, color);
    const after = snapshot(home, normAll);
    const changed = JSON.stringify(after) === unchanged ? null : after;
    const output = { stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (coloredOnly) {
      befores[`${tree}/${state}`] ??= before;
      results[i] = { state: `${tree}/${state}`, args, env: color, ...output, ...(changed ? { after: changed } : {}) };
    } else {
      results[i] = { state: `${tree}/${state}`, args, before, ...output, after: changed };
    }
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
if (coloredOnly) {
  if (!results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
  writeFileSync(join(here, "fixtures", "status-colored-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
  console.log(`${results.length} runs in status-colored-runs.json`);
} else {
  writeFileSync(join(here, "fixtures", "status-runs.json"), `${JSON.stringify(results, null, 1)}\n`);
  console.log(`${results.length} status runs`);
}
