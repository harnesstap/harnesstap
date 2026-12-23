// Records `history` and `plugin from-project` of dist/bin.js, built with HT_RELEASE=1, for
// tests/fixtures.rs (`history_runs_match_the_original`), in the format of create-runs.json: each
// case gets its own HOME under a fixed folder, writes the state's files, makes the database with
// an argv the original rejects and runs the state's `sql` (built for that HOME) on it, then runs
// the argv from HOME/proj with the case's environment changes (`env`, null unsets; the colored
// runs). It records the files under HOME and every database row before the argv (paths as
// $HOME, once per state) and, when the argv changed them, after it, with stdout and stderr
// (ULIDs as <id>, times as <ts>). Writes tests/fixtures/history-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-history-fixtures.mjs'
import { execFile } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-history";

const sql = (s) => (s === null ? "NULL" : `'${String(s).replaceAll("'", "''")}'`);
const AT = "2024-01-01T00:00:00.000Z";
const plugin = (id, name, o = {}) => {
  const cols = {
    id, name, version: o.version ?? "1.0.0", org_slug: o.org ?? "", catalog_slug: o.catalog ?? "",
    description: "", tags: JSON.stringify(o.tags ?? []), dirty: 0, frozen_at: o.frozen ?? null,
    origin: o.origin ?? "authored", origin_locator: o.locator ?? "", default_environment_id: null,
    upstream_kind: "", upstream_ref: "", upstream_version_at_link: "", created_at: AT, updated_at: AT,
  };
  return `INSERT INTO plugins (${Object.keys(cols).join(", ")}) VALUES (${Object.values(cols).map((v) => (typeof v === "number" ? v : sql(v))).join(", ")});`;
};

// HOME/proj as `pathProjectId` keys it on Linux.
const project = (home, id = "01J0000000000000000PROJ001") => {
  const root = `${realpathSync(home)}/proj`;
  return `INSERT INTO projects (id, local_id, name, local_path, created_at) VALUES ('${id}', ${sql(`path:${root}`)}, 'proj', ${sql(root)}, '${AT}');`;
};
const snap = (n, label, at) =>
  `INSERT INTO snapshots (id, project_id, label, state, created_at) VALUES ('01J0000000000000000SNAP00${n}', '01J0000000000000000PROJ001', ${sql(label)}, '{}', '${at}');`;
const tree = {
  "proj/sub/notes.txt": "not a harness file\n",
  "proj/AGENTS.md": "# Project\n\nUse pnpm.\n",
  "proj/.claude/commands/hello.md": "---\ndescription: Say hello\n---\nSay hello.\n",
  "proj/.cursor/rules/style.mdc": "---\ndescription: Style\nalwaysApply: true\n---\nUse tabs.\n",
};
const pluginSource = {
  "proj/.claude-plugin/plugin.json": `${JSON.stringify({ name: "src-plugin", version: "0.1.0", description: "A source" }, null, 2)}\n`,
  "proj/skills/greet/SKILL.md": "---\nname: greet\ndescription: Greets\n---\nGreet the user.\n",
};
const git = {
  "proj/.git/HEAD": "ref: refs/heads/main\n",
  "proj/.git/config": "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[remote \"origin\"]\n\turl = https://example.com/acme/web.git\n",
  "proj/.git/objects/.keep": "",
  "proj/.git/refs/.keep": "",
};
const sub = { "proj/sub/notes.txt": "not a harness file\n" };

const states = {
  nodb: { files: sub },
  empty: { files: sub, sql: () => "" },
  lib: { files: sub, sql: () => plugin("01J0000000000000000PLUGMIN", "mine") },
  tracked: { files: sub, sql: (home) => project(home) },
  snaps: {
    files: sub,
    sql: (home) => [
      project(home),
      snap(1, "first", "2024-01-01T00:00:00.000Z"),
      snap(2, "", "2024-03-01T00:00:00.000Z"),
      snap(3, "third \"q\"", "2024-02-01T00:00:00.000Z"),
    ].join("\n"),
  },
  origin: { files: { ...sub, ...git }, sql: (home) => project(home) },
  // No path-keyed project to move: read by the remote URL.
  originNone: { files: { ...sub, ...git }, sql: () => "" },
  originSnaps: {
    files: { ...sub, ...git },
    sql: () => [
      `INSERT INTO projects (id, git_origin, name, local_path, created_at) VALUES ('01J0000000000000000PROJ001', 'https://example.com/acme/web', 'acme/web', '/elsewhere', '${AT}');`,
      snap(1, "first", "2024-01-01T00:00:00.000Z"),
      snap(2, "second", "2024-03-01T00:00:00.000Z"),
    ].join("\n"),
  },
  // Harness files in a git repository: a project to move to its origin, and one keyed by it.
  originTree: { files: { ...tree, ...git }, sql: (home) => project(home) },
  originTreeKeyed: {
    files: { ...tree, ...git },
    sql: () => `INSERT INTO projects (id, git_origin, name, local_path, created_at) VALUES ('01J0000000000000000PROJ001', 'https://example.com/acme/web', 'old name', '/elsewhere', '${AT}');`,
  },
  files: { files: tree, sql: () => plugin("01J0000000000000000PLUGMIN", "mine") },
  source: { files: { ...sub, ...pluginSource } },
  // Scanned by the original first: from-project's reconcile drops the `project` rows.
  scanned: { files: tree, sql: () => "", setup: ["scan", "."] },
};

