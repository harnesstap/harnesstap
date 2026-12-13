// Records `plugin create` without `--from`, `profile create` without a source and the
// refusals of `profile delete` of dist/bin.js, built with HT_RELEASE=1, for tests/fixtures.rs
// (`create_runs_match_the_original`), in the format of profile-runs.json: each case gets its own
// HOME under a fixed folder, writes the state's files, makes the database with an argv the
// original rejects and runs the state's `sql` on it, then runs the argv from HOME/proj with the
// case's environment changes (`env`, null unsets; the colored runs). It records the files under
// HOME and every database row before the argv (paths as $HOME, once per state) and, when the
// argv changed them, after it, with stdout and stderr (ULIDs as <id>, times as <ts>). Writes
// tests/fixtures/create-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-create-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-create";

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

const P = (tag) => `01J0000000000000000PLUG${tag}`;
const library = [
  plugin(P("MIN"), "mine", { tags: ["a", "b"] }),
  plugin(P("WRK"), "work", { tags: ["profile"] }),
  plugin(P("ST1"), "stack", { version: "1.0.0", frozen: "2024-02-01T00:00:00.000Z" }),
  plugin(P("ST2"), "stack", { version: "1.1.0" }),
  // The same name and version as a catalog copy only.
  plugin(P("CAT"), "cat-plugin", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/slug" }),
  plugin(P("UNI"), "caf\u00e9"),
].join("\n");
const pointer = (name) => ({ ".harnesstap/active-profile.json": `${JSON.stringify({ name }, null, 2)}\n` });

const states = {
  nodb: {},
  empty: { sql: "" },
  lib: { sql: library },
  active: { sql: library, files: pointer("work") },
  dangling: { sql: library, files: pointer("fresh") },
  untagged: { sql: library, files: pointer("mine") },
  cleared: { sql: library, files: pointer("empty") },
  blank: { sql: library, files: pointer("") },
  claude: { sql: library, files: { ".claude.json": "{}\n" } },
};

const c = (args, env) => (env ? { args, env } : { args });
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const colored = (args) => [c(args, on("1")), c(args, on("3")), c(args, { NO_COLOR: "1", FORCE_COLOR: "3" })];
const pc = (...rest) => c(["plugin", "create", ...rest]);
const rc = (...rest) => c(["profile", "create", ...rest]);
const rd = (...rest) => c(["profile", "delete", ...rest]);

const pluginCreate = [
  pc("my-setup", "--description", "Shared project assistant setup"), pc("my-setup"), pc("work", "-d", "Work context"),
  pc("x", "--format", "json"), pc("x", "--format", "xml"), pc("x", "--format", ""), pc("x", "--tags", "a, b,,a"), pc("x", "--profile", "--tags", "profile"),
  pc("x", "--version", "2.0.0"), pc("x", "--version", ""), pc("  spaced  "), pc(""), pc(" "), pc("a/b"), pc("a\\b"), pc("a..b"), pc("x\u0001y"),
  pc("caf\u00e9"), pc("\u00e9t\u00e9 \"q\""), pc("x", "--from", ""), pc("x", "--from", "./nowhere"), pc("", "--from", "./nowhere"), pc("a/b", "--from", "./nowhere"),
  pc("x", "--from", "owner/repo", "--format", "json"), pc("x", "--from", "owner/repo", "--install", "--global"), pc("x", "--from", "https://github.com/owner/repo"),
  pc("x", "--dry-run"), pc("x", "--install", "--global"), pc("x", "-y", "--interactive"), pc("x", "--skill", "s", "--all"),
  pc("x", "--on-conflict", "bogus"),
  ...colored(["plugin", "create", "x"]),
];
const pluginCreateLib = [
  ...pluginCreate,
  pc("mine"), pc("mine", "--format", "json"), pc("mine", "--on-conflict", "skip"), pc("mine", "--on-conflict", "merge"), pc("mine", "--on-conflict", "prompt"),
  pc("mine", "--on-conflict", "fail"), pc("mine", "--on-conflict", "bogus"), pc("mine", "--on-conflict", ""), pc("mine", "--on-conflict", "replace"),
  pc("mine", "--on-conflict", "overwrite"), pc(" mine "), pc("mine", "--version", "2.0.0"), pc("stack"), pc("stack", "--version", "1.1.0"),
  pc("stack", "--version", ""), pc("cat-plugin"), pc("caf\u00e9"), ...colored(["plugin", "create", "mine"]),
];
const profileCreate = [
  rc("work", "--description", "Work machine stack"), rc("fresh"), rc("fresh", "-d", "Work machine preset"), rc("fresh", "--format", "json"),
  rc("fresh", "--format", "xml"), rc("fresh", "--format", ""), rc("fresh", "--version", "2.0.0"), rc("fresh", "--version", ""), rc(""), rc("with space"),
  rc("a@b"), rc("01J0000000000000000PLUGZZZ"), rc("empty"), rc(" empty "), rc("\u00e9t\u00e9"), rc("fresh", "-y"), rc("fresh", "--no-interactive"),
  rc("fresh", "--harness", "claude-code"), rc("fresh", "--dry-run"), rc("fresh", "--on-conflict", "bogus"), rc("fresh", "--from", ""),
  rc("fresh", "--compose"), rc("fresh", "--compose", "--plugins", "mine"), rc("fresh", "--compose", "--on-conflict", "skip"), rc("fresh", "--from", "x", "--compose"),
  rc("fresh", "--from-home", "--from-project", "."), rc("fresh", "--plugins", "mine"), rc("fresh", "--resources", ","), rc("fresh", "--resources", " , x"),
  rc("fresh", "--preview"), rc("fresh", "--preview", "--use"), rc("fresh", "--compose", "--preview", "--dry-run"), rc("fresh", "--from-home", "--on-conflict", "prompt"),
  rc("fresh", "--from-home", "--on-conflict", "bogus"), rc("fresh", "--from-home", "--on-conflict", "merge"), rc("fresh", "--from-project", ".", "--on-conflict", "fail"),
  rc("fresh", "--from-home", "--on-conflict", "replace"), rc("fresh", "--from-project", "."), rc("fresh", "--use"), rc("fresh", "--use", "--format", "json"),
  rc("fresh", "--from", "./nowhere"), rc("empty", "--format", "xml"),
  ...colored(["profile", "create", "fresh"]), c(["profile", "create", "fresh", "--no-color"], on("3")),
  ...colored(["profile", "create", "empty"]), ...colored(["profile", "create", "fresh", "--format", "xml"]),
  ...colored(["profile", "create", "fresh", "--preview"]),
];
const profileCreateLib = [
  ...profileCreate,
  rc("work"), rc("work", "--format", "json"), rc("mine"), rc("mine", "--format", "json"), rc("stack"), rc("stack", "--format", "json"),
  rc("stack", "--version", "1.0.0"), rc("stack", "--version", "9.0.0"), rc("work", "--version", "2.0.0"), rc("cat-plugin"), rc("caf\u00e9"),
  rc("mine", "--version", "1.0.0", "--format", "json"),
  ...colored(["profile", "create", "work"]), ...colored(["profile", "create", "mine"]),
  ...colored(["profile", "create", "stack", "--version", "9.0.0"]), ...colored(["profile", "delete", "mine"]),
];
const profileDelete = [
  rd("old-profile"), rd(""), rd("empty"), rd(" empty "), rd("nope", "--format", "xml"), rd("nope", "--format", "json"), rd("nope", "--plugin", "-y"),
  ...colored(["profile", "delete", "nope"]),
];
const profileDeleteLib = [
  ...profileDelete, rd("mine"), rd("work"), rd("stack@1.0.0"), rd(P("MIN")), rd("caf\u00e9"), rd("slug"), rd("mine", "--format", "json"),
];
const pointerRuns = [rc("fresh"), rc("work"), rc("mine"), rc("fresh", "--format", "json"), rd("mine"), rc("fresh", "-y")];
const argvs = {
  nodb: [...pluginCreate, ...profileCreate, ...profileDelete],
  empty: [pc("x"), rc("fresh"), rd("old-profile")],
  lib: [...pluginCreateLib, ...profileCreateLib, ...profileDeleteLib],
  active: pointerRuns,
  dangling: pointerRuns,
  untagged: pointerRuns,
  cleared: pointerRuns,
  blank: pointerRuns,
  claude: [...pointerRuns, pc("x")],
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
      db.exec(def.sql);
      db.close();
    }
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
writeFileSync(join(here, "fixtures", "create-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} create runs`);
