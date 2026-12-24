// Records the read-only `environment` subcommands (`list`, `show`, `status`) of dist/bin.js,
// built with HT_RELEASE=1, for tests/fixtures.rs (`environment_runs_match_the_original`), in
// the format of plugin-runs.json: each case gets its own HOME under a fixed folder, writes the
// state's files, makes the database with an argv the original rejects and runs the state's
// `sql` on it, then runs the argv from HOME/proj with the case's extra environment variables
// (`env`, which `status` compares with the active environment). It records the files under HOME
// and every database row before the argv (paths as $HOME, once per state) and, when the argv
// changed them, after it, with stdout and stderr (ULIDs as <id>, times as <ts>). Writes
// tests/fixtures/environment-runs.json. With `--write` it records `create`, `edit`, `delete`,
// `use` and `show --plugin` instead, on a library of plugins with needs, MCP servers, agents and
// dependencies and a tracked project, in tests/fixtures/environment-write-runs.json (the parent
// process's id, which names a session's folder, as <ppid>).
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

// `--write`: plugins that need keys, one applied to the tracked project HOME/proj.
const writeOnly = process.argv.includes("--write");
const R = (tag) => `01J00000000000000000NEED${tag}`;
const PROJECT = "01J00000000000000000PR0J01";
const needy = (id, name, version, needs = []) =>
  `INSERT INTO plugins (id, name, version, description, tags, needs_config, created_at, updated_at) VALUES ('${id}', ${sql(name)}, '${version}', '', '[]', ${sql(JSON.stringify(needs))}, '${AT}', '${AT}');`;
const res = (id, type, name, metadata = {}, source = "manual", namespace = "") =>
  `INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, content_hash, created_at, updated_at) VALUES ('${id}', '${type}', ${sql(name)}, '', 'body', ${sql(JSON.stringify(metadata))}, ${sql(source)}, ${sql(namespace)}, 'manual', '', '', '${AT}', '${AT}');`;
let attached = 0;
const attach = (pluginId, ...ids) => ids.map((id) =>
  `INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES ('${pluginId}', '${id}', ${attached++}, 'all');`).join("\n");
const depends = (id, name, constraint = "") => res(id, "plugin", name, { source_kind: "local", version_constraint: constraint }, "composition:plugin", id);
const plugins = [
  needy(P("WRK"), "work", "1.0.0", ["HT_FIX_MODE", "HT_FIX_API_TOKEN"]),
  needy(P("BAS"), "base", "1.2.0", ["HT_FIX_BASE", "HT_FIX_MODE"]),
  needy(P("BA2"), "base", "2.0.0", ["HT_FIX_NEW"]),
  needy(P("NON"), "bare-plug", "1.0.0"),
  needy(P("CYA"), "cyc-a", "1.0.0"), needy(P("CYB"), "cyc-b", "1.0.0"),
  needy(P("GON"), "needs-gone", "1.0.0"), needy(P("GNV"), "needs-old", "1.0.0"),
  needy(P("CON"), "conflict", "1.0.0"),
  res(R("MC"), "mcp_server", "github", {
    transport: "stdio", command: "npx", env: { HT_FIX_URL: "${HT_FIX_URL}", HT_FIX_MCP_KEY: "", 7: "x" },
    headers: { Authorization: "Bearer ${HT_FIX_HEADER}", "X-Plain": "none", "X-Two": "${env:HT_FIX_TWO}/$HT_FIX_THREE" },
  }),
  res(R("AG"), "agent", "reviewer", { model: "opus" }), res(R("A2"), "agent", "Builder", { model: "haiku" }),
  res(R("A3"), "agent", "idle", {}), res(R("SK"), "skill", "lint"),
  res(R("MD"), "model_config", "reviewer", { model: "library-model", provider: "anthropic" }),
  res(R("EV"), "env_var", "HT_FIX_BASE", { key: "HT_FIX_BASE", value: "from library" }),
  res(R("PM"), "permission", "ask-web", { action: "ask", pattern: "WebFetch" }),
  depends(R("D1"), "base", "^1.0.0"), depends(R("D2"), "cyc-b"), depends(R("D3"), "cyc-a"),
  depends(R("D4"), "missing"), depends(R("D5"), "base", "^9.0.0"), depends(R("D6"), "base", "^2.0.0"), depends(R("D7"), "work"),
  attach(P("WRK"), R("SK"), R("MC"), R("AG"), R("A2"), R("A3"), R("D1")),
  attach(P("CYA"), R("D2")), attach(P("CYB"), R("D3")), attach(P("GON"), R("D4")), attach(P("GNV"), R("D5")),
  attach(P("CON"), R("D7"), R("D6")),
].join("\n");
const project = (pluginId, harnesses) => [
  `INSERT INTO projects (id, local_id, name, local_path, tracked_at, created_at) VALUES ('${PROJECT}', '$HOME/proj', 'proj', '$HOME/proj', '${AT}', '${AT}');`,
  ...(pluginId ? [`INSERT INTO project_plugins (project_id, plugin_id, platforms, applied_at) VALUES ('${PROJECT}', '${pluginId}', '["claude-code"]', '${AT}');`] : []),
  ...(harnesses ? [`INSERT INTO project_harnesses (project_id, registered_harnesses, updated_at) VALUES ('${PROJECT}', ${sql(JSON.stringify(harnesses))}, '${AT}');`] : []),
].join("\n");
const prefers = (...harnesses) =>
  `INSERT OR REPLACE INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', ${sql(JSON.stringify(harnesses))}, '${AT}');`;
