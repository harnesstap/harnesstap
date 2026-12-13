// Records the read-only `environment` subcommands (`list`, `show`, `status`) of dist/bin.js,
// built with HT_RELEASE=1, for tests/fixtures.rs (`environment_runs_match_the_original`), in
// the format of plugin-runs.json: each case gets its own HOME under a fixed folder, writes the
// state's files, makes the database with an argv the original rejects and runs the state's
// `sql` on it, then runs the argv from HOME/proj with the case's extra environment variables
// (`env`, which `status` compares with the active environment). It records the files under HOME
// and every database row before the argv (paths as $HOME, once per state) and, when the argv
// changed them, after it, with stdout and stderr (ULIDs as <id>, times as <ts>). Writes
// tests/fixtures/environment-runs.json.
// Record on Linux, as a user who is not root, through rust/run-sandboxed.sh, with Linux
// node_modules where dist/bin.js finds them (the main checkout's lack a Linux better-sqlite3),
// for example a volume filled once and mounted at /node_modules:
//   docker run --rm -v "$PWD/package.json":/src/package.json:ro -v "$PWD/bun.lock":/src/bun.lock:ro \
//     -v ht-env-nm:/inst/node_modules node:24 sh -c 'cp /src/package.json /src/bun.lock /inst/ && cd /inst \
//     && npm i -g bun@1.3.9 && bun install --frozen-lockfile --production && chown -R 1000:1000 node_modules'
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -v <linux node_modules>:/node_modules:ro \
//     -w /w node:24 sh -c 'unset SHELL; node rust/cli-rs/tests/make-environment-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-environment";

const sql = (s) => (s === null ? "NULL" : `'${String(s).replaceAll("'", "''")}'`);
const AT = "2024-01-01T00:00:00.000Z";
const E = (tag) => `01J0000000000000000000ENV${tag}`;
const P = (tag) => `01J0000000000000000PLUG${tag}`;
const env = (id, name, description = "") =>
  `INSERT INTO environments (id, name, description, created_at, updated_at) VALUES ('${id}', ${sql(name)}, ${sql(description)}, '${AT}', '${AT}');`;
// The library names each environment's values in its own namespace (`environment:<name>`).
const NAMES = { [E(1)]: "staging", [E(2)]: "prod", [E(4)]: "vault", [E(6)]: "caf\u00e9", [E(7)]: "my env", [E(8)]: "na\u00efve" };
let resourceSeq = 0;
const value = (envId, type, name, metadata) => {
  const id = `01J00000000000000000RES${String(++resourceSeq).padStart(3, "0")}`;
  return [
    `INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, content_hash, created_at, updated_at) VALUES ('${id}', '${type}', ${sql(name)}, '', '', ${sql(JSON.stringify(metadata))}, ${sql(`environment:${NAMES[envId]}`)}, ${sql(NAMES[envId])}, 'manual', '', '', '${AT}', '${AT}');`,
    `INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('${envId}', '${id}', ${resourceSeq});`,
  ].join("\n");
};
const envVar = (envId, key, val) => value(envId, "env_var", key, { key, value: val });
const secret = (envId, key, provider, ref) =>
  `INSERT INTO environment_secret_refs (environment_id, key, provider, ref) VALUES ('${envId}', ${sql(key)}, '${provider}', ${sql(ref)});`;
const plugin = (id, name, version, envId) =>
  `INSERT INTO plugins (id, name, version, description, tags, default_environment_id, created_at, updated_at) VALUES ('${id}', ${sql(name)}, '${version}', '', '[]', ${sql(envId)}, '${AT}', '${AT}');`;

const LONG = "A production environment whose description is far longer than any table column";
const LONG_VALUE = "https://example.com/a/very/long/path/that/does/not/fit/in/the/sixty/columns/value";
const library = [
  env(E(1), "staging", "Staging cluster"),
  env(E(2), "prod", LONG),
  env(E(3), "blank"),
  env(E(4), "vault", "Secrets from files"),
  env(E(5), "keyed", "Secrets from the keychain"),
  env("01J0000000000000000000ZZZ9", "zulu", "Unique id prefix"),
  env(E(7), "my env", "A name the hint quotes"),
  env("01J0000000000000000000LONG", "an-environment-name-longer-than-its-column", "Wraps"),
  envVar(E(7), "HT_FIX_Q", "q"),
  envVar(E(1), "HT_FIX_A", "alpha"),
  envVar(E(1), "HT_FIX_B", "beta value"),
  envVar(E(1), "42", "answer"),
  envVar(E(1), "HT_FIX_URL", LONG_VALUE),
  value(E(1), "model_config", "sonnet", { model: "claude-sonnet", provider: "anthropic" }),
  value(E(1), "model_config", "Alpha", { model: "llama" }),
  value(E(1), "permission", "read-deny", { action: "deny", pattern: "Read(.env)" }),
  value(E(1), "permission", "Bash-allow", { action: "allow", pattern: "Bash(npm *)" }),
  secret(E(1), "HT_FIX_SECRET", "env", "HT_FIX_SOURCE"),
  envVar(E(2), "HT_FIX_A", "prod-alpha"),
  envVar(E(2), "HT_FIX_C", "gamma"),
  envVar(E(4), "HT_FIX_V", "v"),
  secret(E(4), "HT_FIX_FILE", "file", "$HOME/secret.txt"),
  secret(E(4), "HT_FIX_GONE", "file", "$HOME/missing.txt"),
  secret(E(4), "HT_FIX_ENV", "env", "HT_FIX_NOT_SET"),
  secret(E(5), "HT_FIX_KEY", "keychain", "ht-fixture/none"),
  plugin(P("ALP"), "alpha-plug", "1.0.0", E(1)),
  plugin(P("BET"), "beta-plug", "2.0.0", E(1)),
  plugin(P("GAM"), "gamma", "1.0.0", E(2)),
  plugin(P("NOE"), "plain", "1.0.0", null),
].join("\n");
// Names and values whose width the port does not measure.
const unicode = [
  library,
  env(E(6), "caf\u00e9", "\u00e9t\u00e9 \u{1f680}"),
  envVar(E(6), "HT_FIX_U", "cr\u00e8me"),
  // A name the panel prints as it is, with ASCII tables.
  env(E(8), "na\u00efve"),
  envVar(E(8), "HT_FIX_N", "n"),
].join("\n");