const c = (args, env) => (env ? { args, env } : { args });
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const colored = (args) => [c(args, on("1")), c(args, on("3")), c(args, { NO_COLOR: "1", FORCE_COLOR: "3" })];
const h = (...rest) => c(["history", ...rest]);
const f = (...rest) => c(["plugin", "from-project", ...rest]);

const history = [
  h(), h("."), h(".", "--format", "json"), h("--format", "xml"), h("--format", ""), h("nowhere"), h("nowhere", "--format", "json"),
  h("sub"), h("sub", "--format", "json"), h("~"), h("--show-id"), ...colored(["history", "."]),
];
const fromProject = [
  f("inferred-stack", "--project", "."), f("my-setup", "--project", ".", "--description", "Inferred from web repo"), f("x"), f("x", "-d", ""),
  f("x", "--project", "nowhere"), f("x", "--project", "sub"), f(""), f(), f("--format", "xml"), f("--format", "json"), f("x", "--format", "xml"),
  f("x", "--format", "json"), f("x", "--harness", "claude-code"), f("x", "--harness", "bogus"), f("x", "--harness", ""), f("x", "--interactive"), f("caf\u00e9"),
  f("a/b"), f("mine"), f("mine", "--project", "sub"), ...colored(["plugin", "from-project", "x"]),
];
// The harness commands find or make the project too, on folders with a git remote.
const harness = [
  c(["harness", "project", "status"]), c(["harness", "project", "status", "--format", "json"]), c(["harness", "project", "set", "--harnesses", "cursor,claude-code"]),
  c(["harness", "project", "set", "--harnesses", "bogus"]), c(["harness", "project", "set", "--project", "sub", "--harnesses", "cursor", "--materialization-strategy", "copy"]),
];
const tracked = [c(["scan", "."]), c(["status"]), c(["status", "--check", "--format", "json"]), c(["mirror"]), c(["mirror", "--reference", "plugin"])];
const argvs = {
  nodb: [...history, ...fromProject],
  empty: [h(), h(".", "--format", "json"), f("x")],
  lib: [f("mine"), f("mine", "--format", "json"), f("x"), h()],
  tracked: [...history, f("x")],
  snaps: [...history, h("--format", "json", "--show-id")],
  origin: [h(), h(".", "--format", "json"), f("x"), ...harness],
  originNone: [h(), h(".", "--format", "json"), h("sub", "--format", "json"), ...harness],
  originSnaps: [h(), h(".", "--format", "json"), h("sub", "--format", "json"), ...harness],
  originTree: tracked,
  originTreeKeyed: tracked,
  files: [...fromProject, h()],
  source: [f("x"), f("x", "--harness", "claude-code"), ...colored(["plugin", "from-project", "x"])],
  scanned: [f("x"), f("x", "--harness", "claude-code"), f("x", "--project", "sub"), h(), ...colored(["plugin", "from-project", "x"])],
};

function normHome(text, home) {
  for (const from of [realpathSync(home), home]) text = text.split(from).join("$HOME");
  return text;
}
const normAll = (text, home) => normHome(text, home)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>");
function snapshot(home, norm) {
  const out = {};
  const walk = (dir, rel) => {
    for (const name of readdirSync(dir).sort()) {
      const full = join(dir, name);
      const r = `${rel}${name}`;
      if (lstatSync(full).isSymbolicLink()) {
        out[r] = { $link: readlinkSync(full) };
      } else if (statSync(full).isDirectory()) {
        out[`${r}/`] = true;
        walk(full, `${r}/`);
      } else {
        out[r] = /\.db(-wal|-shm|-journal)?$/.test(name) ? "<db>" : readFileSync(full, "utf8");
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
  return JSON.parse(norm(JSON.stringify({ files: out, tables }), home));
}
// run-sandboxed.sh sets NO_COLOR and FORCE_COLOR, so a run's own values go through `env`.
async function sandboxed(home, args, extra = {}) {
  const envArgs = Object.entries(extra).flatMap(([k, v]) => (v === null ? ["-u", k] : [`${k}=${v}`]));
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

for (const key of Object.keys(process.env)) {
  if (key.startsWith("HARNESSTAP_")) throw new Error(`unset ${key}`);
}
const cases = [];
for (const [state, list] of Object.entries(argvs)) for (const one of list) cases.push({ state, ...one });
const results = new Array(cases.length);
const befores = {};
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { state, args, env: extra } = cases[i];
    const def = states[state];
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    for (const [path, content] of Object.entries(def.files ?? {})) {
      const full = join(home, path);
      mkdirSync(resolve(full, ".."), { recursive: true });
      writeFileSync(full, content);
    }
    if (def.sql !== undefined) {
      await sandboxed(home, ["zzz-setup"]);
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec(def.sql(home));
      db.close();
    }
    if (def.setup) await sandboxed(home, def.setup);
    befores[state] ??= snapshot(home, normHome);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args, extra);
    const after = snapshot(home, normAll);
    results[i] = { state, args, ...(extra ? { env: extra } : {}), stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (JSON.stringify(after) !== unchanged) results[i].after = after;
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
writeFileSync(join(here, "fixtures", "history-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} history runs`);
