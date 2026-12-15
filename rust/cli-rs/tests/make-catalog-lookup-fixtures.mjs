// Records the catalog lookups of `apply <name>` (and of a published selector), `profile use`,
// `profile switch`, `plugin pull`, `profile pull`, `mcp`, `auth` and `apply --explain` of dist/bin.js, built with HT_RELEASE=1, for tests/fixtures.rs
// (`catalog_lookup_runs_match_the_original`), in the format of profile-runs.json: each case
// gets its own HOME under a fixed folder, writes the state's files, makes the database with an
// argv the original rejects when the state has `sql`, then runs the argv from HOME/proj with the
// case's environment changes (`env`, null unsets). The sandbox points the catalog at
// 127.0.0.1:9, a port Node's fetch refuses before any connection; the runs on other base URLs
// need the network off. Writes tests/fixtures/catalog-lookup-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts), with no network:
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w \
//     node:24 sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-catalog-lookup-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-catalog-lookup";

const sql = (s) => (s === null ? "NULL" : `'${String(s).replaceAll("'", "''")}'`);
const AT = "2024-01-01T00:00:00.000Z";
const plugin = (id, name, o = {}) => {
  const cols = {
    id, name, version: o.version ?? "1.0.0", org_slug: o.org ?? "", catalog_slug: o.catalog ?? "",
    description: o.description ?? "", tags: JSON.stringify(o.tags ?? ["profile"]), dirty: o.dirty ? 1 : 0,
    frozen_at: o.frozen ?? null, origin: o.origin ?? "authored", origin_locator: o.locator ?? "",
    default_environment_id: o.env ?? null, upstream_kind: o.upKind ?? "", upstream_ref: o.upRef ?? "",
    upstream_version_at_link: o.upAt ?? "", created_at: AT, updated_at: o.at ?? "2024-05-01T10:00:00.000Z",
  };
  return `INSERT INTO plugins (${Object.keys(cols).join(", ")}) VALUES (${Object.values(cols).map((v) => (typeof v === "number" ? v : sql(v))).join(", ")});`;
};
const lib = [
  plugin("01J0000000000000000PROFWRK", "work", { description: "Work profile" }),
  plugin("01J0000000000000000PROFPLN", "plain", { tags: [], description: "Not a profile" }),
  plugin("01J0000000000000000PROFCAT", "catty", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/catty" }),
].join("\n");
const states = {
  nodb: {},
  empty: { sql: "" },
  lib: { sql: lib },
  // ensureCloudAccountAccess reads it (and may refresh a token): handed back.
  accounts: { files: { ".harnesstap/cloud-accounts.json": "{\"accounts\":{}}" } },
  // Catalog settings: handed back.
  registered: { files: { ".harnesstap/config.jsonc": "{\"catalog\":{\"registered\":[{\"org\":\"acme\",\"catalog\":\"internal\"}]}}\n" } },
  "no-public": { files: { ".harnesstap/config.jsonc": "{\"catalog\":{\"publicCatalog\":false}}\n" } },
  "other-config": { files: { ".harnesstap/config.jsonc": "// settings\n{\"updates\":{\"mode\":\"off\"},}\n" } },
  // `mcp install` edits it: handed back.
  apm: { files: { "proj/apm.yml": "name: proj\nversion: 1.0.0\n" } },
};

const c = (args, env) => (env ? { args, env } : { args });
const noProxy = { HTTP_PROXY: null, HTTPS_PROXY: null, http_proxy: null, https_proxy: null, NODE_USE_ENV_PROXY: null };
const names = ["team-base", "my-setup@^1.0.0", " spaced name ", "h\u00e9llo w\u00f6rld", "fatal: nope", "a&b=c"];
const main = [
  c(["apply", "team-base"]), c(["apply", "team-base", "--format", "json"]), c(["profile", "use", "work"]), c(["profile", "switch", "work"]),
  c(["plugin", "pull", "team-base"]), c(["profile", "pull", "team-base"]),
];
// A published selector `apply` installs from the catalog: an org out of the default scope is
// refused before any request, an open catalog org goes on to the download.
const published = [
  c(["apply", "./build/my-pkg"]), c(["apply", "./build/my-pkg", "--format", "json"]), c(["apply", "acme/x"]),
  c(["apply", "acme/internal/x@1.0.0"]), c(["apply", "HARNESSTAP-CLOUD/x"]), c(["apply", "harnessdeck-cloud/default/x"]),
  c(["apply", "caf\u00e9/x"]), c(["apply", "acme/x", "--dry-run"]), c(["apply", "acme/x", "./build/my-pkg"]),
  c(["apply", "acme/x"], { NO_COLOR: null, FORCE_COLOR: "1" }),
];
// The MCP Registry (`HARNESSTAP_MCP_REGISTRY_URL`) and `auth`, refused or with no account.
const color = { NO_COLOR: null, FORCE_COLOR: "1" };
const registry = (url) => ({ HARNESSTAP_MCP_REGISTRY_URL: url });
const network = [
  c(["mcp", "search", "github"]), c(["mcp", "search", " git hub ", "--limit", "5", "--cursor", "a b"]),
  c(["mcp", "search", "x", "--limit", "abc"]), c(["mcp", "search", "x", "--limit", "007"]), c(["mcp", "search", " "]),
  c(["mcp", "search", "x", "--format", "xml"]), c(["mcp", "search", "github"], registry(null)),
  c(["mcp", "search", "github"], registry("http://127.0.0.1:9//")), c(["mcp", "search", "github"], registry("http://127.0.0.1:8")),
  c(["mcp", "list"]), c(["mcp", "list", "--format", "json", "--limit", "0"]), c(["mcp", "list"], color),
  c(["mcp", "show", "io.github.github/github-mcp-server"]), c(["mcp", "show", "a/b@1.0"]), c(["mcp", "show", "x@"]),
  c(["mcp", "show", " "]), c(["mcp", "show", "caf\u00e9 (x)", "--format", "xml"]),
  c(["mcp", "install", "io.github.github/github-mcp-server", "--target", "cursor"]), c(["mcp", "install", "x", "--project", "nope"]),
  c(["mcp", "install", " "]),
  c(["auth", "login"]), c(["auth", "login", "work"]), c(["auth", "login", "--base-url", "http://127.0.0.1:7/"]),
  c(["auth", "login", "--base-url", "http://127.0.0.1:8"]), c(["auth", "login"], { HARNESSTAP_TELEMETRY: "1" }),
  c(["a", "status"]), c(["auth", "status", "--format", "json", "--account", "x"]), c(["auth", "status", "--format", "xml"]),
  c(["auth", "status"], color), c(["auth", "orgs"]), c(["auth", "orgs", "--format", "json"]), c(["auth", "orgs", "--switch", "org-slug"]),
];
const argvs = {
  nodb: [
    ...network,
    ...main,
    ...names.flatMap((n) => [c(["apply", n]), c(["profile", "use", n]), c(["profile", "switch", n]), c(["plugin", "pull", n])]),
    c(["apply", "team-base", "my-overrides"]), c(["apply", "team-base", "acme/internal/x"]), c(["apply", "team-base", "--dry-run", "--project", "."]),
    c(["apply", "team-base", "--harness", "codex"]), c(["apply", "team-base", "--explain"]), c(["install"]),
    c(["apply", "team-base"], { HARNESSTAP_PUBLIC_CATALOG: "0" }), c(["apply", "team-base"], { HARNESSTAP_PUBLIC_CATALOG: " YES " }),
    c(["apply", "team-base"], { HARNESSTAP_CLOUD_URL: null }), c(["apply", "team-base"], { HARNESSTAP_CLOUD_URL: "http://127.0.0.1:8" }),
    c(["apply", "team-base"], { HARNESSTAP_CLOUD_URL: "http://127.0.0.1:6000/" }), c(["apply", "team-base"], noProxy),
    c(["profile", "use", "work", "--no-pull"]), c(["profile", "use", "my profile", "--dry-run"]), c(["profile", "switch", "work", "--no-pull"]),
    c(["profile", "use", "work", "--base-url", "http://127.0.0.1:7/"]), c(["profile", "use", "work", "--base-url", "http://127.0.0.1:8"]),
    c(["profile", "use", "work", "--account", "x"]), c(["profile", "use", "work", "--format", "json"]), c(["profile", "use", "work", "--format", "xml"]),
    c(["profile", "use", "work", "--on-conflict", "replace"]), c(["profile", "use", "empty"]), c(["profile", "use", "acme/default/work"]),
    c(["profile", "use", "work", "--harness", "claude-code,cursor"]), c(["profile", "use", "work"], { HARNESSTAP_PUBLIC_CATALOG: "false" }),
    c(["plugin", "pull", "team-base", "--format", "json"]), c(["plugin", "pull", "team-base", "--format", "xml"]),
    c(["plugin", "pull", "team-base", "--org", "acme"]), c(["plugin", "pull", "team-base", "--base-url", "http://127.0.0.1:9//"]),
    c(["plugin", "pull", "acme/internal/x"]), c(["plugin", "pull", "x.ap.json"]), c(["plugin", "pull", "team-base"], { HARNESSTAP_PUBLIC_CATALOG: "no" }),
    c(["profile", "pull", "harnesstap-cloud/default/work@1.0.0"]), c(["plugin", "pull", "team-base", "--as", "mine"]),
    c(["apply", "team-base"], { NO_COLOR: null, FORCE_COLOR: "1" }), c(["plugin", "pull", "team-base"], { NO_COLOR: null, FORCE_COLOR: "1" }),
    c(["profile", "use", "work"], { NO_COLOR: null, FORCE_COLOR: "3" }), ...published,
  ],
  empty: main,
  lib: [
    ...main, c(["profile", "use", "plain"]), c(["profile", "use", "catty"]), c(["apply", "work"]), c(["apply", "work", "team-base"]),
    c(["plugin", "pull", "work"]), c(["profile", "use", "work", "--no-pull"]), ...published,
  ],
  accounts: [...main, ...published, c(["auth", "status"]), c(["auth", "orgs"]), c(["auth", "login"]), c(["mcp", "list"])],
  registered: [...main, ...published],
  "no-public": [...main, c(["apply", "acme/x"])],
  "other-config": [...main, c(["auth", "login"])],
  apm: [c(["mcp", "install", "x"])],
};
const pull = (...args) => ["profile", "pull", ...args];
const work = "harnesstap-cloud/default/work";
// Recorded after the runs above, so theirs keep their places.
const tail = [
  // `apply <name> --explain`: the errors before the resolution, then the explanation (handed back).
  ...[
    c(["apply", "my-setup", "--explain"]), c(["apply", "my-setup", "--explain", "--format", "json"]),
    c(["apply", "acme/x", "--explain"]), c(["apply", "my-setup", "--explain"], noProxy),
    c(["apply", "my-setup", "--explain"], { HARNESSTAP_CLOUD_URL: "http://127.0.0.1:8" }),
    c(["apply", "my-setup", "--explain"], { HARNESSTAP_TELEMETRY: "1" }),
  ].map((one) => ({ state: "nodb", ...one })),
  { state: "lib", ...c(["apply", "work", "--explain"]) },
  // Pulls of a published selector.
  ...[
    c(pull(work)), c(["plugin", "pull", "HARNESSTAP-CLOUD/internal/caf\u00e9 x@^1.0.0"]), c(pull("harnessdeck-cloud/default/x@1.0.0", "--format", "json")),
    c(pull(work, "--as", "mine")), c(pull(work, "--account", "x")), c(pull(work, "--base-url", "http://127.0.0.1:7/")),
    c(pull(work), noProxy), c(pull(work), { HARNESSTAP_PUBLIC_CATALOG: "0" }), c(pull("acme/internal/x@1.0.0")),
    c(pull(work), color), c(pull(work, "--version", "1.0.0")), c(pull(work, "--format", "xml")),
    c(pull(work), { HARNESSTAP_CLOUD_URL: "http://127.0.0.1:8" }), c(pull(work), { HARNESSTAP_CLOUD_URL: null }),
  ].map((one) => ({ state: "nodb", ...one })),
  ...["empty", "lib", "accounts", "registered", "no-public"].map((state) => ({ state, ...c(pull(work)) })),
  { state: "lib", ...c(pull("harnesstap-cloud/default/other")) },
];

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
cases.push(...tail);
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
writeFileSync(join(here, "fixtures", "catalog-lookup-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} catalog lookup runs`);
