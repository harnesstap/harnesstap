// Records `ht apply <plugin export path>` of dist/bin.js, built with HT_RELEASE=1, for
// tests/fixtures.rs (`apply_export_runs_match_the_original`), in the format of history-runs.json:
// each case gets its own HOME under a fixed folder, writes the state's files, makes the database
// with an argv the original rejects when the state has `sql`, then runs the argv from HOME/proj.
// The paths are `.zip`, `.ap.json` and `plugin.json` exports that `loadVerifiedPackageFiles`
// cannot read (missing, a folder, not a zip, not an envelope, not a package), next to ones it
// reads. It records the files under HOME and every database row before the argv (paths as
// $HOME, once per state) and, when the argv changed them, after it, with stdout and stderr
// (ULIDs as <id>, times as <ts>). Writes tests/fixtures/apply-export-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts), with no network:
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w \
//     node:24 sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-apply-export-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-apply-export";

const AT = "2024-01-01T00:00:00.000Z";
const plugin = (id, name) =>
  `INSERT INTO plugins (id, name, version, description, tags, created_at, updated_at) VALUES ('${id}', '${name}', '1.0.0', '', '[]', '${AT}', '${AT}');`;
const manifest = JSON.stringify({ name: "my-pkg", version: "1.0.0", description: "A package" });
const exports = {
  "proj/dist/not-a.zip": "not a zip\n",
  "proj/dist/folder.zip/x": "x\n",
  "proj/bad.ap.json": "{",
  "proj/empty.ap.json": "{}\n",
  "proj/loose/plugin.json": manifest,
  "proj/pkg/plugin.json": manifest,
  "proj/bare/README.md": "no manifest\n",
};

const states = {
  nodb: {},
  lib: { sql: () => plugin("01J0000000000000000PLUGMIN", "mine") },
  files: { files: exports, sql: () => plugin("01J0000000000000000PLUGMIN", "mine") },
};

const c = (args, env) => (env ? { args, env } : { args });
const a = (...rest) => c(["apply", ...rest]);
const missing = [
  a("./dist/my-pkg-1.0.0.zip"), a("./dist/my-pkg-1.0.0.zip", "--format", "json"), a("dist/x.ZIP"), a("./dist/my-pkg-1.0.0.zip", "--dry-run"),
  a("missing.ap.json"), a("./sub/plugin.json"), a("/nowhere/x.zip"), a("~/x.zip"), a("./caf\u00e9.zip"), a("fatal: x.zip"),
  a("./dist/my-pkg-1.0.0.zip", "mine"), a("./dist/my-pkg-1.0.0.zip", "--project", ".."),
  a("./dist/my-pkg-1.0.0.zip", "--explain"), c(["apply", "./dist/my-pkg-1.0.0.zip"], { NO_COLOR: null, FORCE_COLOR: "1" }),
];
const argvs = {
  nodb: missing,
  lib: missing,
  files: [
    a("./dist/not-a.zip"), a("./dist/folder.zip"), a("bad.ap.json"), a("empty.ap.json"), a("./loose/plugin.json"),
    // Not `./pkg` itself: `isPluginPackageDirectory` of a relative path reads the process's folder,
    // which the Rust test host does not share.
    a("./pkg/plugin.json"), a("./bare"), a("./dist/my-pkg-1.0.0.zip"), a("./dist/not-a.zip", "--format", "json"),
  ],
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
writeFileSync(join(here, "fixtures", "apply-export-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} apply export runs`);
