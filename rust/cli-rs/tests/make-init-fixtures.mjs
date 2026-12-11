// Records `ht init` (dist/bin.js, built with HT_RELEASE=1) for tests/fixtures.rs
// (`init_runs_match_the_original`), in the format of status-runs.json: each case gets its own
// HOME under a fixed folder, writes the tree's files (before or after the state's setup argvs),
// then `sql` on the database and the `add` files, then the argv from HOME/proj with SHELL unset.
// It records the files under HOME and every database row before the argv (paths as $HOME),
// stdout and stderr (ULIDs as <id>, times as <ts>), and what HOME holds after it, or `null`
// when that did not change. Writes tests/fixtures/init-runs.json.
// Record on Linux, as a user who is not root (readdirSync sorts as libuv does, and CI's file
// system is case-sensitive), through rust/run-sandboxed.sh, with better-sqlite3 built for
// Linux and loaded in place of the macOS one:
//   NODE_OPTIONS="--require <redirect.cjs>" node rust/cli-rs/tests/make-init-fixtures.mjs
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
const tracked = (dirs) => `${JSON.stringify({ directories: dirs }, null, 2)}\n`;

// HOME trees: harness folders the home scan reads, and custom tracked directories.
const trees = {
  empty: {},
  claude: {
    ".claude/CLAUDE.md": "# Me\n\nBe brief.\n",
    ".claude/skills/review/SKILL.md": skill("review"),
    ".claude/agents/helper.md": agent("helper"),
  },
  multi: {
    "AGENTS.md": "Shared rules.\n",
    ".codex/AGENTS.md": "Codex rules.\n",
    ".agents/skills/lint/SKILL.md": skill("lint"),
    ".cursor/rules/style.mdc": "---\ndescription: Style\nalwaysApply: true\n---\nUse tabs.\n",
    ".claude/skills/lint/SKILL.md": skill("lint"),
    ".gemini/GEMINI.md": "Gemini.\n",
  },
  unicode: {
    ".claude/skills/caf\u00e9/SKILL.md": skill("caf\u00e9", " \u2014 \u00e9t\u00e9"),
    ".claude/CLAUDE.md": "R\u00e8gles \u{1f680}\n",
  },
  broken: {
    ".claude/settings.json": "{ not json\n",
    ".claude/skills/ok/SKILL.md": skill("ok"),
    ".claude/agents/bad.md": "---\nname: [unclosed\n---\nBody.\n",
  },
  custom: {
    "proj/.claude/skills/p/SKILL.md": skill("p"),
    "proj/CLAUDE.md": "Project.\n",
    "proj/.cursor/rules/r.mdc": "---\ndescription: R\n---\nR.\n",
    "other/AGENTS.md": "Other.\n",
    ".harnesstap/resource-tracked-directories.json": tracked(["$HOME/proj", "$HOME/missing", "other", "$HOME", "   ", 7, "$HOME/a-very-long-folder-name-that-will-not-fit-in-the-column"]),
    "a-very-long-folder-name-that-will-not-fit-in-the-column/AGENTS.md": "Long.\n",
  },
  customUnicode: {
    "\u00e9t\u00e9/AGENTS.md": "Summer.\n",
    ".harnesstap/resource-tracked-directories.json": tracked(["$HOME/\u00e9t\u00e9"]),
  },
  customBad: {
    ".harnesstap/resource-tracked-directories.json": "{ nope\n",
    ".claude/skills/s/SKILL.md": skill("s"),
  },
};

// Library states: none, an empty database, an earlier init, a harness preference, another
// profile, the legacy `default` profile, an `empty` active pointer, an existing environment,
// an earlier init whose profile is empty while the tree arrives after it, and the seeding
// branches below.
const states = {
  fresh: {},
  db: { setup: [["resource", "list"]] },
  initialized: { setup: [["init"]] },
  preference: { setup: [["harness", "set", "--harnesses", "codex,cursor"]] },
  otherProfile: { setup: [["init", "--no-default-profile"], ["profile", "create", "work"]] },
  legacy: { setup: [["resource", "list"]], sql: "INSERT INTO plugins (id, name, version, description, tags, created_at, updated_at) VALUES ('01HZZZZZZZZZZZZZZZZZZZZZZZ', 'default', '1.0.0', '', '[\"profile\"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');" },
  emptyPointer: { add: { ".harnesstap/active-profile.json": '{\n  "name": " empty "\n}\n' } },
  environment: { setup: [["resource", "list"]], sql: "INSERT INTO environments (id, name, description, created_at, updated_at) VALUES ('01HYYYYYYYYYYYYYYYYYYYYYYY', 'dev', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');" },
  late: { setup: [["init"]], treeAfter: true },
  // Seeding branches, on the empty and Claude trees only: a profile with material and a new
  // library resource, an active pointer to another name, no pointer after an init, and an
  // `empty` pointer after an init.
  grown: { trees: ["empty", "claude"], setup: [["init"]], add: { ".claude/skills/extra/SKILL.md": skill("extra") } },
  pointer: { trees: ["empty", "claude"], add: { ".harnesstap/active-profile.json": '{\n  "name": "work"\n}\n' } },
  noPointer: { trees: ["empty", "claude"], setup: [["init"]], rm: [".harnesstap/active-profile.json"] },
  emptyAfterInit: { trees: ["empty", "claude"], setup: [["init"]], add: { ".harnesstap/active-profile.json": '{\n  "name": "empty"\n}\n' } },
};

