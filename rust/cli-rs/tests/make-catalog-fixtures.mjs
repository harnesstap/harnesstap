// Records `plugin list --remote-only` and `profile list --remote-only` of dist/bin.js, built
// with HT_RELEASE=1, for tests/fixtures.rs (`catalog_runs_match_the_original`), in the format of
// profile-runs.json: each case gets its own HOME under a fixed folder, writes the state's files,
// makes the database with an argv the original rejects when the state has `sql`, then runs the
// argv from HOME/proj with the case's environment changes (`env`, null unsets). The sandbox
// points the catalog at 127.0.0.1:9, a port Node's fetch refuses before any connection; the
// runs on other base URLs (another port, the default host, credentials) need the network off.
// Writes tests/fixtures/catalog-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts), with no network:
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w \
//     node:24 sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-catalog-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-catalog";

const states = {
  nodb: {},
  empty: { sql: "" },
  // ensureCloudAccountAccess reads it (and may refresh a token): handed back.
  accounts: { files: { ".harnesstap/cloud-accounts.json": "{\"accounts\":{}}" } },
  // Catalog settings add sources, orgs or a base URL: handed back.
  registered: { files: { ".harnesstap/config.jsonc": "{\"catalog\":{\"registered\":[{\"org\":\"acme\",\"catalog\":\"internal\"}]}}\n" } },
  connected: { files: { ".harnesstap/config.jsonc": "{\"catalog\":{\"connectedOrgs\":[\"acme\"]}}\n" } },
  // No catalog settings: the defaults.
  "null-catalog": { files: { ".harnesstap/config.jsonc": "{\"catalog\":null}\n" } },
  "bad-config": { files: { ".harnesstap/config.jsonc": "{ not json" } },
  "other-config": { files: { ".harnesstap/config.jsonc": "// settings\n{\"updates\":{\"mode\":\"off\"},}\n" } },
};

const c = (args, env) => (env ? { args, env } : { args });
const plugin = ["plugin", "list", "--remote-only"];
const profile = ["profile", "list", "--remote-only"];
const noProxy = { HTTP_PROXY: null, HTTPS_PROXY: null, http_proxy: null, https_proxy: null, NODE_USE_ENV_PROXY: null };
const both = (extra, env) => [c([...plugin, ...extra], env), c([...profile, ...extra], env)];
const main = [
  ...both([]), ...both(["-s", "react"]), ...both(["--format", "json"]), ...both(["-s", "react", "--format", "json"]),
];
const argvs = {
  nodb: [
    ...main,
    ...both(["-s", ""]), ...both(["-s", "  "]), ...both(["-s", " h\u00e9llo w\u00f6rld "]), ...both(["-s", "a&b=c+d/e?f"]),
    c([...plugin, "--tag", "skills"]), c([...plugin, "--tag", "  ", "-s", "x"]), c([...plugin, "--tag", "a b", "-s", "x", "--format", "json"]),
    ...both(["--format", "xml"]), ...both(["--format", ""]),
    ...both(["--base-url", "http://127.0.0.1:9/"]), ...both(["--base-url", "http://127.0.0.1:6000//", "-s", "x"]),
    c([...plugin, "--base-url", "https://localhost:6697/sub/"]), c([...plugin, "--base-url", "  "]), c([...plugin, "--base-url", ""]),
    c([...plugin, "--base-url", " http://127.0.0.1:9"]),
    ...both(["--base-url", "http://127.0.0.1:8"]), c([...plugin, "--base-url", "https://harnesstap.com"]),
    c([...plugin, "--base-url", "http://u:p@127.0.0.1:9"]), c([...plugin, "--base-url", "not a url"]), c([...plugin, "--base-url", "ftp://127.0.0.1:9"]),
    ...both(["--account", "work"]), c(["plugin", "ls", "--remote-only"]), c(["p", "ls", "--remote-only", "-s", "foundation"]),
    ...both(["--remote", "-s", "x"]), c([...plugin, "--local-only"]), c([...plugin, "--show-id"]),
    ...both(["--interactive", "-s", "x"]), ...both(["--no-interactive", "-s", "x"]),
    ...both([], { HARNESSTAP_CLOUD_URL: null }), ...both(["-s", "x"], { HARNESSTAP_CLOUD_URL: "http://127.0.0.1:7//" }),
    c(plugin, { HARNESSTAP_CLOUD_URL: "  " }), c(plugin, { HARNESSTAP_CLOUD_URL: "http://127.0.0.1:8" }),
    ...both(["-s", "x"], noProxy), ...both(["-s", "x"], { HARNESSTAP_FORCE_WIZARD: "1" }),
    ...both(["-s", "x"], { HARNESSTAP_FORCE_WIZARD: "1", CI: null }), ...both([], { HARNESSTAP_FORCE_WIZARD: "1", CI: null }),
    ...both(["-s", "x"], { NO_COLOR: null, FORCE_COLOR: "1" }), ...both(["--format", "json"], { NO_COLOR: null, FORCE_COLOR: "3" }),
  ],
  empty: main,
  accounts: main,
  registered: main,
  connected: main,
  "null-catalog": main,
  "bad-config": main,
  "other-config": main,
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
  // env takes its -u options before the assignments.
  const entries = Object.entries(extra).sort(([, a], [, b]) => (a === null ? 0 : 1) - (b === null ? 0 : 1));
  const envArgs = entries.flatMap(([k, v]) => (v === null ? ["-u", k] : [`${k}=${v}`]));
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
writeFileSync(join(here, "fixtures", "catalog-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} catalog runs`);