const active = (name) => ({ ".harnesstap/active-environment.json": `${JSON.stringify({ name }, null, 2)}\n` });
const secretFile = { "secret.txt": "s3cret\n" };
const states = {
  nodb: {},
  empty: { sql: "" },
  ascii: { sql: library },
  uni: { sql: unicode, files: active("caf\u00e9") },
  active: { sql: library, files: active("staging") },
  ghost: { sql: library, files: active("ghost") },
  broken: { sql: library, files: { ".harnesstap/active-environment.json": "{ not json" } },
  sessions: { sql: library, files: { ...active("staging"), ".harnesstap/sessions/s1/active-environment.json": "{\"name\":\"prod\"}\n" } },
  vault: { sql: library, files: { ...active("vault"), ...secretFile } },
  keyed: { sql: library, files: active("keyed") },
  quoted: { sql: library, files: active("my env") },
};

// bash drops a variable named "42", so the key stays missing.
const SYNC = { HT_FIX_A: "alpha", HT_FIX_B: "beta value", HT_FIX_URL: LONG_VALUE, HT_FIX_SOURCE: "s", HT_FIX_SECRET: "s" };
const c = (args, env) => (env ? { args, env } : { args });
const list = ["environment", "list"];
const show = ["environment", "show"];
const status = ["environment", "status"];
const argvs = {
  nodb: [
    c(list), c([...list, "--format", "json"]), c([...list, "--format", "xml"]), c([...list, "-s", "x"]),
    c([...show, "x"]), c([...show, "x", "--format", "json"]), c(show), c([...show, ""]),
    c(status), c([...status, "--format", "json"]), c([...status, "--check"]), c([...status, "--plugins", "x"]),
    c([...show, "work", "--plugin", "my-setup"]), c([...show, "work", "--plugin", "my-setup", "--format", "json"]),
    c([...show, "--plugin", "my-setup"]), c([...show, "", "--plugin", "my-setup"]),
  ],
  empty: [
    c(list), c(["environment", "ls", "--format", "json"]), c([...list, "-s", "foo"]), c([...list, "--format", "xml"]),
    c(show), c([...show, "x"]), c([...show, "x", "--format", "json"]),
    c(status), c([...status, "--format", "json"]),
  ],
  ascii: [
    c(list), c(["environment", "ls"]), c(["e", "list"]), c([...list, "--format", "json"]), c([...list, "-s", "STAG"]),
    c([...list, "-s", "name:stag"]), c([...list, "--search", "desc:Cluster"]), c([...list, "-s", "description:zzz"]),
    c([...list, "-s", "foo:bar"]), c([...list, "-s", ":stag"]), c([...list, "-s", "name:"]), c([...list, "-s", "  "]), c([...list, "-s", ""]),
    c([...list, "-s", "zzz"]), c([...list, "-s", "zzz", "--format", "json"]), c([...list, "-s", "prod", "--format", "json"]),
    c([...list, "--format", "xml"]), c([...list, "--no-interactive"]), c([...list, "extra"]),
    c([...show, "staging"]), c([...show, "staging", "--format", "json"]), c([...show, "prod"]), c([...show, "prod", "--format", "json"]),
    c([...show, "blank"]), c([...show, "blank", "--format", "json"]), c([...show, "vault", "--format", "json"]),
    c([...show, E(1)]), c([...show, "01J0000000000000000000Z"]), c([...show, "01J0"]), c([...show, "nope"]), c([...show, "nope", "--format", "json"]),
    c(show), c([...show, ""]), c([...show, "staging", "--format", "xml"]), c([...show, "staging", "--plugin", "alpha-plug"]),
    c([...show, "staging", "--interactive"]), c([...show, "staging", "--no-interactive"]), c([...show, "a", "b"]),
    c(status), c([...status, "--format", "json"]), c([...status, "--plugins", "gamma"]), c([...status, "--plugins", "gamma", "--format", "json"]),
    c([...show, "nope", "--plugin", "alpha-plug"]), c([...show, "nope", "--plugin", "alpha-plug", "--format", "json"]),
    c([...show, "01J0", "--plugin", "alpha-plug"]), c([...show, "staging", "--plugin", ""]), c([...show, "nope", "--plugin", ""]),
    c([...show, "staging", "--plugin", "alpha-plug", "--format", "json"]),
  ],
  uni: [
    c(list), c([...list, "--format", "json"]), c([...list, "-s", "caf\u00e9"]), c([...list, "-s", "CAF", "--format", "json"]),
    c([...show, "caf\u00e9"]), c([...show, "caf\u00e9", "--format", "json"]), c([...show, "staging"]), c([...show, "na\u00efve"]),
    c(status), c([...status, "--format", "json"]), c(status, { HT_FIX_U: "cr\u00e8me" }),
  ],
  active: [
    c(status), c([...status, "--format", "json"]), c([...status, "--check"]), c([...status, "--check", "--format", "json"]),
    c(status, SYNC), c([...status, "--check"], SYNC), c([...status, "--format", "json"], SYNC),
    c(status, { ...SYNC, HT_FIX_A: "other", HT_FIX_SOURCE: "t" }), c([...status, "--format", "json"], { ...SYNC, HT_FIX_B: "" }),
    c([...status, "--plugins", "gamma"], SYNC), c([...status, "--plugins", "gamma", "--format", "json"], SYNC),
    c([...status, "--plugins", "alpha-plug", "beta-plug", "--format", "json"]), c([...status, "--plugins", "plain"], SYNC),
    c([...status, "--plugins", "nope"]), c([...status, "--format", "xml"]),
    c(status, { HARNESSTAP_LOCAL_ENVIRONMENT: "prod" }), c([...status, "--format", "json"], { HARNESSTAP_LOCAL_ENVIRONMENT: "prod" }),
    c(status, { HARNESSTAP_LOCAL_ENVIRONMENT: "blank" }), c(status, { ...SYNC, HARNESSTAP_LOCAL_ENVIRONMENT: "staging" }),
    c(status, { HARNESSTAP_SESSION: "s9" }),
  ],
  ghost: [c(status), c([...status, "--format", "json"])],
  broken: [c(status), c([...status, "--format", "json"]), c([...status, "--plugins", "gamma", "--format", "json"])],
  sessions: [
    c(status), c(status, { HARNESSTAP_SESSION: "s1" }), c([...status, "--format", "json"], { HARNESSTAP_SESSION: "s1" }),
    c(status, { HARNESSTAP_SESSION: "s2" }), c(status, { HARNESSTAP_SESSION: "s1", HARNESSTAP_LOCAL_ENVIRONMENT: "blank" }),
  ],
  vault: [c(status), c([...status, "--format", "json"]), c(status, { HT_FIX_V: "v", HT_FIX_FILE: "s3cret" }), c([...status, "--check", "--format", "json"], { HT_FIX_V: "v" })],
  keyed: [c(status), c([...status, "--format", "json"])],
  quoted: [c(status), c(status, { HT_FIX_Q: "q" }), c([...show, "my env"])],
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
async function sandboxed(home, args, extra = {}, color = {}) {
  // The color settings go past the sandbox's own; env takes its -u options before any assignment.
  const entries = Object.entries(color);
  const assign = [...entries.filter(([, v]) => v === null).flatMap(([k]) => ["-u", k]),
    ...entries.filter(([, v]) => v !== null).map(([k, v]) => `${k}=${v}`)];
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...assign, "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: { ...process.env, ...extra, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
    });
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}

