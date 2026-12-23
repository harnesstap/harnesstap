// Records the refusals of `environment edit`, `create` and `use`, `plugin catalog register`,
// `plugin pull`, `profile pull`, `profile use` and `use` that come before any write, network
// call or prompt, of dist/bin.js built with HT_RELEASE=1, for tests/fixtures.rs
// (`refusal_runs_match_the_original`), in the format of profile-runs.json: each case gets its
// own HOME under a fixed folder, writes the state's files, makes the database with an argv the
// original rejects and runs the state's `sql` on it, then runs the argv from HOME/proj with the
// case's environment changes (`env`, null unsets; the colored and telemetry runs). It records the
// files under HOME and every database row before the argv (paths as $HOME, once per state) and,
// when the argv changed them, after it, with stdout and stderr (ULIDs as <id>, times as <ts>).
// Writes tests/fixtures/refusal-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-refusal-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-refusals";

const sql = (s) => (s === null ? "NULL" : `'${String(s).replaceAll("'", "''")}'`);
const AT = "2024-01-01T00:00:00.000Z";
const plugin = (id, name, o = {}) => {
  const cols = {
    id, name, version: o.version ?? "1.0.0", org_slug: o.org ?? "", catalog_slug: o.catalog ?? "",
    description: "", tags: JSON.stringify(o.tags ?? []), dirty: 0, frozen_at: null,
    origin: o.origin ?? "authored", origin_locator: o.locator ?? "", default_environment_id: null,
    upstream_kind: "", upstream_ref: "", upstream_version_at_link: "", created_at: AT, updated_at: AT,
  };
  return `INSERT INTO plugins (${Object.keys(cols).join(", ")}) VALUES (${Object.values(cols).map((v) => (typeof v === "number" ? v : sql(v))).join(", ")});`;
};
const environment = (id, name) =>
  `INSERT INTO environments (id, name, description, created_at, updated_at) VALUES ('${id}', ${sql(name)}, '', '${AT}', '${AT}');`;