const claude = {
  "proj/.claude/settings.json": `${JSON.stringify({
    env: { HT_FIX_URL: "https://project.example", HT_FIX_MODE: "project" },
    permissions: { allow: ["Bash(npm *)"], deny: ["Read(.env)"] },
  }, null, 2)}\n`,
  "proj/CLAUDE.md": "# Rules\n",
};
const real = [library, plugins].join("\n");
const writeStates = {
  nodb: {},
  empty: { sql: "" },
  // A project with its plugin applied, its harness set and an environment active.
  work: { sql: [real, project(P("WRK"), ["claude-code"]), prefers("cursor")].join("\n"), files: { ...claude, ...active("staging") } },
  // Untracked, with a preferred harness; then nothing but what is on disk; then nothing.
  prefer: { sql: [real, prefers("claude-code", "cursor")].join("\n"), files: claude },
  disk: { sql: real, files: claude },
  plain: { sql: [real, project(null)].join("\n") },
  uni: { sql: [unicode, plugins].join("\n") },
  // Folders where `use` writes its file.
  blocked: { sql: library, files: { ".harnesstap/active-environment.json/keep": "" , ".harnesstap/sessions": "a file\n" } },
};
const e = (...args) => c(["environment", ...args]);
// The color settings of `env` go past the sandbox's own.
const w = (env, ...args) => {
  const isColor = ([key]) => key === "NO_COLOR" || key === "FORCE_COLOR";
  const entries = Object.entries(env);
  return { ...c(["environment", ...args], Object.fromEntries(entries.filter((one) => !isColor(one)))), color: Object.fromEntries(entries.filter(isColor)) };
};
const KEYS = { HT_FIX_MODE: "shell", HT_FIX_API_TOKEN: "t0ken", HT_FIX_HEADER: "h", HT_FIX_TWO: "2", HT_FIX_MCP_KEY: "k", HT_FIX_THREE: "" };
const every = { ...KEYS, HT_FIX_URL: "https://shell.example", HT_FIX_BASE: "b" };
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const both = (...args) => [e(...args), e(...args, "--format", "json")];
const bothIn = (env, ...args) => [w(env, ...args), w(env, ...args, "--format", "json")];
const small = [
  ...both("delete", "x"), e("delete"), e("delete", ""), e("delete", "x", "--format", "xml"), e("rm", "x"),
  ...both("edit", "x"), e("edit", "x", "--secret", "K:env:V", "--var", "bad"),
  ...both("create", "work"), ...both("create", "work", "--blank", "--description", "A \"new\" one"),
  e("create", "work", "--blank", "--dry-run"), e("create", ""), e("create"), e("create", "work", "--format", "xml"),
  ...both("create", "work", "--from-project", "."), ...both("create", "work", "--from-project", ".", "--plugins", "x"),
  e("use", "x", "--local"), ...["use", "show", "edit"].map((name) => e(name, "x", "--format", "xml")),
  e("status", "--format", "xml"), ...both("status", "--plugins", "x"), e("status", "--plugins", "fatal: x"),
];
const writeArgvs = {
  nodb: small,
  empty: small,
  work: [
    ...both("delete", "staging"), ...both("delete", "staging", "--force"), ...both("delete", "blank"), ...both("delete", "vault", "-y"),
    ...both("delete", E(7)), e("delete", "01J0"), e("delete", "01J0000000000000000000Z"), ...both("delete", "nope"), e("delete"), e("delete", ""),
    e("delete", "", "--format", "json"), e("delete", "blank", "--interactive"), e("delete", "blank", "--format", "xml"), e("delete", "blank", "prod"),
    w(on("1"), "delete", "blank"), w(on("3"), "delete", "blank"), w(on("3"), "delete", "staging"),

    ...both("edit", "staging"), ...both("edit", "vault"), ...both("edit", "blank"), e("edit"), e("edit", "--format", "json"), e("edit", "", "--format", "json"),
    ...both("edit", "blank", "--var", "A=1"), ...both("edit", "staging", "--var", "HT_FIX_A=new=er", "--var", "ZED=", "--var", "A b=c"),
    e("edit", "blank", "--var", "A=1", "--var", "A=2"), e("edit", "blank", "--var", "A=1", "--var", "bad", "--var", "B=1"), e("edit", "blank", "--var", "=x"),
    e("edit", "blank", "--var", "A=1", "--var", "fatal: x"), e("edit", "blank", "--var", ""),
    ...both("edit", "staging", "--unset-var", "HT_FIX_A", "--unset-var", "NOPE"), e("edit", "staging", "--unset-var", ""),
    ...both("edit", "staging", "--model", "gpt"), e("edit", "staging", "--model", "gpt", "--model-provider", "openai"), e("edit", "staging", "--model", ""),
    e("edit", "staging", "--model-provider", "openai"), e("edit", "staging", "--unset-model"), e("edit", "staging", "--unset-model", "sonnet"), e("edit", "staging", "--unset-model", ""),
    e("edit", "staging", "--model", "gpt", "--unset-model"),
    ...both("edit", "staging", "--permission", "ask:WebFetch(domain:x.y)"), e("edit", "staging", "--permission", "allow:Bash(npm *)"),
    e("edit", "staging", "--var", "Q=1", "--permission", "maybe:x"), e("edit", "staging", "--permission", "x"), e("edit", "staging", "--permission", "allow:"), e("edit", "staging", "--permission", ":x"),
    e("edit", "staging", "--unset-permission", "deny:Read(.env)"), e("edit", "staging", "--unset-permission", "Bash-allow"), e("edit", "staging", "--unset-permission", "maybe:x"),
    e("edit", "staging", "--unset-permission", ""),
    ...both("edit", "staging", "--secret", "HT_FIX_SECRET:file:/a:b"), e("edit", "staging", "--secret", "NEW:keychain:svc/x"), e("edit", "staging", "--secret", "HT_FIX_A:env:"),
    e("edit", "staging", "--unset-secret", "HT_FIX_SECRET"), e("edit", "staging", "--unset-secret", "NOPE"), e("edit", "staging", "--unset-secret", ""),
    ...both("edit", "staging", "--var", "A=1", "--unset-var", "HT_FIX_B", "--model", "m", "--permission", "deny:Bash(rm *)", "--unset-permission", "read-deny", "--secret", "S:env:T", "--unset-secret", "HT_FIX_SECRET"),
    e("edit", E(3), "--var", "A=1"), e("edit", "blank", "--var", "A=1", "-y"), e("edit", "blank", "--var", "A=1", "--interactive"),
    w(on("1"), "edit", "blank", "--var", "A=1"), w(on("3"), "edit", "staging", "--unset-var", "42"),

    ...both("use", "staging"), ...both("use", "prod"), ...both("use", E(3)), ...both("use", "my env"), e("use", "01J0"), e("use", "prod", "--format", "xml"),
    ...both("use", "prod", "--local"), ...bothIn({ HARNESSTAP_SESSION: "s1" }, "use", "prod", "--local"), w({ HARNESSTAP_SESSION: "" }, "use", "prod", "--local"),
    w({ HARNESSTAP_SESSION: "a/b" }, "use", "prod", "--local"), w(on("1"), "use", "prod"), w(on("3"), "use", "prod", "--local"),

    ...both("create", "fresh"), ...both("create", "fresh", "--blank"), ...both("create", "fresh", "--blank", "--description", "Notes"), e("create", "fresh", "--blank", "--description", ""),
    ...both("create", "staging", "--blank"), ...both("create", "staging"), e("create", "staging", "--blank", "--refresh"), e("create", "staging", "--blank", "--dry-run"), e("create", "sta\"ging", "--blank"),
    ...both("create", "fresh", "--blank", "--dry-run"), e("create", "fresh", "--blank", "--strict"), e("create", "fresh", "--blank", "-y"), e("create", "fresh", "--interactive"),
    e("create", "", "--blank"), e("create", " sp ", "--blank"), w(on("1"), "create", "fresh", "--blank"),

    ...both("create", "fresh", "--from-project", "."), ...bothIn(KEYS, "create", "fresh", "--from-project", "."), ...bothIn(every, "create", "fresh", "--from-project", ".", "--strict"),
    ...both("create", "fresh", "--from-project", ".", "--strict"), ...bothIn(KEYS, "create", "fresh", "--from-project", ".", "--dry-run"), e("create", "fresh", "--from-project", ".", "--dry-run", "--strict"),
    ...both("create", "fresh", "--from-project", ".", "--include-permissions"), ...both("create", "fresh", "--from-project", ".", "--plugins", "base", "bare-plug"),
    e("create", "fresh", "--from-project", ".", "--plugins", "base@1.2.0", "base@2.0.0", "--format", "json"), e("create", "fresh", "--from-project", ".", "--plugins", "base", "base", "--format", "json"),
    e("create", "fresh", "--from-project", ".", "--plugins", "nope"), e("create", "fresh", "--from-project", "."  , "--plugins", "cyc-a"), e("create", "fresh", "--from-project", ".", "--plugins", "needs-gone"),
    e("create", "fresh", "--from-project", ".", "--plugins", "needs-old"), e("create", "fresh", "--from-project", ".", "--plugins", "conflict"), e("create", "fresh", "--from-project", ".", "--plugins", P("BA2"), "--format", "json"),
    ...bothIn(KEYS, "create", "staging", "--from-project", ".", "--refresh"), ...both("create", "fresh", "--from-project", ".", "--refresh"), ...both("create", "fresh", "--from-project", ".", "--refresh", "--dry-run"),
    e("create", "staging", "--from-project", "."), e("create", "staging", "--from-project", ".", "--dry-run"), e("create", "fresh", "--from-project", "elsewhere"), e("create", "fresh", "--from-project", "elsewhere", "--plugins", "base"),
    e("create", "fresh", "--from-project", ""), e("create", "fresh", "--from-project", ".", "--description", "ignored", "--bind", "--format", "json"),
    w({ ...on("1"), ...KEYS }, "create", "fresh", "--from-project", "."), w(on("3"), "create", "fresh", "--from-project", ".", "--strict"),

    ...both("create", "fresh", "--from-plugin", "work"), ...bothIn(every, "create", "fresh", "--from-plugin", "work"), ...bothIn(every, "create", "fresh", "--from-plugin", "work", "--bind", "--strict"),
    ...both("create", "fresh", "--from-plugin", "work", "--strict"), ...bothIn(KEYS, "create", "fresh", "--from-plugin", "work", "--dry-run", "--bind"), ...both("create", "fresh", "--from-plugin", "bare-plug"),
    e("create", "fresh", "--from-plugin", "work, base", "--format", "json"), e("create", "fresh", "--from-plugin", "work", "--from-plugin", "base@2.0.0", "--bind"), e("create", "fresh", "--from-plugin", "base", "--description", "Mine", "--format", "json"),
    ...bothIn(KEYS, "create", "staging", "--from-plugin", "work", "--refresh"), ...both("create", "staging", "--from-plugin", "work", "--dry-run"), e("create", "staging", "--from-plugin", "work"),
    e("create", "fresh", "--from-plugin", "cyc-a"), e("create", "fresh", "--from-plugin", "needs-gone"), e("create", "fresh", "--from-plugin", "needs-old"), e("create", "fresh", "--from-plugin", "conflict"), e("create", "fresh", "--from-plugin", P("WRK")),
    e("create", "fresh", "--from-plugin", "alpha-plug", "--bind"), w({ ...on("1"), ...KEYS }, "create", "fresh", "--from-plugin", "work"), w(on("3"), "create", "fresh", "--from-plugin", "work", "--strict"),

    ...both("show", "staging", "--plugin", "work"), ...both("show", "staging", "--plugin", "base"), ...both("show", "staging", "--plugin", "bare-plug"), e("show", "staging", "--plugin", "cyc-a"), e("show", "staging", "--plugin", "nope"),
    e("show", "vault", "--plugin", "base", "--format", "json"), w(on("3"), "show", "staging", "--plugin", "work"), e("status"), w({ HARNESSTAP_SESSION: "s1" }, "status"),
  ],
  prefer: [...both("create", "fresh", "--from-project", ".", "--plugins", "work"), ...both("create", "fresh", "--from-project", ".")],
  disk: [...both("create", "fresh", "--from-project", ".", "--plugins", "work", "--include-permissions"), e("create", "fresh", "--from-project", "..", "--plugins", "work")],
  plain: [...both("create", "fresh", "--from-project", "."), ...both("create", "fresh", "--from-project", ".", "--plugins", "work")],
  uni: [
    e("edit", "caf\u00e9", "--var", "A=1"), e("edit", "caf\u00e9", "--var", "A=1", "--format", "json"), e("edit", "caf\u00e9", "--format", "json"), e("use", "caf\u00e9"), e("delete", "caf\u00e9"),
    e("create", "\u00fcber", "--blank"), e("create", "caf\u00e9", "--blank"), e("edit", "staging", "--var", "K=\u00e9t\u00e9"),
  ],
  blocked: [...both("use", "staging"), ...both("use", "staging", "--local")],
};

function normHome(text, home) {
  for (const from of [realpathSync(home), home]) text = text.split(from).join("$HOME");
  return text;
}
const normAll = (text, home) => normHome(text, home)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>")
  .replace(/\/sessions\/\d+\//g, "/sessions/<ppid>/");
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
for (const [state, list] of Object.entries(writeOnly ? writeArgvs : argvs)) for (const one of list) cases.push({ state, ...one });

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
    const def = (writeOnly ? writeStates : states)[state];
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
const file = coloredOnly ? "environment-colored-runs.json" : writeOnly ? "environment-write-runs.json" : "environment-runs.json";
if (coloredOnly && !results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
writeFileSync(join(here, "fixtures", file), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} runs in ${file}`);
