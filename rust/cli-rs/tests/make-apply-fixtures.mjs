// Records `ht apply` and `ht install` (dist/bin.js, built with HT_RELEASE=1) for
// tests/fixtures.rs (`apply_runs_match_the_original`), in the format of status-runs.json: each
// case gets its own HOME under a fixed folder, writes the tree's files, runs the state's setup
// argv, then the argv from HOME/proj. It records the files under HOME and every database row
// before the argv (paths as $HOME), stdout and stderr (ULIDs as <id>, times as <ts>), and what
// HOME holds after it, or `null` when that did not change. No argv reaches plugin resolution
// (it would call the catalog). Writes tests/fixtures/apply-runs.json.
// Record on Linux, as a user who is not root, through rust/run-sandboxed.sh, with
// better-sqlite3 built for Linux and loaded in place of the macOS one:
//   NODE_OPTIONS="--require <redirect.cjs>" node rust/cli-rs/tests/make-apply-fixtures.mjs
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

const manifest = (extra = "") => `name: demo\nversion: "1.0.0"\n${extra}`;
const trees = {
  empty: {},
  manifest: { "proj/apm.yml": manifest(), "proj/sub/README.md": "Sub.\n" },
  // An environment the apply imports (skipped on a dry run), dependencies, profiles, bad YAML.
  environment: { "proj/apm.yml": manifest("environments:\n  dev:\n    values:\n      A: \"1\"\n") },
  dependencies: { "proj/apm.yml": manifest("dependencies:\n  apm:\n    - ./pkg\n"), "proj/pkg/apm.yml": "name: pkg\nversion: \"1.0.0\"\n" },
  mcp: { "proj/apm.yml": manifest("dependencies:\n  mcp:\n    - io.github.example/server\n") },
  profile: { "proj/apm.yml": manifest("default_profile: work\nprofiles:\n  - name: work\n    source: local\n  - name: home\n    source: local\n") },
  oneProfile: { "proj/apm.yml": manifest("profiles:\n  - name: solo\n    source: local\n") },
  twoProfiles: { "proj/apm.yml": manifest("profiles:\n  - name: one\n    source: local\n  - name: two\n    source: local\n") },
  // Installables from `.apm/` alone (no dependencies).
  overlay: { "proj/apm.yml": manifest(), "proj/.apm/agents/helper.md": "---\nname: helper\ndescription: Agent helper\n---\nYou help.\n" },
  badYaml: { "proj/apm.yml": "name: [demo\n" },
  parent: { "apm.yml": manifest() },
};

// No database, or an empty one.
const states = {
  fresh: {},
  db: { setup: [["resource", "list"]] },
};

const strict = ["--strict-plugin-versions", "--ignore-plugin-versions"];
const argvs = [
  ["apply"], ["apply", "--format", "json"], ["apply", "--dry-run"], ["apply", "--dry-run", "--format", "json"],
  ["apply", "--on-conflict", "replace"], ["apply", "--on-conflict", "overwrite"], ["apply", "--on-conflict", "nope"],
  ["apply", "--on-conflict", "merge"], ["apply", "--on-conflict", "nope", "--format", "xml"], ["apply", "--format", "xml"],
  ["apply", "--project", "missing"], ["apply", "--project", "caf\u00e9 \u{1f680}"], ["apply", "--project", "sub"],
  ["apply", "--project", ""], ["apply", "--project", "~/proj"], ["apply", "--project", ".."], ["apply", "--project", "~"],
  ["apply", "--project", "missing", "--format", "json"], ["apply", "demo", "--project", "missing"],
  ["apply", "demo", ...strict], ["apply", "demo", ...strict, "--format", "json"], ["apply", "a", "b", ...strict],
  ["apply", "--global"], ["apply", "--global", "demo"], ["apply", "--global", "--on-conflict", "nope"],
  ["apply", "--global", "--format", "xml"], ["apply", "--global", "--project", "missing"],
  ["install"], ["install", "--format", "json"], ["install", "--dry-run"], ["install", "extra"], ["install", "a", "b"],
  ["install", "--mcp", "io.github.example/server"], ["install", "--mcp", "   "], ["install", "--mcp", ""],
  ["install", "--mcp", "io.github.example/server", "--project", "missing"], ["install", "--on-conflict", "nope"],
  ["install", "--project", "missing"],
];

// Every argv on a fresh library; the main ones with a database. One version flag alone goes on
// to resolve the selector (a refused catalog call), so only once.
const cases = [
  { tree: "empty", state: "fresh", args: ["apply", "demo", "--strict-plugin-versions"] },
  { tree: "empty", state: "fresh", args: ["apply", "demo", "--ignore-plugin-versions"] },
];
for (const tree of Object.keys(trees)) {
  for (const args of argvs) cases.push({ tree, state: "fresh", args });
  for (const args of [["apply"], ["apply", "--format", "json"], ["install"], ["apply", "demo", ...strict]]) {
    cases.push({ tree, state: "db", args });
  }
}

// `--colored-only` (tests/fixtures/apply-colored-runs.json): the refusals and a few other runs
// under the color settings chalk and the `preAction` hook read (stdout is no terminal).
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-apply-fixtures.mjs --colored-only'
const coloredOnly = process.argv.includes("--colored-only");
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const picked = [["apply"], ["apply", "--dry-run"], ["install"], ["apply", "demo", ...strict],
    ["apply", "--format", "json"], ["apply", "--project", "missing"], ["apply", "--global"]];
  cases.length = 0;
  for (const tree of ["empty", "manifest", "twoProfiles", "parent"]) {
    for (const state of ["fresh", "db"]) {
      for (const args of picked) {
        for (const [env, before = [], after = []] of settings) {
          cases.push({ tree, state, args: [...before, ...args, ...after], env });
        }
      }
    }
  }
}

const BASE = "/tmp/ht-cli-apply";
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
async function sandboxed(home, args, env = {}) {
  // env takes its -u options before any assignment.
  const entries = Object.entries(env);
  const assign = [...entries.filter(([, v]) => v === null).flatMap(([k]) => ["-u", k]),
    ...entries.filter(([, v]) => v !== null).map(([k, v]) => `${k}=${v}`)];
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...assign, "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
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
const file = coloredOnly ? "apply-colored-runs.json" : "apply-runs.json";
if (coloredOnly && !results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
writeFileSync(join(here, "fixtures", file), `${JSON.stringify(results, null, 1)}\n`);
console.log(`${results.length} runs in ${file}`);