const P = (tag) => `01J0000000000000000PLUG${tag}`;
const library = [
  plugin(P("MIN"), "mine"),
  plugin(P("WRK"), "work", { tags: ["profile"] }),
  plugin(P("CAT"), "cat-plugin", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/slug" }),
  plugin(P("UNI"), "caf\u00e9", { tags: ["profile"] }),
  // Two ids that share a prefix: `01J0` is ambiguous.
  environment("01J00000000000000000ENVAAA", "staging"),
  environment("01J00000000000000000ENVBBB", "caf\u00e9"),
].join("\n");
// A plugin installed from an Agent Plugins package: a bare name it does not match makes
// findLocalPluginBySelector read the package's plugin.json.
const pkg = [
  library,
  plugin(P("PKG"), "pkg"),
  "INSERT INTO plugin_install_files (plugin_name, plugin_version, relative_path, content_hash) VALUES ('pkg', '1.0.0', 'plugin.json', 'sha256:0');",
].join("\n");
const manifest = "name: proj\nversion: 1.0.0\n";

const states = {
  nodb: {},
  empty: { sql: "" },
  lib: { sql: library },
  pkg: { sql: pkg },
  // apm.yml in the project, a broken one, and one in a parent folder (HOME).
  apm: { files: { "proj/apm.yml": manifest } },
  apmbad: { files: { "proj/apm.yml": "name: [unclosed\n" } },
  apmup: { files: { "apm.yml": manifest } },
};

const c = (args, env) => (env ? { args, env } : { args });
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const colored = (args) => [c(args, on("1")), c(args, on("3")), c(args, { NO_COLOR: "1", FORCE_COLOR: "3" })];
const env = (...rest) => c(["environment", ...rest]);
const environments = [
  env("edit", "nope", "--secret", "K:env:V"), env("edit", "nope", "--var", "A=1"), env("edit", "nope"),
  env("edit"), env("edit", "--var", "A=1"), env("edit", ""), env("edit", "", "--var", "A=1"),
  env("edit", "staging", "--var", "A=1"), env("edit", "staging"), env("edit", "01J0", "--var", "A=1"),
  env("edit", "nope", "--secret", "bad"), env("edit", "nope", "--secret", "K:bogus:r"), env("edit", "nope", "--secret", ":env:r"),
  env("edit", "nope", "--secret", "K::r"), env("edit", "nope", "--secret", "K:keychain:a:b"), env("edit", "nope", "--secret", "K:env:V", "--secret", "bad"),
  env("edit", "nope", "--format", "xml"), env("edit", "nope", "--format", "json"), env("edit", "nope", "--unset-model"),
  env("edit", "nope", "--model", "m"), env("edit", "fatal: x", "--var", "A=1"), env("edit", "caf\u00e9", "--var", "A=1"), env("edit", "e\u0301", "--var", "A=1"),
  env("create", "work", "--from-plugin", "nope"), env("create", "work", "--from-plugin", "nope", "--bind"),
  env("create", "work", "--from-plugin", "mine,nope"), env("create", "work", "--from-plugin", "mine", "--from-plugin", " nope "),
  env("create", "work", "--from-plugin", " , "), env("create", "work", "--blank", "--from-plugin", "nope"),
  env("create", "work", "--from-project", ".", "--from-plugin", "x"), env("create", "work", "--blank", "--from-project", "."),
  env("create", "work", "--from-plugin", "mine"), env("create", "staging", "--from-plugin", "nope"),
  env("create", "staging", "--from-plugin", "nope", "--dry-run"), env("create", "work"), env("create", "work", "--blank"),
  env("create", "work", "--from-plugin", "nope", "--interactive"), env("create", "work", "--from-plugin", "nope", "--format", "xml"),
  env("create", "work", "--from-plugin", "UNIQUE constraint failed"), env("create", "work", "--from-plugin", "acme/internal/slug"),
  env("use", "nope"), env("use", "staging"), env("use", "01J0"), env("use", ""), env("use", "nope", "--format", "xml"),
  env("use", "nope", "--local"), env("use", "nope", "--format", "json"), env("use", "fatal: x"),
  ...colored(["environment", "use", "nope"]), ...colored(["environment", "edit", "nope", "--var", "A=1"]),
];
const reg = (...rest) => c(["plugin", "catalog", "register", ...rest]);
const register = [
  reg("acme/default"), reg(""), reg("a b"), reg("a/b/c"), reg("x@acme/default"), reg("acme/default", "--account", "a/b"),
  reg("acme/default", "--account", "a"), reg("a/ "), reg(" @acme/default"), reg("@acme/default"), reg("acme/default", "--format", "xml"),
  reg("acme/default", "--format", "json"), reg("caf\u00e9"), reg("acme//default"),
  c(["plugin", "catalog", "register", "acme/default"], { HARNESSTAP_TELEMETRY: "1" }),
  ...colored(["plugin", "catalog", "register", "a b"]),
  ...[["auto-update"], ["auto-update", "--mode", "off"], ["catalog", "list"], ["catalog", "registered"], ["catalog", "disconnect", "org", "acme"], ["catalog", "disconnect", "plugin", "a/b/c"],
    ["catalog", "unregister", "acme/default", "--format", "json"], ["catalog", "bindings", "nope", "--add", "a/b"]].map((rest) => c(["plugin", ...rest])),
];
const pulls = ["acme/library", "org/plugin-name", "", " ", "a/b/c/d", "a/b/@1", "a/b/c@", "@x", "x@", "acme/default/ok", "nope"].flatMap((s) => [
  c(["plugin", "pull", s]), c(["profile", "pull", s]),
]);
const pull = [
  ...pulls, c(["plugin", "pull", "acme/library", "--format", "xml"]), c(["plugin", "pull", "acme/library", "--format", "json"]),
  c(["plugin", "pull", "acme/library", "--org", "acme"]), c(["profile", "pull", "a/b", "--as", "x"]),
  ...colored(["plugin", "pull", "acme/library"]), ...colored(["profile", "pull", "acme/library"]),
];
const use = (...rest) => c(["profile", "use", ...rest]);
const profileUse = [
  use(""), use(), use("", "--profile", "dev"), use("", "--project", "~"), use("", "--project", " ."), use("", "--format", "json"),
  use("work", "--dry-run"), use("nope", "--dry-run"), use("nope", "--no-pull"), use("a b", "--dry-run"), use("caf\u00e9", "--no-pull"),
  use("nope"), use("empty", "--dry-run"), use("nope", "--dry-run", "--on-conflict", "skip"), use("nope", "--dry-run", "--format", "xml"),
  use("nope", "--dry-run", "--format", "json"), use("fatal: x", "--dry-run"), use("mine", "--dry-run"), use("slug", "--dry-run"),
  use("acme/internal/slug", "--dry-run"), use("acme/internal/nope", "--dry-run"),
  ...colored(["profile", "use", "nope", "--dry-run"]), ...colored(["profile", "use", ""]),
];
const top = [
  c(["use"]), c(["use", "--list"]), c(["use", "--profile", "dev"]), c(["use", "--profile", "empty"]), c(["use", "--list", "--profile", "empty"]),
  c(["use", "--format", "xml"]), c(["use", "--format", "json"]), c(["use", "--project", "sub"]), c(["use", "--dry-run", "--profile", "prod"]),
  ...colored(["use"]),
];
const project = [use(""), use("", "--profile", "dev"), c(["use"]), c(["use", "--list"])];
const argvs = {
  nodb: [...environments, ...register, ...pull, ...profileUse, ...top],
  empty: [...environments, ...register, ...pull.slice(0, 4), ...profileUse, ...top],
  lib: [...environments, ...profileUse],
  pkg: [use("nope", "--dry-run"), use("pkg", "--dry-run")],
  apm: project,
  apmbad: project,
  apmup: project,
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
writeFileSync(join(here, "fixtures", "refusal-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} refusal runs`);
