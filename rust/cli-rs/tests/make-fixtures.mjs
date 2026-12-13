// Records the original CLI (dist/bin.js, built with HT_RELEASE=1) on argv generated
// from data/tree.json: help flags, unknown options and their near misses, excess
// arguments, unknown subcommands, bad choices, missing option values, and the
// runtime guards. Each run goes through rust/run-sandboxed.sh (fresh HOME, no color,
// telemetry off, update check skipped), each in an empty working folder of its own, since some argv run
// real actions. Writes tests/fixtures/runs.json.
// Then the project runs (`config`, `lock`): each gets a project folder and a HOME of its own,
// files in both, optionally a database (the original's schema, made by an argv it rejects,
// then SQL), and runs one argv with the sandbox's environment; what changed on disk is
// recorded with the output (paths as [ROOT] and [HOME], the database as rows). Writes
// tests/fixtures/projects.json.
// Then the harness actions across states (tests/fixtures/harness-runs.json): see below.
// Run from the repo root: node rust/cli-rs/tests/make-fixtures.mjs
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const tree = JSON.parse(readFileSync(join(here, "..", "data", "tree.json"), "utf8"));

const cases = [];
const add = (args) => cases.push(args);

for (const a of [[], ["--help"], ["-h"], ["-v", "--help"], ["--no-color"], ["--", "x"], ["uninstall"], ["version"],
  ["frobnicate"], ["frobnicate", "--x"], ["default"], ["work", "--json"], ["--bogus"], [""], ["-"], ["--no-interactive", "zz"]]) add(a);

function typo(word) {
  // swap two letters, drop one: commander's suggestions
  if (word.length < 4) return `${word}x`;
  return `${word.slice(0, 1)}${word[2]}${word[1]}${word.slice(3)}`;
}

function walk(node, path) {
  add([...path, "--help"]);
  add([...path, "-h", "extra"]);
  add([...path, "--definitely-unknown"]);
  add([...path, "a1", "a2", "a3", "a4"]);
  add([...path, "日本語"]);
  if (node.commands.length) {
    add([...path, typo(node.commands[0].name)]);
    add([...path, "help"]);
    add([...path, "help", node.commands[0].name]);
    add([...path, "help", "nope"]);
  }
  for (const o of node.options.slice(0, 6)) {
    if (o.long) add([...path, `${typo(o.long.slice(2)).replace(/^/, "--")}`]);
    if (o.required) add([...path, o.long ?? o.short]);
    if (o.choices) add([...path, o.long ?? o.short, "not-a-choice"]);
    if (o.long && (o.required || o.optional)) add([...path, `${o.long}=v`, "--zz"]);
  }
  for (const c of node.commands) walk(c, [...path, c.name]);
}
for (const nodes of Object.values(tree.loaders)) for (const n of nodes) walk(n, [n.name]);
for (const e of tree.catalog) for (const alias of e.aliases) add([alias, "--nope"]);

// help and help scenario (actions answered in Rust)
const scenarioIds = JSON.parse(readFileSync(join(here, "..", "data", "scenarios.json"), "utf8")).map((s) => String(s.id));
for (const fmt of [[], ["--format", "json"], ["--format", "human"], ["--format", ""], ["--format", "xml"], ["--format=json"]]) {
  add(["help", ...fmt]);
  for (const id of [...scenarioIds, "0", "99", "x", "11abc", " 7", "+3", "-1", "1e21", "99999999999999999999999", ""]) {
    add(["help", "scenario", id, ...fmt]);
  }
}