for (const key of Object.keys(process.env)) {
  if (key.startsWith("HT_FIX_") || key.startsWith("HARNESSTAP_")) throw new Error(`unset ${key}`);
}
const cases = [];
for (const [state, list] of Object.entries(argvs)) for (const one of list) cases.push({ state, ...one });

// `--colored-only` (tests/fixtures/environment-colored-runs.json): every run above under the
// color settings chalk and the `preAction` hook read (stdout is no terminal), recorded in `env`
// with the run's own variables.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-environment-fixtures.mjs --colored-only'
const coloredOnly = process.argv.includes("--colored-only");
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const plain = cases.splice(0, cases.length);
  for (const { state, args, env } of plain) {
    for (const [color, before = [], after = []] of settings) cases.push({ state, args: [...before, ...args, ...after], env, color });
  }
}
const results = new Array(cases.length);
const befores = {};
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { state, args, env: extra, color } = cases[i];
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
    const out = await sandboxed(home, args, extra, color);
    const after = snapshot(home, normAll);
    const env = extra || color ? { ...extra, ...color } : undefined;
    results[i] = { state, args, ...(env ? { env } : {}), stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (JSON.stringify(after) !== unchanged) results[i].after = after;
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
const file = coloredOnly ? "environment-colored-runs.json" : "environment-runs.json";
if (coloredOnly && !results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
writeFileSync(join(here, "fixtures", file), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} runs in ${file}`);
