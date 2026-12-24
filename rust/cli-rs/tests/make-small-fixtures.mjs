// Records `notifications`, `github status` and `logout`, `auth logout`, `open` and `doctor` of
// dist/bin.js, built with HT_RELEASE=1, for tests/fixtures.rs
// (`small_runs_match_the_original`), the way make-create-fixtures.mjs does (states, runs and
// `after`, recorded in the same container). `gh` and the file opener are the fakes this script
// writes to TOOLS, or missing: a run never reaches the real ones. Every token is made up.
// Writes tests/fixtures/small-runs.json.
import { execFile } from "node:child_process";
import { chmodSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-small";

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
const N = (tag) => `01J0000000000000000NTFY${tag}`;
const note = (tag, o = {}) => {
  const cols = {
    id: N(tag), kind: o.kind ?? "update_available", title: o.title ?? `mine ${tag} is available`, body: o.body ?? "",
    plugin_name: "mine", payload: o.payload ?? JSON.stringify({ version: tag }), created_at: o.at ?? AT, read_at: o.read ?? null,
  };
  return `INSERT INTO notifications (${Object.keys(cols).join(", ")}) VALUES (${Object.values(cols).map(sql).join(", ")});`;
};
const project = (id, path) => `INSERT INTO projects (id, local_id, local_path, created_at) VALUES (${sql(id)}, ${sql(id)}, ${sql(path)}, ${sql(AT)});`;
// A library in use: an active profile, plugins, and projects in and out of HOME.
const library = [
  plugin(P("MIN"), "mine", { tags: ["a"] }), plugin(P("WRK"), "work", { tags: ["profile"] }),
  project("p1", "/usr/share"), project("p2", ""),
].join("\n");
const read = "2024-03-01T00:00:00.000Z";
const notes = [
  note("AAA", { body: "Run ht plugin update mine" }), note("BBB", { at: "2024-01-01T00:00:00.000Z" }),
  note("CCC", { at: "2025-06-30T23:59:59.999Z", kind: "check_failed", title: "caf\u00e9 \u65e5\u672c", body: "two\nlines", payload: "[1]" }),
  note("DDD", { at: "2025-07-01T12:30:00.000Z", read, payload: '{"b":1.50,"10":"x","2":null,"n":{"k":[1e21]}}' }),
  note("EEE", { at: "2023-01-02T03:04:05.678Z", read, payload: '"text"' }),
].join("\n");
const active = { ".harnesstap/active-profile.json": `${JSON.stringify({ name: "work" }, null, 2)}\n` };
const session = (o) => ({ ...active, ".harnesstap/github-session.json": typeof o === "string" ? o
  : JSON.stringify({ clientId: "client-1", accessToken: "fake-access", ...o }, null, 2) });
const accounts = (o) => ({ ...active, ".harnesstap/cloud-accounts.json": typeof o === "string" ? o : JSON.stringify(o, null, 2) });
const account = (o = {}) => ({ cloudBaseUrl: "http://127.0.0.1:9", scopes: ["a"], accessToken: "fake-access", accessTokenExpiresAt: 1.5, ...o });
const openable = { ...active, "proj/a.md": "x", "notes/b c.md": "x" };

const states = {
  nodb: {},
  lib: { sql: `${library}\n${notes}`, files: openable },
  allread: { sql: `${library}\n${note("AAA", { read })}`, files: active },
  one: { sql: `${library}\n${note("AAA")}`, files: active },
  odd: { sql: `${library}\n${note("AAA", { at: "yesterday" })}`, files: active },
  session: { files: session({ login: "octo", name: "Octo Cat", userId: 1 }) },
  sessionLater: { files: session({ login: "octo", accessTokenExpiresAt: 4102444800, refreshToken: "fake-refresh" }) },
  sessionBare: { files: session({}) },
  sessionEmpty: { files: session({ login: "", name: null, clientId: "" }) },
  sessionOdd: { files: session({ login: 7 }) },
  expired: { files: session({ login: "octo", accessTokenExpiresAt: 1 }) },
  expiredRefresh: { files: session({ login: "octo", accessTokenExpiresAt: 1, refreshToken: "fake-refresh" }) },
  sessionBroken: { files: session("{") },
  sessionNoToken: { files: session({ accessToken: "" }) },
  accounts: { files: accounts({ default_account: "me", accounts: { zed: account(), 10: account(), me: account({ userEmail: "caf\u00e9" }), 2: account() }, extra: [1] }) },
  accountsRefresh: { files: accounts({ default_account: "me", accounts: { me: account({ refreshToken: "fake-refresh" }), zed: account() } }) },
  accountsNoDefault: { files: accounts({ accounts: { me: account() } }) },
  accountsNullDefault: { files: accounts({ default_account: null, accounts: { me: account({ refreshToken: "" }) } }) },
  accountsGone: { files: accounts({ default_account: "me" }) },
  accountsNull: { files: accounts("null") },
  accountsNumber: { files: accounts("5") },
  accountsArray: { files: accounts("[1]") },
  accountsText: { files: accounts({ default_account: "me", accounts: "x" }) },
  accountsBroken: { files: accounts("{ \"accounts\": ") },
  harnesses: { sql: `${library}\nINSERT INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', '["codex","claude-code","codex"]', ${sql(AT)});`,
    files: { ...active, ".claude/settings.json": "{}", ".codex/config.toml": "", ".cursor/mcp.json": "{}", "proj/.claude/settings.json": "{}" } },
};

// Fakes, and an empty folder for "not installed". The tests make the same ones.
const TOOLS = "/tmp/ht-cli-small-tools";
const tools = { gh: "#!/bin/sh\n[ \"$*\" = 'auth token' ] && echo fake-gh-token\n", ghout: "#!/bin/sh\nexit 1\n", opener: "#!/bin/sh\nexit 0\n" };
const files = { "gh/gh": tools.gh, "ghout/gh": tools.ghout, "opener/xdg-open": tools.opener, "opener/open": tools.opener };
rmSync(TOOLS, { recursive: true, force: true });
mkdirSync(join(TOOLS, "none"), { recursive: true });
for (const [path, text] of Object.entries(files)) {
  mkdirSync(resolve(TOOLS, path, ".."), { recursive: true });
  writeFileSync(join(TOOLS, path), text);
  chmodSync(join(TOOLS, path), 0o755);
}
const NONE = { PATH: `${TOOLS}/none` };
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const c = (args, env) => (env ? { args, env } : { args });
const n = (...args) => c(["notifications", ...args]);
const colored = (args, env = {}) => [c(args, { ...env, ...on("1") }), c(args, { ...env, ...on("3") })];

const notifications = [
  n(), n("--all"), n("-a", "--limit", "2"), n("--limit", "1"), n("--limit", "0"), n("--limit", "x"), n("--limit", ""), n("--limit", "1.5"), n("--limit", "0x2"),
  n("--limit", "9999"), n("--limit", "1e400"), n("--format", "json"), n("--all", "--format", "json"), n("--format", "xml"), n("--format", "xml", "--limit", "0"), n("extra"),
  n("list"), n("list", "--all"), n("--all", "list"), n("list", "--limit", "1"), n("list", "--limit", "1", "--format", "json"), n("--format", "json", "list", "--limit", "0"),
  n("read"), n("read", ""), n("read", N("AAA")), n("read", N("AAA"), "--format", "json"), n("read", N("DDD")), n("read", N("DDD"), "--format", "json"), n("read", "nope"),
  n("read", "nope", "--format", "json"), n("read", "nope", "--format", "xml"), n("read", N("AAA"), "--all"), n("read", "--all"), n("read", "-a", "--format", "json"),
  n("--all", "read"), n("prune"), n("prune", "--older-than", ""), n("prune", "--older-than", "12"), n("prune", "--older-than", "0d"), n("prune", "--older-than", "1h"),
  n("prune", "--older-than", "1h", "--format", "json"), n("prune", "--older-than", "1H", "-y"), n("prune", "--older-than", " 2 w ", "--yes"), n("prune", "--older-than", "1d", "--yes", "--format", "json"),
  n("prune", "--older-than", "999w", "--yes"), n("prune", "--older-than", "999w", "--format", "json"), n("prune", "--older-than", "9999999w", "--yes"), n("prune", "--older-than", "99999999999w", "--yes"), n("prune", "--older-than", "99999999999w", "--format", "json"), n("prune", "--older-than", "1d", "--format", "xml", "--yes"),
  ...colored(["notifications"]), ...colored(["notifications", "--all"]), ...colored(["notifications", "read", "--all"]), ...colored(["notifications", "read", "nope"]),
  ...colored(["notifications", "prune", "--older-than", "1h", "--yes"]), ...colored(["notifications", "prune", "--older-than", "999w"]),
];
const gs = (env, ...args) => c(["github", "status", ...args], { ...NONE, ...env });
const github = [
  gs({}), gs({}, "--format", "json"), gs({}, "--format", "xml"), gs({ GH_TOKEN: "fake-env" }), gs({ GH_TOKEN: "fake-env" }, "--format", "json"),
  gs({ HARNESSTAP_GITHUB_TOKEN: "fake-env", GH_TOKEN: "x" }, "--format", "json"), gs({ GH_TOKEN: " ", GITHUB_TOKEN: "fake-env" }, "--format", "json"),
  gs({ PATH: `${TOOLS}/gh` }), gs({ PATH: `${TOOLS}/gh` }, "--format", "json"), gs({ PATH: `${TOOLS}/ghout` }, "--format", "json"),
  gs({ HARNESSTAP_GITHUB_APP_CLIENT_ID: " mine " }, "--format", "json"), gs({ HARNESSTAP_GITHUB_APP_CLIENT_SECRET: "fake-secret" }, "--format", "json"),
  ...colored(["github", "status"], NONE), c(["github", "logout"]), ...colored(["github", "logout"]),
];
const lo = (...args) => c(["auth", "logout", ...args]);
const logout = [lo(), lo("--account", "me"), lo("--account", "zed"), lo("--account", "10"), lo("--account", "nope"), lo("--account", ""), lo("--account", "toString"), ...colored(["auth", "logout"])];
const o = (...args) => c(["open", ...args], NONE);
const opener = { PATH: `${TOOLS}/opener` };
const open = [
  c(["open"]), c(["open", " "]), c(["open", "--format", "xml"]), o("nowhere"), o(" nowhere "), o("nowhere", "--format", "json"), o("nowhere", "--format", "xml"), o("/usr/bin/perl"), o("/dev/null"), o("/usr/bin/../bin/perl"),
  o("."), o(".", "--format", "json"), o(".", "--format", "xml"), o("~"), o("~/"), o("~/nowhere"), o("~root"), o("/usr/share"), o("/usr"),
  ...[["."], ["~"], [".", "--format", "json"], [".", "--format", "xml"], ["/usr/share"]].map((a) => c(["open", ...a], opener)),
  ...colored(["open", "."], opener), ...colored(["open", "nowhere"], opener), ...colored(["open"]),
];
const openLib = [...open, o("a.md"), o("a.md/"), o("../notes/b c.md"), o("~/notes/b c.md", "--format", "json"), o(" a.md "), c(["open", "a.md"], opener)];
const d = (...args) => c(["doctor", ...args]);
const doctor = [d(), d("--format", "json"), d("--format", "human"), d("--format", "xml"), d("extra"), d("--nope"), ...colored(["doctor"]), ...colored(["doctor", "--format", "json"])];
const sessions = Object.keys(states).filter((s) => s.startsWith("session") || s.startsWith("expired"));
const argvs = {
  nodb: [...notifications, ...github, ...logout, ...open, ...doctor],
  lib: [...notifications, ...openLib, ...doctor],
  harnesses: doctor,
  allread: notifications.slice(0, 42),
  one: [n(), n("read", "--all"), n("read", N("AAA")), n("--format", "json")],
  odd: [n(), n("--format", "json"), n("read", N("AAA"))],
  ...Object.fromEntries(sessions.map((s) => [s, github])),
  ...Object.fromEntries(Object.keys(states).filter((s) => s.startsWith("accounts")).map((s) => [s, logout])),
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
  const unset = Object.keys(extra).filter((k) => extra[k] === null);
  const envArgs = [...unset.flatMap((k) => ["-u", k]), ...Object.keys(extra).filter((k) => extra[k] !== null).map((k) => `${k}=${extra[k]}`)];
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...envArgs, process.execPath, bin, ...args], {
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
writeFileSync(join(here, "fixtures", "small-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} small runs`);
