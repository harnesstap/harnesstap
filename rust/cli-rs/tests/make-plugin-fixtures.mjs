// Records the read-only `plugin` subcommands (`list`, `show`, `versions`, `doctor
// --list-checks`, `why`) of dist/bin.js, built with HT_RELEASE=1, for tests/fixtures.rs
// (`plugin_runs_match_the_original`), in the format of resource-runs.json: each case gets its
// own HOME under a fixed folder, writes the state's files, makes the database with an argv
// the original rejects and runs the state's `sql` on it, then runs the argv from HOME/proj. It
// records the files under HOME and every database row before the argv (paths as $HOME, once
// per state) and, when the argv changed them, after it, with stdout and stderr (ULIDs as
// <id>, times as <ts>). Writes tests/fixtures/plugin-runs.json.
// Record on Linux, as a user who is not root (readdirSync sorts as libuv does, and CI's file
// system is case-sensitive), through rust/run-sandboxed.sh:
//   node rust/cli-rs/tests/make-plugin-fixtures.mjs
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
const BASE = "/tmp/ht-cli-plugin";

const sql = (s) => (s === null ? "NULL" : `'${String(s).replaceAll("'", "''")}'`);
const AT = "2024-01-01T00:00:00.000Z";
const plugin = (id, name, o = {}) => {
  const cols = {
    id, name, version: o.version ?? "1.0.0", org_slug: o.org ?? "", catalog_slug: o.catalog ?? "",
    description: o.description ?? "", tags: JSON.stringify(o.tags ?? []), dirty: o.dirty ? 1 : 0,
    frozen_at: o.frozen ?? null, origin: o.origin ?? "authored", origin_locator: o.locator ?? "",
    default_environment_id: o.env ?? null, upstream_kind: o.upKind ?? "", upstream_ref: o.upRef ?? "",
    upstream_version_at_link: o.upAt ?? "", created_at: AT, updated_at: o.at ?? "2024-05-01T10:00:00.000Z",
  };
  if (o.claude) cols.claude_config = JSON.stringify(o.claude);
  return `INSERT INTO plugins (${Object.keys(cols).join(", ")}) VALUES (${Object.values(cols).map((v) => (typeof v === "number" ? v : sql(v))).join(", ")});`;
};
const res = (id, type, name, o = {}) => `INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, content_hash, created_at, updated_at) VALUES ('${id}', '${type}', ${sql(name)}, '', ${sql(o.content ?? "x")}, ${sql(JSON.stringify(o.metadata ?? {}))}, ${sql(o.source ?? "manual")}, ${sql(o.namespace ?? "")}, '${o.kind ?? "manual"}', ${sql(o.ref ?? "")}, '', '${AT}', '${AT}');`;
const attach = (pid, rid, order) => `INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES ('${pid}', '${rid}', ${order}, 'all');`;