const argvs = [
  ["init"], ["init", "--format", "json"], ["init", "--harnesses", "codex,claude-code"],
  ["init", "--harnesses", "nope"], ["init", "--harnesses", ""], ["init", "--main", "codex", "--aliases", "cursor"],
  ["init", "--no-default-profile"], ["init", "--format", "xml"], ["init", "--format", "json", "--harnesses", "claude-code"],
  ["init", "--interactive"], ["init", "--harnesses", "a b", "--format", "json"], ["init", "--harnesses", " , "],
];

// Every argv on a fresh library; the main ones on the other states.
const cases = [];
for (const tree of Object.keys(trees)) {
  for (const args of argvs) cases.push({ tree, state: "fresh", args });
  for (const state of Object.keys(states).filter((s) => s !== "fresh" && (states[s].trees ?? [tree]).includes(tree))) {
    for (const args of [["init"], ["init", "--format", "json"], ["init", "--harnesses", "claude-code"]]) cases.push({ tree, state, args });
  }
}

// `--colored-only` (tests/fixtures/init-colored-runs.json): a few argvs on a few trees and
// states under the color settings chalk and the `preAction` hook read (stdout is no terminal).
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-init-fixtures.mjs --colored-only'
const coloredOnly = process.argv.includes("--colored-only");
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const picked = [["init"], ["init", "--format", "json"], ["init", "--harnesses", "codex,claude-code"],
    ["init", "--no-default-profile"], ["init", "--harnesses", "nope"]];
  cases.length = 0;
  for (const tree of ["empty", "claude", "multi", "custom"]) {
    for (const state of ["fresh", "initialized", "otherProfile"]) {
      for (const args of picked) {
        for (const [env, before = [], after = []] of settings) {
          cases.push({ tree, state, args: [...before, ...args, ...after], env });
        }
      }
    }
  }
}

const BASE = "/tmp/ht-cli-init";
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
      writeFileSync(full, content.split("$HOME").join(home));
    }
  }
}
// `ht init` reads SHELL for the completion hint; the front-door recordings ran without it.
function withoutShell(env) {
  delete env.SHELL;
  return env;
}
async function sandboxed(home, args, env = {}) {
  // env takes its -u options before any assignment.
  const entries = Object.entries(env);
  const assign = [...entries.filter(([, v]) => v === null).flatMap(([k]) => ["-u", k]),
    ...entries.filter(([, v]) => v !== null).map(([k, v]) => `${k}=${v}`)];
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...assign, "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: withoutShell({ ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home }),
    });
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}

const results = new Array(cases.length);
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { tree, state, args, env } = cases[i];
    const def = states[state];
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    if (!def.treeAfter) writeFiles(home, trees[tree]);
    for (const setup of def.setup ?? []) await sandboxed(home, setup);
    if (def.treeAfter) writeFiles(home, trees[tree]);
    if (def.sql && existsSync(join(home, ".harnesstap", "harnesstap.db"))) {
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec(def.sql);
      db.close();
    }
    writeFiles(home, def.add);
    for (const path of def.rm ?? []) rmSync(join(home, path), { recursive: true, force: true });
    const before = snapshot(home, normHome);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args, env);
    const after = snapshot(home, normAll);
    results[i] = {
      state: `${tree}/${state}`, args, ...(env ? { env } : {}), before, stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code,
      after: JSON.stringify(after) === unchanged ? null : after,
    };
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
const file = coloredOnly ? "init-colored-runs.json" : "init-runs.json";
if (coloredOnly && !results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
writeFileSync(join(here, "fixtures", file), `${JSON.stringify(results, null, 1)}\n`);
console.log(`${results.length} runs in ${file}`);
