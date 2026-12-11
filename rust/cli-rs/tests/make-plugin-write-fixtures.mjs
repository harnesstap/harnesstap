// Records the "Plugin not found" refusal of the writing `plugin` subcommands (`edit`, `publish`,
// `cut`, `fork`, `rollback`, `diff`, `doctor <name>`) and of `profile publish` of dist/bin.js,
// built with HT_RELEASE=1, for tests/fixtures.rs (`plugin_write_runs_match_the_original`), in the
// format of profile-runs.json: each case gets its own HOME under a fixed folder, writes the
// state's files, makes the database with an argv the original rejects and runs the state's `sql`
// on it, then runs the argv from HOME/proj with the case's environment changes (`env`, null
// unsets; the colored runs). It records the files under HOME and every database row before the
// argv (paths as $HOME, once per state) and, when the argv changed them, after it, with stdout
// and stderr (ULIDs as <id>, times as <ts>). Writes tests/fixtures/plugin-write-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-plugin-write-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-plugin-write";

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
  plugin(P("MIN"), "mine"),
  plugin(P("WRK"), "work", { tags: ["profile"] }),
  plugin(P("ST1"), "stack", { version: "1.0.0", frozen: "2024-02-01T00:00:00.000Z" }),
  plugin(P("ST2"), "stack", { version: "1.1.0" }),
  // Found by resolvePluginSelector and findLocalPluginBySelector through its catalog slug only.
  plugin(P("CAT"), "cat-plugin", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/slug" }),
  plugin(P("UNI"), "caf\u00e9"),
].join("\n");
// A plugin installed from an Agent Plugins package: a bare name it does not match makes
// findLocalPluginBySelector read the package's plugin.json.
const pkg = [
  library,
  plugin(P("PKG"), "pkg"),
  "INSERT INTO plugin_install_files (plugin_name, plugin_version, relative_path, content_hash) VALUES ('pkg', '1.0.0', 'plugin.json', 'sha256:0');",
].join("\n");

const states = {
  nodb: {},
  empty: { sql: "" },
  lib: { sql: library, files: { "proj/bundle/plugin.json": "{}\n", "proj/file.txt": "x\n" } },
  pkg: { sql: pkg },
};

const c = (args, env) => (env ? { args, env } : { args });
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const colored = (args) => [c(args, on("1")), c(args, on("3")), c(args, { NO_COLOR: "1", FORCE_COLOR: "3" })];
// Names: missing ones (with a NBSP, a decomposed é, an empty one) and ones the library holds.
const missing = ["nope", "a\u00a0b", "e\u0301", "", "nope@1.0.0", "01J0000000000000000PLUGZZZ", "acme/internal/nope"];
const found = ["mine", "stack", "stack@1.0.0", "stack@^1.0.0", P("MIN"), "slug", "acme/internal/slug", "caf\u00e9"];
const perName = (names) => names.flatMap((n) => [
  c(["plugin", "edit", n, "--add", "x", "--type", "skill"]),
  c(["plugin", "edit", n]),
  c(["plugin", "publish", n]),
  c(["plugin", "cut", n, "--version", "9.0.0"]),
  c(["plugin", "fork", n]),
  c(["plugin", "rollback", n, "--to", "1.0.0"]),
  c(["plugin", "diff", n, "other"]),
  c(["plugin", "doctor", n]),
  c(["profile", "publish", n]),
]);
const edit = (...rest) => c(["plugin", "edit", "nope", ...rest]);
const checks = [
  // What edit checks before its lookup.
  edit("--add", "x"), edit("--remove", "x", "--type", "plugin_pin"), edit("--add", "x", "--type", "plugin"),
  edit("--add", "x", "--type", ""), edit("--add", "x", "--type", "bogus"), edit("--type", "skill"), edit("--type", "plugin"),
  edit("--apply", "m.json"), edit("--apply", ""), edit("--environment", "e"), edit("--clear-environment"),
  edit("--environment", "e", "--clear-environment"), edit("--profile"), edit("--no-profile"), edit("--hide", "skill:x"),
  edit("--unhide", "skill:x"), edit("--add", "x", "--format", "xml"), edit("--format", "json"), edit("--dry-run", "--add", "x"),
  c(["plugin", "edit"]), c(["plugin", "edit", "--add", "x"]),
  // Formats, extra arguments and options.
  c(["plugin", "publish", "nope", "--format", "xml"]), c(["plugin", "publish", "nope", "acme/default", "--version", "1.0.0", "--account", "a"]),
  c(["plugin", "publish", "plan", "nope"]),
  c(["plugin", "cut", "nope", "--version", "1.0.0", "--format", "xml"]), c(["plugin", "cut", "nope", "--version", "1.0.0", "--format", "json"]),
  c(["plugin", "fork", "nope", "--as", "x", "--format", "xml"]), c(["plugin", "fork", "nope", "--format", "json"]),
  c(["plugin", "rollback", "nope", "--to", "1.0.0", "--format", "xml"]), c(["plugin", "rollback", "nope", "--to", "1.0.0", "-y"]),
  c(["plugin", "diff", "nope", "mine", "--format", "xml"]), c(["plugin", "diff", "nope", "mine", "--format", "json"]),
  c(["plugin", "diff", "x.AP.json", "mine"]), c(["plugin", "diff", "bundle", "mine"]), c(["plugin", "diff", "file.txt", "mine"]),
  c(["plugin", "diff", "mine", "nope"]),
  c(["plugin", "doctor", "nope", "--format", "xml"]), c(["plugin", "doctor", "nope", "--format", "json"]),
  c(["plugin", "doctor", "nope", "--check", "empty-plugin"]), c(["plugin", "doctor"]),
  c(["profile", "publish", "nope", "--org", "acme", "--catalog", "default"]), c(["profile", "publish", "nope", "--format", "xml"]),
  ...colored(["plugin", "publish", "nope"]), ...colored(["plugin", "edit", "nope", "--add", "x"]), ...colored(["plugin", "fork", "nope"]),
  ...colored(["profile", "publish", "nope"]),
];
const argvs = {
  nodb: [...perName(["nope", ""]), c(["plugin", "doctor", "nope", "--format", "xml"]), c(["plugin", "edit", "nope", "--format", "xml"])],
  empty: perName(["nope"]),
  lib: [...perName([...missing, ...found]), ...checks],
  pkg: [...perName(["nope", "pkg"])],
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
writeFileSync(join(here, "fixtures", "plugin-write-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} plugin write runs`);