const P = (tag) => `01J0000000000000000PLUG${tag}`;
const R = (tag) => `01J00000000000000000RES${tag}`;
const LONG = "A plugin whose description is far longer than the forty-four columns the table gives it";
const library = [
  "INSERT INTO environments (id, name, created_at, updated_at) VALUES ('01J0000000000000000000ENV1', 'staging', '2024-01-01T00:00:00.000Z', '2024-01-01T00:00:00.000Z');",
  plugin(P("WRK"), "work", { tags: ["profile"], description: LONG }),
  plugin(P("TEM"), "team", { version: "2.0.0", dirty: true, tags: ["team", "core"], description: "Team baseline" }),
  plugin(P("MKT"), "toolkit", { origin: "upstream", locator: "toolkit@market-a", description: "From a marketplace" }),
  plugin(P("GIT"), "gitty", { origin: "upstream", locator: "https://github.com/acme/tools.git" }),
  plugin(P("UPS"), "plain-up", { origin: "upstream" }),
  plugin(P("CA1"), "shared-a", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/shared", version: "1.2.0" }),
  plugin(P("CA2"), "shared-b", { org: "beta", catalog: "public", origin: "catalog", locator: "beta/public/shared", version: "1.0.0" }),
  plugin(P("SL1"), "solo", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/lonely", version: "1.0.0" }),
  plugin(P("SL2"), "solo", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/lonely", version: "1.1.0" }),
  plugin(P("MV1"), "multi", { version: "1.0.0", frozen: "2024-02-01T00:00:00.000Z" }),
  plugin(P("MV2"), "multi", { version: "1.1.0", frozen: "2024-03-01T00:00:00.000Z" }),
  plugin(P("MV3"), "multi", { version: "2.0.0", dirty: true }),
  plugin(P("MV4"), "multi", { version: "dev" }),
  plugin(P("FRK"), "forky", { upKind: "fork", upRef: "team", upAt: "2.0.0" }),
  plugin(P("EXT"), "kid", { upKind: "extends", upRef: "team", upAt: "2.0.0" }),
  plugin(P("ORP"), "orphan", { upKind: "extends", upRef: "missing-parent", upAt: "1.0.0" }),
  plugin(P("ENV"), "envy", { env: "01J0000000000000000000ENV1" }),
  plugin(P("CLD"), "clauded", { claude: { marketplaces: { m: { source: "github", repo: "acme/m" } } } }),
  plugin(P("BAD"), "baddate", { at: "2024-01-01 00:00:00" }),
  // A catalog copy of a local name@version: its id and the name resolve to different rows.
  plugin(P("DPL"), "dupe"),
  plugin(P("DPC"), "dupe", { org: "acme", catalog: "internal", origin: "catalog", env: "01J0000000000000000000ENV1" }),
  plugin(P("UPC"), "X1"),
  plugin(P("PUB"), "pub", { org: "acme", catalog: "internal", origin: "catalog" }),
  plugin(P("MXD"), "mix", { origin: "catalog", org: "acme", catalog: "internal", locator: "acme/internal/mixed", version: "dev" }),
  plugin(P("MXS"), "mix", { origin: "catalog", org: "acme", catalog: "internal", locator: "acme/internal/mixed", version: "1.0.0", env: "01J0000000000000000000ENV1" }),
  plugin(P("MOS"), "mox", { origin: "catalog", org: "acme", catalog: "internal", locator: "acme/internal/moxed", version: "1.0.0", env: "01J0000000000000000000ENV1" }),
  plugin(P("MOD"), "mox", { origin: "catalog", org: "acme", catalog: "internal", locator: "acme/internal/moxed", version: "1.0" }),
  `INSERT INTO plugin_excludes (plugin_id, entry, created_at) VALUES ('${P("EXT")}', 'skill:lint', '${AT}');`,
  res(R("LNT"), "skill", "lint"),
  res(R("DEP"), "skill", "deploy"),
  res(R("STY"), "rule", "style"),
  res(R("MCP"), "mcp_server", "github"),
  res(R("DTE"), "plugin", "team", { metadata: { source_kind: "local", version_constraint: "^2.0.0" }, source: "composition:plugin" }),
  res(R("DTK"), "plugin", "toolkit", { metadata: { source_kind: "marketplace", version_constraint: "" }, namespace: "market-a", kind: "marketplace_link", ref: "toolkit@market-a", source: "composition:plugin" }),
  attach(P("WRK"), R("LNT"), 0), attach(P("WRK"), R("DEP"), 1), attach(P("WRK"), R("STY"), 2), attach(P("WRK"), R("MCP"), 3),
  attach(P("WRK"), R("DTE"), 4), attach(P("WRK"), R("DTK"), 5),
  attach(P("TEM"), R("LNT"), 0), attach(P("TEM"), R("STY"), 1),
  attach(P("EXT"), R("DEP"), 0), attach(P("EXT"), R("MCP"), 1),
].join("\n");

// Names and descriptions whose width the port does not measure.
const unicode = [
  library,
  plugin(P("UNI"), "caf\u00e9", { description: "\u00e9t\u00e9 \u{1f680}" }),
  res(R("UNR"), "skill", "r\u00e9sum\u00e9"),
  attach(P("UNI"), R("UNR"), 0),
].join("\n");

// A plugin installed from an Agent Plugins package: a bare name it does not match makes the
// original read the package's plugin.json.
const pkg = [
  library,
  plugin(P("PKG"), "pkg"),
  "INSERT INTO plugin_install_files (plugin_name, plugin_version, relative_path, content_hash) VALUES ('pkg', '1.0.0', 'plugin.json', 'sha256:0');",
].join("\n");

const states = {
  nodb: {},
  empty: { sql: "" },
  ascii: { sql: library },
  lib: { sql: unicode },
  pkg: { sql: pkg },
  lock: { sql: library, files: { "proj/apm.lock.yaml": "lockfile_version: \"3\"\nroot: work\nplugins: []\n" } },
};
const list = [
  ["plugin", "list"], ["plugin", "ls", "--format", "json"], ["plugin", "list", "--show-id"], ["plugin", "list", "-s", "TEAM"],
  ["plugin", "list", "--search", "  marketplace "], ["plugin", "list", "--search", "zzz"], ["plugin", "list", "--search", "zzz", "--format", "json"],
  ["plugin", "list", "--search", "caf\u00e9", "--format", "json"], ["plugin", "list", "--search", "shared"], ["plugin", "list", "--format", "xml"],
  ["plugin", "list", "--local-only", "--no-interactive"], ["plugin", "list", "--remote"], ["plugin", "list", "--remote-only"],
];
const show = [
  ["plugin", "show", "work"], ["plugin", "show", "work", "--show-id"], ["plugin", "show", "work", "--format", "json"], ["plugin", "show", "team"],
  ["plugin", "show", "team@2.0.0"], ["plugin", "show", "team", "--format", "json"], ["plugin", "show", P("TEM")], ["plugin", "show", P("TEM"), "--format", "json"],
  ["plugin", "show", "toolkit"], ["plugin", "show", "gitty"], ["plugin", "show", "shared"], ["plugin", "show", "shared", "--format", "json"],
  ["plugin", "show", "acme/internal/shared"], ["plugin", "show", "acme/internal/shared@1.2.0", "--format", "json"], ["plugin", "show", "Shared-A"],
  ["plugin", "show", "lonely"], ["plugin", "show", "lonely@1.0.0", "--format", "json"], ["plugin", "show", "multi"], ["plugin", "show", "multi@1.0.0"],
  ["plugin", "show", "forky"], ["plugin", "show", "kid"], ["plugin", "show", "kid", "--format", "json"], ["plugin", "show", "orphan"],
  ["plugin", "show", "caf\u00e9"], ["plugin", "show", "caf\u00e9", "--format", "json"], ["plugin", "show", "envy"], ["plugin", "show", "envy", "--format", "json"],
  ["plugin", "show", "clauded", "--format", "json"], ["plugin", "show", "baddate"],
  ["plugin", "show", "nope"], ["plugin", "show", "nope", "--format", "json"], ["plugin", "show", ""], ["plugin", "show", "Quote\"d"], ["plugin", "show", "a/b"],
  ["plugin", "show", "work", "--format", "xml"], ["plugin", "show"],
  ["plugin", "show", "team@^2.0.0"], ["plugin", "show", "team@^2.0.0", "--format", "json"], ["plugin", "show", P("DPC")],
  ["plugin", "show", P("DPC"), "--format", "json"], ["plugin", "show", "X1"], ["plugin", "show", "acme/internal/pub"], ["plugin", "show", "mixed"], ["plugin", "show", "moxed"],
];
const versions = [
  ["plugin", "versions", "multi"], ["plugin", "versions", "multi", "--format", "json"], ["plugin", "versions", "team"], ["plugin", "versions", "nope"],
  ["plugin", "versions", "nope", "--format", "json"], ["plugin", "versions", "caf\u00e9"], ["plugin", "versions", "multi", "--format", "xml"],
];
const doctor = [
  ["plugin", "doctor", "--list-checks"], ["plugin", "doctor", "--list-checks", "--format", "json"], ["plugin", "doctor", "work", "--list-checks"],
  ["plugin", "doctor", "--list-checks", "--format", "xml"], ["plugin", "doctor", "work"],
];
const why = [
  ["plugin", "why", "base"], ["plugin", "why", "skill:deploy", "--format", "json"], ["plugin", "why", "team", "--root", ""], ["plugin", "why", "team", "--root", "work"],
  ["plugin", "why", "team", "--project", "sub"], ["plugin", "why", "team", "--format", "xml"],
];
const argvs = {
  nodb: [["plugin", "list"], ["plugin", "list", "--format", "json"], ["plugin", "show", "x"], ["plugin", "versions", "x"], ["plugin", "doctor", "--list-checks"], ["plugin", "why", "base"]],
  empty: [["plugin", "list"], ["plugin", "list", "--format", "json"], ["plugin", "show", "x"], ["plugin", "show", "x", "--format", "json"], ["plugin", "versions", "x"], ["plugin", "why", "base"]],
  ascii: [["plugin", "list"], ["plugin", "list", "--show-id"], ["plugin", "list", "--local-only", "--no-interactive"], ["plugin", "show", "work", "--show-id"], ["plugin", "list", "--remote"], ["plugin", "list", "--remote-only", "--format", "json"]],
  lib: [...list, ...show, ...versions, ...doctor, ...why],
  pkg: [["plugin", "show", "nope"], ["plugin", "show", "work"], ["plugin", "show", "lonely"], ["plugin", "list"]],
  lock: [["plugin", "why", "team"], ["plugin", "why", "base", "--project", ".."]],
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

const cases = [];
for (const [state, list] of Object.entries(argvs)) for (const args of list) cases.push({ state, args });

// `--colored-only` (tests/fixtures/plugin-colored-runs.json): every run above under the color
// settings chalk and the `preAction` hook read (stdout is no terminal).
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-plugin-fixtures.mjs --colored-only'
const coloredOnly = process.argv.includes("--colored-only");
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const plain = cases.splice(0, cases.length);
  for (const { state, args } of plain) {
    for (const [env, before = [], after = []] of settings) cases.push({ state, args: [...before, ...args, ...after], env });
  }
}
const results = new Array(cases.length);
const befores = {};
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { state, args, env } = cases[i];
    const def = states[state];
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    const real = realpathSync(home);
    for (const [path, content] of Object.entries(def.files ?? {})) {
      const full = join(home, path);
      mkdirSync(resolve(full, ".."), { recursive: true });
      writeFileSync(full, content);
    }
    if (def.sql !== undefined) {
      await sandboxed(home, ["zzz-setup"]);
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec(def.sql.replaceAll("$HOME", real));
      db.close();
    }
    befores[state] ??= snapshot(home, normHome);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args, env);
    const after = snapshot(home, normAll);
    results[i] = { state, args, ...(env ? { env } : {}), stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (JSON.stringify(after) !== unchanged) results[i].after = after;
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
const file = coloredOnly ? "plugin-colored-runs.json" : "plugin-runs.json";
if (coloredOnly && !results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
writeFileSync(join(here, "fixtures", file), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} runs in ${file}`);