// Colored runs (`--colored-only`, tests/fixtures/colored-runs.json): root help, a group's own
// help, `--help` and `help <command>` on a command, the help commander prints on stderr, the
// `help` concepts guide, and commander errors, under
// the settings chalk and commander read for color. `env` changes the sandbox's (null unsets);
// `tty` names the one stream that is a terminal, through util-linux `script`. Only known first
// words: an unknown one opens the database. Record on Linux, as a user who is not root:
//   docker run --rm --user node -v "$PWD":/w -w /w/<worktree> node:24 sh -c 'unset SHELL; \
//     node rust/cli-rs/tests/make-fixtures.mjs --colored-only'
if (process.argv.includes("--colored-only")) {
  const argvs = [[], ["--help"], ["-h"], ["--no-color", "--help"], ["--help", "--no-color"], ["--color"],
    ["--color=256", "--help"], ["--color=16m"], ["--colors", "-h"], ["--color", "--no-color"], ["-v", "--help", "--color"],
    ["plugin"], ["plugin", "--help"], ["resource"], ["resource", "--no-color"], ["harness", "-h", "extra"],
    ["config", "show", "--help"], ["lock", "--help", "--color=256"], ["policy", "help", "explain"], ["policy", "help", "nope"],
    ["help"], ["help", "--no-color"],
    ["--color", "plugin", "--help"], ["plugin", "--bogus"], ["plugin", "lsit"], ["config", "show", "a1", "a2"]];
  const off = { NO_COLOR: null, FORCE_COLOR: null };
  const term = { ...off, CI: null, TERM: "xterm-256color" };
  const envs = [
    [{ FORCE_COLOR: "1", NO_COLOR: null }], [{ FORCE_COLOR: "2", NO_COLOR: null }], [{ FORCE_COLOR: "3", NO_COLOR: null }],
    [{ FORCE_COLOR: "3" }], [{ FORCE_COLOR: "3", NO_COLOR: "" }], [{ FORCE_COLOR: "", NO_COLOR: null }],
    [{ FORCE_COLOR: "true", NO_COLOR: null }], [{ FORCE_COLOR: "false", NO_COLOR: null }], [{ FORCE_COLOR: "9", NO_COLOR: null }],
    [off], [{ ...off, CLICOLOR_FORCE: "1" }],
    [term, "stdout"], [{ ...term, TERM: "xterm" }, "stdout"], [{ ...term, COLORTERM: "truecolor" }, "stdout"],
    [{ ...term, TERM: "dumb" }, "stdout"], [{ ...off, TERM: "xterm-256color", GITHUB_ACTIONS: "true" }, "stdout"],
    [{ ...term, NO_COLOR: "1" }, "stdout"], [{ ...term, FORCE_COLOR: "2" }, "stdout"], [term, "stderr"], [{ FORCE_COLOR: "2", NO_COLOR: null }, "stderr"],
  ];
  const q = (s) => `'${s.replaceAll("'", "'\\''")}'`;
  const colored = [];
  for (const [env, tty] of envs) for (const args of argvs) colored.push({ args, env, ...(tty ? { tty } : {}) });
  let at = 0;
  async function coloredWorker() {
    while (at < colored.length) {
      const c = colored[at++];
      const entries = Object.entries(c.env);
      // env takes its -u options before any assignment.
      const assign = [...entries.filter(([, v]) => v === null).flatMap(([k]) => ["-u", k]),
        ...entries.filter(([, v]) => v !== null).map(([k, v]) => `${k}=${v}`)];
      const command = ["env", ...assign, "node", bin, ...c.args];
      const cwd = mkdtempSync(join(tmpdir(), "cli-rs-case-"));
      const other = join(cwd, "..", `${cwd.split("/").pop()}.other`);
      let stdout = "", stderr = "", code = 0;
      try {
        let argv = [sandbox, ...command];
        if (c.tty) {
          // The terminal stream comes through script's own stdout (no CR added); the other goes to a file.
          const redirect = c.tty === "stdout" ? "2>" : ">";
          argv = [sandbox, "script", "-qec", `stty -onlcr; exec ${command.map(q).join(" ")} ${redirect}${q(other)}`, "/dev/null"];
        }
        ({ stdout, stderr } = await run("bash", argv, { timeout: 60000, cwd, env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1" } }));
      } catch (error) {
        ({ stdout = "", stderr = "" } = error);
        code = error.code ?? 1;
      }
      if (c.tty) {
        // script exits with the command's code; its own output is the terminal stream.
        const file = readFileSync(other, "utf8");
        if (c.tty === "stdout") stderr = file;
        else [stdout, stderr] = [file, stdout];
        rmSync(other, { force: true });
      }
      rmSync(cwd, { recursive: true, force: true });
      c.stdout = stdout;
      c.stderr = stderr;
      c.code = code;
    }
  }
  await Promise.all(Array.from({ length: 8 }, coloredWorker));
  if (!colored.some((c) => c.stdout.includes("\x1b[")) || !colored.some((c) => c.tty === "stdout" && c.stdout.includes("\x1b["))) {
    throw new Error("no colored output recorded");
  }
  writeFileSync(join(here, "fixtures", "colored-runs.json"), `${JSON.stringify(colored, null, 1)}\n`);
  console.log(`${colored.length} colored runs`);
  process.exit(0);
}

// `--colored-scenarios-only` (tests/fixtures/scenario-colored-runs.json): `help scenario` on
// every scenario and two refused ids, under the color settings chalk and the `preAction` hook
// read (stdout is no terminal), in the format of colored-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-fixtures.mjs --colored-scenarios-only'
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const colorSettings = [
  [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
  [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
];
// run-sandboxed.sh sets NO_COLOR and FORCE_COLOR, so the colored runs' values go through `env`
// (null unsets).
const envArgs = (color = {}) => Object.entries(color).flatMap(([k, v]) => (v === null ? ["-u", k] : [`${k}=${v}`]));
if (process.argv.includes("--colored-scenarios-only")) {
  const colored = [];
  for (const id of [...scenarioIds, "0", "x"]) {
    for (const [env, before = [], after = []] of colorSettings) colored.push({ args: [...before, "help", "scenario", id, ...after], env });
  }
  let at = 0;
  async function scenarioWorker() {
    while (at < colored.length) {
      const c = colored[at++];
      const cwd = mkdtempSync(join(tmpdir(), "cli-rs-case-"));
      let stdout = "", stderr = "", code = 0;
      try {
        ({ stdout, stderr } = await run("bash", [sandbox, "env", ...envArgs(c.env), "node", bin, ...c.args], {
          timeout: 60000, cwd, env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1" },
        }));
      } catch (error) {
        ({ stdout = "", stderr = "" } = error);
        code = error.code ?? 1;
      }
      rmSync(cwd, { recursive: true, force: true });
      Object.assign(c, { stdout, stderr, code });
    }
  }
  await Promise.all(Array.from({ length: 8 }, scenarioWorker));
  if (!colored.some((c) => c.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
  writeFileSync(join(here, "fixtures", "scenario-colored-runs.json"), `${JSON.stringify(colored, null, 1)}\n`);
  console.log(`${colored.length} runs in scenario-colored-runs.json`);
  process.exit(0);
}

const coloredProjects = process.argv.includes("--colored-projects-only");
// `--colored-harness-only`: see the harness actions below.
const coloredHarness = process.argv.includes("--colored-harness-only");
const only = process.argv.includes("--projects-only") || coloredProjects || coloredHarness;
const results = new Array(only ? 0 : cases.length);
let next = 0;
async function worker() {
  while (next < results.length) {
    const i = next++;
    const args = cases[i];
    let stdout = "", stderr = "", code = 0;
    const cwd = mkdtempSync(join(tmpdir(), "cli-rs-case-"));
    try {
      ({ stdout, stderr } = await run("bash", [sandbox, "node", bin, ...args], {
        timeout: 60000,
        cwd,
        // Successful runs would otherwise go on to the update check.
        env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1" },
      }));
    } catch (error) {
      ({ stdout = "", stderr = "" } = error);
      code = error.code ?? 1;
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
    results[i] = { args, stdout, stderr, code };
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
mkdirSync(join(here, "fixtures"), { recursive: true });
if (!only) {
  writeFileSync(join(here, "fixtures", "runs.json"), `${JSON.stringify(results, null, 1)}\n`);
  console.log(`${results.length} runs`);
}

// Project runs.
const projects = [];
/** `setup`: `files` (in the project; a value of null makes a folder), `home` (in HOME),
 * `db` (true for the schema, or SQL to run on it), `cwd` (inside the project), `env`. */
const proj = (args, setup = {}) => projects.push({ args, ...setup });
const profileSql = (...names) => names.map((name, i) =>
  `INSERT INTO plugins (id, name, tags, created_at, updated_at) VALUES ('01J0000000000000000000000${i}', '${name}', '["profile"]', '2024-01-01T00:00:00.000Z', '2024-01-01T00:00:00.000Z');`).join("\n");

const minimal = "name: demo\nversion: 1.0.0\n";
const full = `name: demo
version: 1.2.3
description: A demo
targets: [claude, nope]
workspaces: [a]
dependencies:
  apm:
    - acme/repo#v1
    - {git: https://github.com/o/r.git, path: sub/x, ref: main}
  mcp:
    - io.github/x
default_profile: work
profiles:
  - name: work
    source: local
  - name: cat
    source: catalog
    selector: "@acme/very-long-selector-name-that-is-really-long-and-even-longer-than-that@^1.0.0"
    environment: prod
  - name: inl
    source: inline
    plugin: mine
environments:
  default: prod
  prod:
    values: {B: 1, "2": two, A: true}
    secret_refs:
      K: {provider: file, ref: x}
      E: {}
  dev: {}
plugins:
  - name: mine
    x: 1
`;
const manifests = {
  minimal,
  full,
  wide: `${minimal}profiles:\n${["a".repeat(40), "b".repeat(70), "c"].map((n, i) => `  - name: ${n}\n    source: catalog\n    selector: ${"s".repeat(30 + i * 40)}\n    environment: ${"e".repeat(10 + i * 15)}\n`).join("")}`,
  one: `${minimal}profiles:\n  - name: solo\n    source: local\n    selector: other\n`,
  unicode: `${minimal}profiles:\n  - name: café\n    source: local\n`,
  invalidYaml: "name: [demo\n",
  notMapping: "- a\n- b\n",
  empty: "",
  noName: "version: 1.0.0\n",
  noVersion: "name: demo\n",
  numberVersion: "name: demo\nversion: 2\n",
  profileNotTable: `${minimal}profiles: [x]\n`,
  profileNoSource: `${minimal}profiles:\n  - name: a\n`,
  profileBadSource: `${minimal}profiles:\n  - name: a\n    source: weird\n`,
  profileDup: `${minimal}profiles:\n  - {name: a, source: local}\n  - {name: a, source: local}\n`,
  inlineNoPlugin: `${minimal}profiles:\n  - {name: a, source: inline}\n`,
  catalogNoSelector: `${minimal}profiles:\n  - {name: a, source: catalog}\n`,
  profilesNotArray: `${minimal}profiles: {a: 1}\n`,
  envNotMapping: `${minimal}environments: [a]\n`,
  envDefaultBad: `${minimal}environments: {default: 3}\n`,
  envValuesBad: `${minimal}environments: {prod: {values: [1]}}\n`,
  envProviderBad: `${minimal}environments: {prod: {secret_refs: {K: {provider: vault}}}}\n`,
  pluginsNotArray: `${minimal}plugins: {a: 1}\n`,
  pluginNoName: `${minimal}plugins:\n  - x: 1\n`,
  defaultProfileBad: `${minimal}default_profile: 3\n`,
  invalidRefs: `${minimal}default_profile: ghost\nenvironments: {default: nowhere, prod: {}}\nprofiles:\n  - {name: a, source: inline, plugin: missing, environment: staging}\n  - {name: b, source: local, environment: prod}\n`,
  distributed: `${minimal}compilation: {strategy: distributed, target: [codex]}\n`,
};
for (const [name, text] of Object.entries(manifests)) {
  for (const command of ["show", "validate"]) {
    proj(["config", command], { files: { "apm.yml": text }, label: name });
    proj(["config", command, "--format", "json"], { files: { "apm.yml": text }, label: name });
  }
}
for (const command of ["show", "validate"]) {
  for (const fmt of [[], ["--format", "json"]]) {
    proj(["config", command, ...fmt]);
    proj(["config", command, ...fmt], { files: { "apm.yml": full, "sub/dir/": null }, cwd: "sub/dir" });
    proj(["config", command, "--project", "sub", ...fmt], { files: { "apm.yml": minimal, "sub/apm.yml": manifests.one } });
    proj(["config", command, "--project", "apm.yml", ...fmt], { files: { "apm.yml": full } });
    proj(["config", command, "--project", "missing/x", ...fmt], { files: { "apm.yml": minimal } });
    proj(["config", command, "--project", "..", ...fmt], { files: { "apm.yml": minimal, "a/": null }, cwd: "a" });
    proj(["config", command, ...fmt], { files: { "apm.yml/": null } });
    proj(["config", command, ...fmt], { files: { "apm.yml": manifests.one, ".harnesstap/local.toml": 'default_profile = "solo"\ndefault_environment = "x"\n' } });
    proj(["config", command, ...fmt], { files: { "apm.yml": minimal, ".harnesstap/local.toml": "default_profile = 3\n" } });
    proj(["config", command, ...fmt], { files: { "apm.yml": minimal, ".harnesstap/local.toml": "nope = [\n" } });
  }
  proj(["config", command, "--format", "xml"], { files: { "apm.yml": minimal } });
}

const db = true;
for (const fmt of [[], ["--format", "json"]]) {
  proj(["config", "init", ...fmt]);
  proj(["config", "init", ...fmt], { db });
  proj(["config", "init", ...fmt], { db, files: { "apm.yml": minimal } });
  proj(["config", "init", "--force", ...fmt], { db, files: { "apm.yml": full } });
  proj(["config", "init", "--profile", "work", ...fmt], { db });
  proj(["config", "init", "--profile", "global default", "--profile", "global default", "--default", "global default", ...fmt], { db });
  proj(["config", "init", "--default", "nope", ...fmt], { db });
  proj(["config", "init", "--project", "missing/deeper", ...fmt], { db });
  proj(["config", "init", "--project", "file/x", ...fmt], { db, files: { file: "x" } });
  proj(["config", "init", "--project", "file", ...fmt], { db, files: { file: "x" } });
  proj(["config", "init", "--force", ...fmt], { db, files: { "apm.yml/": null } });
  proj(["config", "init", "--project", "sub", ...fmt], { db, files: { "sub/": null } });
  proj(["config", "init", ...fmt], { db: profileSql("work", "personal", "zeta"), home: { ".harnesstap/active-profile.json": '{"name": "personal"}' } });
  proj(["config", "init", "--profile", "zeta", "--profile", "work", ...fmt], { db: profileSql("work", "personal", "zeta") });
  proj(["config", "init", "--default", "work", ...fmt], { db: profileSql("work", "personal") });
  proj(["config", "init", ...fmt], { db: profileSql("work"), home: { ".harnesstap/active-profile.json": "not json" } });
  proj(["config", "init", ...fmt], { db, home: { ".harnesstap/active-profile.json": '{"name": " empty "}', ".harnesstap/active-environment.json": '{"name": "kept"}' } });
  proj(["config", "init", ...fmt], { db: `${profileSql("work")}\nINSERT INTO environments (id, name, created_at, updated_at) VALUES ('01J1', 'staging', 'x', 'x');` });
  proj(["config", "init", ...fmt], { db: profileSql("default") });
  proj(["config", "init", ...fmt], { db: "INSERT INTO plugins (id, name, created_at, updated_at) VALUES ('01J2', 'global default', 'x', 'x');" });
}
proj(["config", "init", "--no-interactive"], { db });
proj(["config", "init", "--interactive", "--format", "json"], { db });
proj(["config", "init", "--format", "xml"], { db });

const hash = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const lockfile = `lockfile_version: "1"
generated_at: 2024-05-01T10:00:00Z
plugins:
  - name: local-one
    version: 1.0.0
    source: local
    integrity: ${hash}
    declared_license: MIT
  - name: repo
    version: ""
    source: git
    repo_url: https://user:tok@github.com/Acme/Repo.git?x=1
    resolved_commit: abc123
    declared_license: (MIT OR Apache-2.0)
  - name: cat
    version: 2.0.0
    source: catalog
    declared_license: Proprietary
`;
const locks = { lockfile, v9: 'lockfile_version: "9"\n', notMapping: "- 1\n", invalidYaml: "plugins: [\n", empty: 'lockfile_version: "1"\n' };
for (const [name, text] of Object.entries(locks)) {
  for (const fmt of [[], ["--format", "spdx"], ["-f", "SPDX", "--timestamp", "2024-06-01T05:30:00+05:30"]]) {
    proj(["lock", "export", ...fmt], { files: { "apm.lock.yaml": text }, label: name });
  }
}
proj(["lock", "export"]);
proj(["lock", "export", "--project", "sub"], { files: { "sub/apm.lock.yaml": lockfile } });
proj(["lock", "export", "--project", "."], { files: { "apm.lock.yaml": lockfile } });
proj(["lock", "export", "-o", "out/deep/sbom.json"], { files: { "apm.lock.yaml": lockfile } });
proj(["lock", "export", "-o", ""], { files: { "apm.lock.yaml": lockfile } });
proj(["lock", "export", "--project", "..", "--output=../sbom.json"], { files: { "apm.lock.yaml": lockfile, "a/": null }, cwd: "a" });
proj(["lock", "export", "-o", "file/x.json"], { files: { "apm.lock.yaml": lockfile, file: "x" } });
proj(["lock", "export", "--format", "xml"], { files: { "apm.lock.yaml": lockfile } });
proj(["lock", "export", "--global"]);
proj(["lock", "export", "-g"], { home: { ".harnesstap/apm.lock.yaml": lockfile } });
proj(["lock", "export", "-g", "--project", "x"]);
proj(["lock", "export", "-g", "--project", "."], { home: { ".harnesstap/apm.lock.yaml": lockfile } });
for (const ts of ["2024-06-01", "", "2024-13-01T00:00:00Z", "2023-02-30T24:00:00-01:00", "June 1 2024 +00:00", "garbage"]) {
  proj(["lock", "export", "--timestamp", ts], { files: { "apm.lock.yaml": lockfile } });
}
for (const epoch of ["1700000000", "9e15", "abc", "1.5"]) {
  proj(["lock", "export"], { files: { "apm.lock.yaml": lockfile }, env: { SOURCE_DATE_EPOCH: epoch } });
}

// targets: the database is opened without its schema (a fresh HOME fails on `projects`),
// then the project's harnesses, the global preference, apm.yml targets and the tree signals.
const pref = (list) => `INSERT INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', '${list}', 'x');`;
const projectAt = (list, path = "[ROOT]") =>
  `INSERT INTO projects (id, local_id, name, local_path, created_at) VALUES ('01JP', 'p', 'p', '${path}', 'x');
INSERT INTO project_harnesses (project_id, registered_harnesses, updated_at) VALUES ('01JP', '${list}', 'x');`;
const targetTrees = {
  none: {},
  manifest: { "apm.yml": "name: demo\nversion: 1.0.0\ntargets: [claude, cursor]\n" },
  manifestUnknown: { "apm.yml": "name: demo\nversion: 1.0.0\ntargets: [claude, nope, vscode]\n" },
  manifestAll: { "apm.yml": "name: demo\nversion: 1.0.0\ntarget: all\n" },
  manifestEmpty: { "apm.yml": "name: demo\nversion: 1.0.0\ntargets: []\n" },
  signals: { ".claude/": null, ".cursor/rules/x.mdc": "x", ".github/copilot-instructions.md": "x", "AGENTS.md": "x" },
  fallback: { ".goose/": null, "GEMINI.md": "x", ".opencode/": null },
  invalidYaml: { "apm.yml": "name: [\n" },
  notMapping: { "apm.yml": "- 1\n" },
};
const targetDbs = {
  fresh: undefined,
  schema: true,
  pref: pref('["codex","cursor"]'),
  prefUnsupported: pref('["nope","codex"]'),
  prefEmpty: pref("[]"),
  project: `${projectAt('["goose","claude-code","goose"]')}\n${pref('["codex"]')}`,
  projectEmpty: `${projectAt("[]")}\n${pref('["codex"]')}`,
  projectElsewhere: `${projectAt('["goose"]', "/elsewhere")}\n${pref('["codex"]')}`,
  projectUnsupported: projectAt('["zzz"]'),
};
for (const [tree, files] of Object.entries(targetTrees)) {
  for (const [dbName, dbSetup] of Object.entries(targetDbs)) {
    for (const flags of [[], ["--json"], ["--all", "--format", "json"], ["--all"]]) {
      proj(["targets", ...flags], { files, db: dbSetup, label: `${tree}/${dbName}` });
    }
  }
}
proj(["targets", "--format", "xml"], { db });
proj(["targets", "--json", "--format", "xml"], { db });
proj(["targets", "--format", "xml", "--project", "missing"], { db });
proj(["targets", "--project", "missing"], { db });
proj(["targets", "--project", "  sub  "], { db, files: { "sub/AGENTS.md": "x" } });
proj(["targets", "--project", "..", "--json"], { db, files: { ".claude/": null, "a/": null }, cwd: "a" });
proj(["targets", "--project", "file"], { db, files: { file: "x" } });
proj(["targets", "--project", "~"], { db, home: { ".cursor/": null } });
proj(["targets", "--project", "~/work", "--json"], { db, home: { "work/.claude/": null } });
proj(["targets", "--project", "~nope"], { db });
proj(["targets", "extra"], { db });
// pack: the action paths (formats, dry run, writes, archive, errors with and without hints,
// an existing output); apm-bundle-rs records packProject itself on many more trees.
const packYml = "name: demo-pack\nversion: 1.2.0\n";
const packTrees = {
  bare: { "apm.yml": packYml },
  primitives: {
    "apm.yml": packYml, "agents/a.md": "# A\n", "skills/s/SKILL.md": "---\nname: s\n---\nBody\n",
    "commands/c.md": "c\n", "hooks/h.json": "{}\n", ".hidden/x": "x", "other/y.md": "y\n",
  },
  apm: {
    "apm.yml": `${packYml}description: From apm\nauthor: Jane Doe\nkeywords: [a, b]\nlicense: MIT\n`,
    ".apm/skills/s/SKILL.md": "---\nname: s\n---\n", ".apm/agents/a.md": "a\n", "agents/root.md": "r\n",
  },
  mcpClaude: { "apm.yml": packYml, ".mcp.json": JSON.stringify({ mcpServers: { s: { command: "npx", args: ["-y", "x"], env: { API_KEY: "k", A: "1" } } } }) },
  mcpSpec: { "apm.yml": packYml, "mcp.json": JSON.stringify({ $schema: "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json", mcpServers: { s: { command: "npx" } } }) },
  mcpInvalid: { "apm.yml": packYml, "mcp.json": "{" },
  authored: { "apm.yml": packYml, "plugin.json": JSON.stringify({ name: "authored", version: "2.0.0" }) },
  authoredClaude: { "apm.yml": packYml, ".claude-plugin/plugin.json": JSON.stringify({ $schema: "", name: "authored", version: "2.0.0", description: "x" }) },
  authoredBad: { "apm.yml": packYml, "plugin.json": "{" },
  authoredArray: { "apm.yml": packYml, "plugin.json": "[]" },
  authoredInvalid: { "apm.yml": packYml, "plugin.json": JSON.stringify({ name: "Bad Name", version: "2.0.0" }) },
  slug: { "apm.yml": "name: \"Demo Pack!\"\nversion: 0.1.0\n" },
  includes: { "apm.yml": `${packYml}includes: [agents, notes/n.md, .mcp.json]\n`, "agents/a.md": "a\n", "notes/n.md": "n\n", ".mcp.json": "{}" },
  includesMissing: { "apm.yml": `${packYml}includes: [nope]\n` },
  includesBad: { "apm.yml": `${packYml}includes: 3\n` },
  unicodeWarn: { "apm.yml": packYml, "agents/a.md": "zero\u200bwidth\n" },
  unicodeCritical: { "apm.yml": packYml, "agents/a.md": "bidi\u202eoverride\n" },
  attested: {
    "apm.yml": `${packYml}dependencies:\n  apm:\n    - acme/other\n`,
    "apm.lock.yaml": `lockfile_version: "1"\ndependencies:\n  - name: other\n    deployed_files: [.claude/agents/o.md, agents/o.md]\n    deployed_file_hashes:\n      agents/o.md: sha256:${createHash("sha256").update("o\n").digest("hex")}\n`,
    "agents/o.md": "o\n", ".claude/agents/o.md": "c\n",
  },
  attestedMismatch: {
    "apm.yml": `${packYml}dependencies:\n  apm:\n    - acme/other\n`,
    "apm.lock.yaml": `lockfile_version: "1"\ndependencies:\n  - name: other\n    deployed_files: [agents/o.md]\n    deployed_file_hashes:\n      agents/o.md: sha256:${"0".repeat(64)}\n`,
    "agents/o.md": "o\n",
  },
  attestedMissing: {
    "apm.yml": `${packYml}dependencies:\n  apm:\n    - acme/other\n`,
    "apm.lock.yaml": "lockfile_version: \"1\"\ndependencies:\n  - name: other\n    deployed_files: [agents/gone.md]\n",
  },
  cacheNoAttest: { "apm.yml": `${packYml}dependencies:\n  apm:\n    - acme/other\n`, "apm_modules/": null },
  lockNotMapping: { "apm.yml": packYml, "apm.lock.yaml": "- 1\n" },
  lockInvalid: { "apm.yml": packYml, "apm.lock.yaml": "a: [\n" },
  apmInvalid: { "apm.yml": "name: [x\n" },
};
for (const [label, files] of Object.entries(packTrees)) {
  for (const extra of [[], ["--dry-run"], ["--format", "json"], ["--dry-run", "--format=json"]]) {
    proj(["pack", ...extra], { files, label });
  }
}
proj(["pack"]);
proj(["pack", "--format", "xml"], { files: packTrees.bare });
proj(["pack", "--archive"], { files: packTrees.primitives });
proj(["pack", "--archive", "--dry-run"], { files: packTrees.primitives });
proj(["pack", "--archive", "--dry-run", "--format", "json"], { files: packTrees.primitives });
proj(["pack"], { files: { ...packTrees.bare, "build/demo-pack/old.md": "kept?\n" } });
proj(["pack", "--format", "json"], { files: { ...packTrees.bare, "build/demo-pack": "a file\n" } });
proj(["pack", "-o", "out/deep"], { files: packTrees.primitives });
proj(["pack", "-o", ""], { files: packTrees.bare });
proj(["pack", "-o", "out/../alt", "--dry-run"], { files: packTrees.bare });
proj(["pack", "--output", "has space"], { files: packTrees.bare });
proj(["pack", "--project", "sub"], { files: { "sub/apm.yml": packYml, "sub/agents/a.md": "a\n" } });
proj(["pack", "--project", "missing", "--dry-run"], { files: packTrees.bare });
proj(["pack", "--dry-run"], { files: { ...packTrees.bare, "sub/dir/": null }, cwd: "sub/dir" });
proj(["pack"], { files: { "apm.yml/": null } });
// pack --verbose and the root -v (isVerboseMode): the file list, remaps, and the errors the action
// catches. Kept out of the colored runs, whose stride over the pack runs would shift.
if (!coloredProjects) {
  proj(["pack", "--dry-run", "--verbose"]);
  for (const label of ["primitives", "apm", "unicodeWarn", "includesMissing", "authoredInvalid"]) {
    proj(["pack", "--dry-run", "--verbose"], { files: packTrees[label], label });
  }
  proj(["pack", "--verbose"], { files: packTrees.apm });
  proj(["-v", "pack", "--dry-run"], { files: packTrees.primitives });
  proj(["pack", "--dry-run", "-v"], { files: packTrees.primitives });
  proj(["pack", "--verbose", "--dry-run", "--format", "json"], { files: packTrees.apm });
  proj(["pack", "--verbose", "--format", "xml"], { files: packTrees.bare });
  proj(["pack", "--verbose", "--archive", "--dry-run"], { files: packTrees.primitives });
}
// approve, deny, policy explain: the trust gate on project trees (apm.yml grants, an org
// policy, a lock whose plugins are in the database, a local plugin with `bin/`) and the
// user config; apm-rs records the service itself on many more trees.
const trustPlugin = (id, name, version, locator, resources) => [
  `INSERT INTO plugins (id, name, version, origin, origin_locator, created_at, updated_at) VALUES ('${id}', '${name}', '${version}', 'upstream', '${locator}', 'x', 'x');`,
  ...resources.map(([rid, type, metadata], i) => `INSERT INTO resources (id, type, name, metadata, created_at, updated_at) VALUES ('${rid}', '${type}', '${type}-${rid}', '${metadata}', 'x', 'x');
INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES ('${id}', '${rid}', ${i});`),
].join("\n");
const trustDb = [
  trustPlugin("p1", "tools", "1.0.0", "", [["r1", "hook", "{}"], ["r2", "mcp_server", '{"command":"npx"}']]),
  trustPlugin("p2", "helper", "2.0.0", "./local/helper", [["r3", "skill", "{}"]]),
  trustPlugin("p3", "quiet", "1.0.0", "", [["r4", "mcp_server", "{}"], ["r5", "agent", "{}"]]),
].join("\n");
const trustLock = `lockfile_version: "1"
root: demo
generated_at: 2024-05-01T10:00:00Z
plugins:
  - name: tools
    version: "1.0.0"
    repo_url: https://github.com/acme/tools.git
  - name: helper
    version: "2.0.0"
  - name: quiet
    version: "1.0.0"
    repo_url: github.com/acme/quiet
  - name: gone
    version: "3.0.0"
    exec_status: denied
`;
const trustYml = "name: demo\nversion: 1.0.0\n";
const trustTrees = {
  bare: { files: {} },
  manifest: { files: { "apm.yml": trustYml } },
  grants: { files: { "apm.yml": `${trustYml}executables:\n  allow:\n    acme/tools: { hooks: true }\n  deny:\n    helper: { bin: true }\n` } },
  gateOn: { files: { "apm.yml": `${trustYml}executables: {}\n` } },
  lock: { files: { "apm.yml": `${trustYml}executables: {}\n`, "apm.lock.yaml": trustLock, "local/helper/bin/": null }, db: trustDb },
  lockGateOff: { files: { "apm.yml": trustYml, "apm.lock.yaml": trustLock }, db: trustDb },
  lockNoDb: { files: { "apm.yml": `${trustYml}executables: {}\n`, "apm.lock.yaml": trustLock } },
  lockEmpty: { files: { "apm.yml": `${trustYml}executables: {}\n`, "apm.lock.yaml": 'lockfile_version: "1"\nroot: demo\ngenerated_at: x\nplugins: []\n' } },
  policy: {
    files: {
      "apm.yml": `${trustYml}executables:\n  allow:\n    acme/quiet: { mcp: true }\n`,
      "apm-policy.yml": "name: org\nversion: 1.0.0\nexecutables:\n  deny: [\"evil/*\"]\n  require: [acme/tools, missing/pkg]\n  recommend: [acme/tools, acme/quiet]\n  enforce: [acme/extra]\nbin_deploy:\n  deny: [helper]\n",
      "apm.lock.yaml": trustLock, "local/helper/bin/": null,
    },
    db: trustDb,
  },
  policyDenyAll: { files: { "apm-policy.yml": "name: org\nversion: 1.0.0\nexecutables:\n  deny_all: true\n" } },
  policyBadGlob: { files: { "apm-policy.yml": "name: org\nversion: 1.0.0\nexecutables:\n  deny: [\"[\"]\n" } },
  policyInvalid: { files: { "apm-policy.yml": "executables: [\n" } },
  userGrants: { files: { "apm.yml": `${trustYml}executables: {}\n` }, home: { ".harnesstap/config.jsonc": '{\n  "executables": { "allow": { "acme/tools": { "hooks": true, "mcp": true } } },\n  "telemetry": false\n}\n' } },
  userComment: { files: { "apm.yml": trustYml }, home: { ".harnesstap/config.jsonc": '// mine\n{ "executables": { "deny": { "acme/tools": { "bin": true } } } }\n' } },
  userJson: { files: { "apm.yml": trustYml }, home: { ".harnesstap/config.json": '{"executables":{"allow":{"tools":{"hooks":true}}},"n":1e3}' } },
  userArray: { home: { ".harnesstap/config.jsonc": "[1]" } },
  userBadGrant: { files: { "apm.yml": `${trustYml}executables: {}\n` }, home: { ".harnesstap/config.jsonc": '{"executables": {"allow": "x"}}' } },
  badGrant: { files: { "apm.yml": `${trustYml}executables:\n  allow:\n    acme/tools: true\n` } },
  notMapping: { files: { "apm.yml": "- 1\n" } },
  invalidYaml: { files: { "apm.yml": "name: [\n" } },
  comment: { files: { "apm.yml": `# keep me\n${trustYml}` } },
  alias: { files: { "apm.yml": `${trustYml}a: &x 1\nb: *x\n` } },
  hashKey: { files: { "apm.yml": `${trustYml}executables:\n  allow:\n    tools#1.0.0: { hooks: true }\n` } },
  protoRef: { files: { "apm.yml": trustYml } },
};
const fmtJson = ["--format", "json"];
for (const [label, { files, home, db: dbSetup }] of Object.entries(trustTrees)) {
  const c = { files, home, db: dbSetup, label };
  for (const fmt of [[], fmtJson]) {
    for (const flags of [["--list"], ["--pending"], ["--all"], ["--recommended"], ["acme/tools"], ["--user", "acme/tools", "x/y"]]) {
      proj(["approve", ...flags, ...fmt], c);
    }
    proj(["deny", "acme/tools", ...fmt], c);
    proj(["deny", "--user", "helper", ...fmt], c);
    for (const ref of ["acme/tools", "tools", "evil/x", "helper"]) proj(["policy", "explain", ref, ...fmt], c);
  }
}
proj(["approve"]);
proj(["approve", "--format", "json"]);
proj(["approve", "--pending", "--all"]);
proj(["approve", "--list", "--all", "--recommended", "--format", "json"]);
proj(["approve", "--format", "xml", "a/b"]);
proj(["approve", "__proto__"], { files: trustTrees.protoRef.files });
proj(["approve", "--user", "__proto__", "--format", "json"]);
proj(["approve", "--project", "sub", "acme/tools"], { files: { "sub/apm.yml": trustYml } });
proj(["approve", "--project", "missing", "acme/tools"]);
proj(["approve", "--project", "..", "--list", "--format", "json"], { files: { ...trustTrees.lock.files, "a/": null }, db: trustDb, cwd: "a" });
proj(["approve", "a b", "--format", "json"], { files: { "apm.yml/": null } });
proj(["deny"]);
proj(["deny", "--format", "json"]);
proj(["deny", "--format", "xml", "a/b"]);
proj(["deny", "--pending", "a/b"]);
proj(["policy", "explain"]);
proj(["policy", "explain", "a/b", "--format", "xml"]);
proj(["policy", "explain", "a/b", "--project", "sub"], { files: { "sub/apm.yml": `${trustYml}executables: {}\n` } });
// audit: hidden Unicode, the lockfile hashes, the project policy and required executables,
// with every flag in both formats; apm-rs records auditProject itself on many more trees.
const auditSha = (text) => `sha256:${createHash("sha256").update(text.replace(/\r\n/g, "\n")).digest("hex")}`;
const auditLock = (hashes, plugins = "plugins: []") =>
  `lockfile_version: "1"\nroot: demo\n${plugins}\nlocal_deployed_file_hashes:\n${Object.entries(hashes).map(([k, v]) => `  ${JSON.stringify(k)}: ${v}`).join("\n")}\n`;
const auditTrees = {
  empty: {},
  clean: { "AGENTS.md": "# Agents\nPlain text.\n", "agents/a.md": "hello\n" },
  info: { "CLAUDE.md": "nbsp\u00A0here\n" },
  warn: { "agents/a.md": "zero\u200Bwidth\r\nand\u200Dmore\n", ".apm/skills/s/SKILL.md": "---\nname: s\n---\nok\n" },
  critical: { "agents/a.md": "bidi\u202Eoverride\n", "commands/c.md": "tag\u{E0041}char and \u200B\n", "GEMINI.md": "\uFEFFbom\n" },
  lockOk: { "deployed/x.md": "x\u200B\n", "AGENTS.md": "a\n", "apm.lock.yaml": auditLock({ "deployed/x.md": auditSha("x\u200B\n"), "AGENTS.md": auditSha("a\n") }) },
  lockDrift: {
    "deployed/x.md": "changed\n", "skills/k/SKILL.md": "k\n",
    "apm.lock.yaml": auditLock({ "deployed/x.md": auditSha("x\n"), "deployed/gone.md": "sha256:aa", "../outside.md": "sha256:bb", "skills/k/SKILL.md": "SHA256:" + auditSha("k\n").slice(7).toUpperCase() }),
  },
  lockInvalid: { "AGENTS.md": "a\n", "apm.lock.yaml": "- 1\n" },
  lockVersion: { "AGENTS.md": "a\n", "apm.lock.yaml": 'lockfile_version: "7"\n' },
  lockYaml: { "AGENTS.md": "a\n", "apm.lock.yaml": "a: [\n" },
  policyBlock: {
    "apm.yml": "name: demo\nversion: 1.0.0\ndependencies:\n  apm: [evil/x, acme/ok]\n", "agents/a.md": "a\u200B\n",
    "apm-policy.yml": "name: org\nenforcement: block\ndependencies:\n  deny: [\"evil/*\"]\nmanifest:\n  content_types:\n    allow: [skills]\n",
  },
  policyWarn: {
    "apm.yml": "name: demo\nversion: 1.0.0\ndependencies:\n  apm: [evil/x]\n  mcp:\n    - name: srv\n", ".apm/agents/a.md": "a\n",
    "apm-policy.yml": "name: org\nenforcement: warn\nextends: org/base\nunknown: 1\ndependencies:\n  deny: [\"evil/*\"]\n",
  },
  policyOk: { "apm.yml": "name: demo\nversion: 1.0.0\n", "apm-policy.yml": "name: org\nenforcement: block\n", "agents/a.md": "\u202E\n" },
  policyFailed: { "apm-policy.yml": "- 1\n", "agents/a.md": "\u200B\n" },
  policyYaml: { "apm-policy.yml": "name: [\n" },
  policyPin: { "apm.yml": "name: demo\nversion: 1.0.0\npolicy:\n  hash: sha256:dead\n", "apm-policy.yml": "name: org\n" },
  policyPinBad: { "apm.yml": "name: demo\nversion: 1.0.0\npolicy: 5\n" },
  required: {
    "apm.yml": `${trustYml}executables: {}\n`, "apm.lock.yaml": trustLock, "local/helper/bin/": null, "agents/a.md": "a\n",
    "apm-policy.yml": "name: org\nenforcement: off\nexecutables:\n  require: [acme/tools, missing/pkg, gone]\n",
  },
  manifestInvalid: { "apm.yml": "name: [\n", "AGENTS.md": "a\n" },
};
const auditFlags = [[], ["--ci"], ["--strip"], ["--strip", "--dry-run"], ["--ci", "--require-policy"]];
for (const [label, files] of Object.entries(auditTrees)) {
  const c = { files, label, db: label === "required" ? trustDb : undefined };
  for (const fmt of [[], fmtJson]) {
    for (const flags of auditFlags) proj(["audit", ...flags, ...fmt], c);
  }
}
proj(["audit"], { files: { "apm.lock.yaml": trustLock } });
proj(["audit", "--ci", "--format", "json"], { files: auditTrees.required });
for (const flags of [["--ci", "--strip"], ["--ci", "--file", "a.md"], ["--ci", "--dry-run"], ["--dry-run"], ["--require-policy"],
  ["--ci", "--require-policy", "--file", "x"], ["--file", "missing.md"], ["--file", "../outside.md"], ["--file", ""],
  ["--format", "xml"], ["--format", "xml", "--strip", "--dry-run"], ["--project", "missing"], ["--policy", ""],
  ["--policy", "missing.yml"], ["--policy", "../p.yml"], ["--policy", "policies/p.yml", "--ci"]]) {
  proj(["audit", ...flags], { files: auditTrees.critical });
  proj(["audit", ...flags, "--format", "json"], { files: { ...auditTrees.warn, "policies/p.yml": "name: custom\nenforcement: warn\n" } });
}
for (const file of ["agents/a.md", "AGENTS.md", "./agents/../agents/a.md", "agents"]) {
  for (const extra of [[], ["--strip"], ["--strip", "--dry-run", "--format", "json"]]) {
    proj(["audit", "--file", file, ...extra], { files: { ...auditTrees.critical, "AGENTS.md": "x\u200B\n" } });
  }
}
proj(["audit", "--project", "sub", "--strip"], { files: { "sub/agents/a.md": "a\u200B\u202E\n" } });
proj(["audit", "--project", "..", "--format", "json"], { files: { ...auditTrees.warn, "a/": null }, cwd: "a" });
proj(["audit", "--strip"], { files: { "agents/a.md": "only\u00A0info\n" } });

// resource list across libraries: every type, namespaces, marketplace plugins, instruction and
// hook names, the per-type limit, long cells that wrap, and what the port hands back.
const sqlText = (s) => `'${s.replaceAll("'", "''")}'`;
let resourceId = 0;
const res = (type, name, o = {}) => {
  const id = `01J00000000000000000RES${String(resourceId++).padStart(3, "0")}`;
  const at = o.at ?? "2024-05-01T10:00:00.000Z";
  return `INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES ('${id}', '${type}', ${sqlText(name)}, ${sqlText(o.description ?? "")}, ${sqlText(o.content ?? "")}, ${sqlText(JSON.stringify(o.metadata ?? {}))}, ${sqlText(o.source ?? "manual")}, ${sqlText(o.namespace ?? "")}, '${o.kind ?? "manual"}', ${sqlText(o.ref ?? "")}, '2024-01-01T00:00:00.000Z', '${at}');`;
};
const libraries = {
  full: [
    res("instruction", "claude-instructions", { source: "CLAUDE.md", at: "2025-01-02T03:04:05Z" }),
    res("instruction", "agents-instructions", { source: "AGENTS.md" }),
    res("instruction", "codex-instructions", { source: "sub/dir\\AGENTS.md", namespace: "team" }),
    res("instruction", "gemini-instructions", { at: "2099-01-01T00:00:00.000Z" }),
    res("instruction", "notes", { source: "" }),
    res("skill", "lint", { description: "Lints the toolkit", at: "2024-06-01T00:00:00.000Z" }),
    res("skill", "deploy", { namespace: "acme" }),
    res("skill", "blank-ns", { namespace: "  " }),
    res("rule", "style", { source: "docs/AGENTS.md" }),
    res("mcp_server", "github", { namespace: "acme-plugin", kind: "marketplace_link", ref: "acme-plugin@market" }),
    res("mcp_server", "gitlab", { namespace: "other", kind: "marketplace_link", ref: "acme-plugin@market@x" }),
    res("permission", "allow-bash"),
    res("hook", "pre-tool-use-guard", { metadata: { event: "PreToolUse", script: "node ./hooks/guard.js --strict" } }),
    res("hook", "session_start-x", { content: "FOO=1 bash -c 'echo hi'" }),
    res("hook", "on-save", { metadata: { script: "  " } }),
    res("hook", "custom", { metadata: { event: "before_build step", script: "npx" } }),
    res("hook", "notify", { metadata: { event: 5, hook_entry: { type: "command" } }, content: "  \"/opt/my tools/run.sh\" --x" }),
    res("agent", "reviewer", { at: "2023-12-31T23:59:59.999Z" }),
    res("command", "ship"),
    res("env_var", "API_URL", { content: "https://example.test" }),
    res("model_config", "fast"),
    res("plugin", "toolkit", { namespace: "market-a", kind: "marketplace_link", ref: "toolkit@market-a" }),
    res("plugin", "toolkit", { namespace: "market-b" }),
    res("plugin", " solo ", { at: "2024-05-01T10:00:00Z" }),
  ].join("\n"),
  many: [
    ...Array.from({ length: 12 }, (_, i) => res("skill", `skill-${i}`, { at: `2024-03-${String(i + 1).padStart(2, "0")}T00:00:00.000Z` })),
    ...Array.from({ length: 11 }, (_, i) => res("rule", `rule-${i}`, { namespace: i % 2 ? "ns" : "" })),
    res("agent", "solo-agent"),
  ].join("\n"),
  long: [
    res("skill", "a-really-long-skill-name-that-will-not-fit-in-the-name-column-of-the-table", { namespace: "a namespace with many words in it that wraps on word boundaries" }),
    res("rule", "my rule with several words that is long enough to wrap in the column", { namespace: "averyveryverylongnamespacewithoutanyspacesthatcannotwrapatall" }),
    res("command", "short"),
  ].join("\n"),
  unicode: [res("skill", "café"), res("rule", "plain")].join("\n"),
  hookUnicode: [res("hook", "guard", { content: "node ✓.js" }), res("rule", "plain")].join("\n"),
  badDate: [res("skill", "lint", { at: "2024-01-01 00:00:00" })].join("\n"),
  oldDate: [res("skill", "lint", { at: "1999-12-31T23:59:59Z" })].join("\n"),
};
const listArgv = {
  full: [
    ["resource", "list"], ["resource", "ls", "--show-id"], ["r", "ls", "--all"], ["resource", "list", "--format", "json"],
    ["resource", "list", "hook"], ["resource", "list", "--type", "plugin"], ["resource", "list", "plugin_pin", "--format", "json"],
    ["resource", "list", "instruction", "--show-id"], ["resource", "list", "-s", "tool"], ["resource", "list", "--search", "zzz"],
    ["resource", "list", "--search", ""], ["resource", "list", "skill", "--type", "rule"], ["resource", "list", "skill", "--type", "skill"],
    ["resource", "list", "bogus"], ["resource", "list", "--type", "bogus", "--format", "json"], ["resource", "list", "--format", "yaml"],
    ["resource", "list", "bogus", "--format", "xml"], ["resource", "list", ""], ["resource", "list", "--no-interactive", "--format=json"],
    ["resource", "list", "--format", "human", "rule"], ["resource", "list", "Quote\"d\\"],
  ],
  many: [["resource", "list"], ["resource", "list", "--all"], ["resource", "list", "skill"], ["resource", "list", "skill", "--all", "--show-id"], ["resource", "list", "--format", "json"]],
  long: [["resource", "list"], ["resource", "list", "--show-id"], ["resource", "list", "rule"]],
  unicode: [["resource", "list"], ["resource", "list", "--format", "json"], ["resource", "list", "rule"]],
  hookUnicode: [["resource", "list"], ["resource", "list", "--format", "json"]],
  badDate: [["resource", "list"], ["resource", "list", "--format", "json"]],
  oldDate: [["resource", "list"], ["resource", "list", "--format", "json"]],
};
for (const [label, argvs] of Object.entries(listArgv)) {
  for (const args of argvs) proj(args, { db: libraries[label], label: `resources/${label}` });
}
for (const db of [true, undefined]) {
  for (const args of [["resource", "list"], ["resource", "list", "--format", "json"], ["resource", "list", "skill"], ["resource", "list", "nope"], ["resource", "list", "--format", "xml"]]) {
    proj(args, { db, label: db ? "resources/empty" : "resources/no-db" });
  }
}

const sandboxEnv = (home, extra = {}) => {
  const env = { ...process.env };
  for (const k of ["HARNESSTAP_HOME", "HARNESSTAP_DEBUG", "GITHUB_TOKEN", "GH_TOKEN", "HARNESSTAP_TOKEN", "HARNESSTAP_CLOUD_TOKEN", "SOURCE_DATE_EPOCH"]) delete env[k];
  Object.assign(env, {
    HOME: home, XDG_CONFIG_HOME: `${home}/.config`, XDG_DATA_HOME: `${home}/.local/share`,
    XDG_CACHE_HOME: `${home}/.cache`, XDG_STATE_HOME: `${home}/.local/state`,
    HARNESSTAP_TELEMETRY: "0", NO_COLOR: "1", FORCE_COLOR: "0", TERM: "dumb", CI: "1", TZ: "UTC",
    LANG: "C.UTF-8", LC_ALL: "C.UTF-8", BROWSER: "true", EDITOR: "true", VISUAL: "true", GIT_TERMINAL_PROMPT: "0",
    HTTP_PROXY: "http://127.0.0.1:9", HTTPS_PROXY: "http://127.0.0.1:9", http_proxy: "http://127.0.0.1:9",
    https_proxy: "http://127.0.0.1:9", NO_PROXY: "", NODE_USE_ENV_PROXY: "1",
    HARNESSTAP_CLOUD_URL: "http://127.0.0.1:9", HARNESSTAP_MCP_REGISTRY_URL: "http://127.0.0.1:9",
    HARNESSTAP_NO_INTERACTIVE: "1", HARNESSTAP_SKIP_UPDATE_CHECK: "1",
  }, extra);
  // null in `extra` unsets the variable.
  for (const [k, v] of Object.entries(extra)) if (v === null) delete env[k];
  return env;
};

function writeTree(base, files = {}) {
  for (const [rel, content] of Object.entries(files)) {
    const path = join(base, rel);
    if (content === null) {
      mkdirSync(path, { recursive: true });
      continue;
    }
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, content);
  }
}

const DB_FILE = /harnesstap\.db(-wal|-shm|-journal)?$/;
function snapshot(dir, tag, out = {}) {
  if (!existsSync(dir)) return out;
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    const rel = `${tag}/${name}`;
    const st = lstatSync(path);
    if (st.isDirectory()) {
      out[`${rel}/`] = null;
      snapshot(path, rel, out);
    } else if (!DB_FILE.test(name)) {
      out[rel] = readFileSync(path, "utf8");
    }
  }
  return out;
}

/** The rows `config init` writes, without ids and times. */
function dumpDb(home) {
  const path = join(home, ".harnesstap", "harnesstap.db");
  if (!existsSync(path)) return null;
  const db = new DatabaseSync(path, { readOnly: true });
  const rows = (sql) => {
    try {
      return db.prepare(sql).all().map((r) => Object.values(r).map(String));
    } catch {
      return null;
    }
  };
  const out = {
    plugins: rows("SELECT name, version, description, tags, origin FROM plugins ORDER BY name, version"),
    environments: rows("SELECT name, description FROM environments ORDER BY name"),
  };
  db.close();
  return out;
}

// Colored project runs (`--colored-projects-only`, tests/fixtures/colored-project-runs.json):
// about 24 project runs of each action that prints `ui` lines, and the table runs below, each
// under the color settings chalk and the `preAction` hook read (stdout is no terminal), plus
// `--no-color` after `--`.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-fixtures.mjs --colored-projects-only'
if (coloredProjects) {
  const picked = new Map();
  for (const c of projects) {
    const key = c.args[0];
    if (["config", "targets", "pack", "approve", "deny", "policy", "audit"].includes(key)) {
      picked.set(key, [...(picked.get(key) ?? []), c]);
    }
  }
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [on(null)], [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const colored = [];
  for (const runs of picked.values()) {
    // An odd stride, so it does not keep landing on the same flag of each tree.
    const stride = Math.round(runs.length / 24) | 1;
    for (const c of runs.filter((_, i) => i % stride === 0)) {
      for (const [env, before = [], after = []] of settings) {
        colored.push({ ...c, args: [...before, ...c.args, ...after], env: { ...c.env, ...env } });
      }
    }
  }
  const lock = projects.find((c) => c.args[0] === "approve" && c.label === "lock");
  for (const args of [["policy", "explain", "--", "--no-color"], ["approve", "--list", "--", "--no-color"]]) {
    colored.push({ ...lock, args, env: on("3") });
  }
  // Tables, after the runs above so their order stays: every `resource list` run, the
  // `config show` profile tables and `harness list`.
  const tables = projects.filter((c) => ["resource", "r"].includes(c.args[0])
    || (c.args.join(" ") === "config show" && ["full", "wide", "one", "unicode", "invalidRefs"].includes(c.label)));
  for (const args of [["harness", "list"], ["harness", "ls", "--supported"]]) tables.push({ ...lock, args });
  for (const c of tables) {
    for (const [env, before = [], after = []] of settings) {
      colored.push({ ...c, args: [...before, ...c.args, ...after], env: { ...c.env, ...env } });
    }
  }
  projects.splice(0, projects.length, ...colored);
}
if (coloredHarness) projects.splice(0, projects.length);

const projectResults = new Array(projects.length);
let nextProject = 0;
async function projectWorker() {
  while (nextProject < projects.length) {
    const i = nextProject++;
    const c = projects[i];
    const base = realpathSync(mkdtempSync(join(tmpdir(), "cli-rs-proj-")));
    const root = join(base, "project");
    const home = join(base, "home");
    mkdirSync(root);
    mkdirSync(home);
    try {
      writeTree(root, c.files);
      writeTree(home, c.home);
      if (c.db) {
        await run("node", [bin, "zzz-setup"], { cwd: root, env: sandboxEnv(home) }).catch(() => {});
        if (typeof c.db === "string") {
          const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
          db.exec(c.db.replaceAll("[ROOT]", root));
          db.close();
        }
      }
      const before = { ...snapshot(root, "[ROOT]"), ...snapshot(home, "[HOME]") };
      let stdout = "", stderr = "", code = 0;
      try {
        ({ stdout, stderr } = await run("node", [bin, ...c.args], {
          timeout: 60000,
          cwd: join(root, c.cwd ?? ""),
          env: sandboxEnv(home, c.env),
        }));
      } catch (error) {
        ({ stdout = "", stderr = "" } = error);
        code = error.code ?? 1;
      }
      const after = { ...snapshot(root, "[ROOT]"), ...snapshot(home, "[HOME]") };
      // `pack` writes `packed_at: new Date().toISOString()` into the bundle's lockfile.
      const norm = (text) => text.replaceAll(root, "[ROOT]").replaceAll(home, "[HOME]")
        .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>");
      const changes = {};
      for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
        if (before[key] !== after[key]) changes[key] = key in after ? (after[key] === null ? null : norm(after[key])) : "$deleted";
      }
      projectResults[i] = { ...c, stdout: norm(stdout), stderr: norm(stderr), code, changes, rows: dumpDb(home) };
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  }
}
await Promise.all(Array.from({ length: 8 }, projectWorker));
if (coloredProjects) {
  if (!projectResults.some((c) => c.stdout.includes("\x1b[") || c.stderr.includes("\x1b["))) throw new Error("no colored output recorded");
  writeFileSync(join(here, "fixtures", "colored-project-runs.json"), `${JSON.stringify(projectResults, null, 1)}\n`);
  console.log(`${projectResults.length} colored project runs`);
  process.exit(0);
}
if (!coloredHarness) {
  writeFileSync(join(here, "fixtures", "projects.json"), `${JSON.stringify(projectResults, null, 1)}\n`);
  console.log(`${projectResults.length} project runs`);
}

// Harness actions across states. Each case gets its own HOME under a fixed lowercase folder
// (so the macOS project ids, which are lowercased real paths, read the same everywhere),
// writes the state's files, runs the state's setup argv there, then the argv from HOME/proj.
// It records the database rows and the files under HOME before the argv (paths as $HOME,
// to rebuild the state) and after it, with stdout and stderr (also with ULIDs as <id> and
// times as <ts>).
const HARNESS_BASE = "/tmp/ht-cli-harness";
const states = {
  fresh: {},
  init: { setup: [["init"]] },
  set: { setup: [["harness", "set", "--harnesses", "codex,claude-code"]] },
  project: { setup: [["harness", "project", "set", "--harnesses", "cursor,codex", "--materialization-strategy", "copy"]] },
  dirs: { files: { "proj/.claude/skills/": true, "proj/.cursor/rules/": true, "proj/AGENTS.md": "x\n" } },
  config: {
    files: { ".harnesstap/config.jsonc": "{\n  // sync\n  \"harnessSync\": { \"pluginResources\": \"copy\" },\n}\n" },
    setup: [["harness", "set", "--harnesses", "warp"]],
  },
};
const harnessArgv = [
  ["harness", "list"], ["harness", "ls", "--supported"], ["h", "list", "--format", "json"],
  ["harness", "list", "--supported", "--format=json"], ["harness", "list", "--format", "xml"],
  ["harness", "status"], ["harness", "status", "--format", "json"], ["harness", "status", "--format", "yaml"],
  ["harness", "set", "--harnesses", "codex,claude-code,codex"], ["harness", "set"], ["harness", "set", "--harnesses", "nope,x"],
  ["harness", "set", "--main", "cursor", "--aliases", "codex,cursor"], ["harness", "set", "--harnesses", " , "],
  ["harness", "set", "--interactive", "--main", ""],
  ["harness", "project", "status"], ["harness", "project", "status", "--format", "json"],
  ["harness", "project", "status", "--project", "sub"], ["harness", "project", "status", "--format", "bad"],
  ["harness", "project", "set", "--harnesses", "cursor"], ["harness", "project", "set"],
  ["harness", "project", "set", "--harnesses", "codex", "--materialization-strategy", "copy"],
  ["harness", "project", "set", "--materialization-strategy", "weird"],
  ["harness", "project", "set", "--project", "sub/deeper", "--harnesses", "gemini-cli"],
  ["harness", "project", "set", "--harnesses", "nope"], ["harness", "project", "set", "--project", ".."],
  ["harness", "sync", "--dry-run"],
];
function normHome(text, home) {
  for (const from of [realpathSync(home), home]) text = text.split(from).join("$HOME");
  return text;
}
const normAll = (text, home) => normHome(text, home)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>");
function harnessSnapshot(home, norm) {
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
const harnessCases = [];
for (const [state, def] of Object.entries(states)) for (const args of harnessArgv) harnessCases.push({ state, args });
// `--colored-harness-only` (tests/fixtures/harness-colored-runs.json): the `set`, `status` and
// `project` runs above, under the color settings chalk and the `preAction` hook read (stdout is
// no terminal), with each state's files and rows once, like plugin-colored-runs.json (`after`
// only when the run changed them). Recorded like `--colored-scenarios-only`.
if (coloredHarness) {
  const kept = harnessCases.splice(0, harnessCases.length).filter((c) => ["set", "status", "project"].includes(c.args[1]));
  for (const { state, args } of kept) {
    for (const [color, before = [], after = []] of colorSettings) harnessCases.push({ state, args: [...before, ...args, ...after], color });
  }
}
const harnessBefores = {};
const harnessResults = new Array(harnessCases.length);
rmSync(HARNESS_BASE, { recursive: true, force: true });
let nextHarness = 0;
async function sandboxed(home, args, color) {
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...envArgs(color), "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
    });
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}
async function harnessWorker() {
  while (nextHarness < harnessCases.length) {
    const i = nextHarness++;
    const { state, args, color } = harnessCases[i];
    const def = states[state];
    const home = join(HARNESS_BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    for (const [path, content] of Object.entries(def.files ?? {})) {
      const full = join(home, path);
      if (content === true) mkdirSync(full, { recursive: true });
      else {
        mkdirSync(resolve(full, ".."), { recursive: true });
        writeFileSync(full, content);
      }
    }
    for (const setup of def.setup ?? []) {
      const out = await sandboxed(home, setup);
      if (out.code !== 0) throw new Error(`setup ${setup.join(" ")} failed: ${out.stderr}`);
    }
    const before = harnessSnapshot(home, normHome);
    const unchanged = JSON.stringify(harnessSnapshot(home, normAll));
    const out = await sandboxed(home, args, color);
    const after = harnessSnapshot(home, normAll);
    const output = { stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (coloredHarness) {
      harnessBefores[state] ??= before;
      harnessResults[i] = { state, args, env: color, ...output, ...(JSON.stringify(after) !== unchanged ? { after } : {}) };
    } else {
      harnessResults[i] = { state, args, before, ...output, after };
    }
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, harnessWorker));
rmSync(HARNESS_BASE, { recursive: true, force: true });
if (coloredHarness) {
  if (!harnessResults.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
  writeFileSync(join(here, "fixtures", "harness-colored-runs.json"), `${JSON.stringify({ states: harnessBefores, runs: harnessResults }, null, 1)}\n`);
  console.log(`${harnessResults.length} runs in harness-colored-runs.json`);
} else {
  writeFileSync(join(here, "fixtures", "harness-runs.json"), `${JSON.stringify(harnessResults, null, 1)}\n`);
  console.log(`${harnessResults.length} harness runs`);
}
