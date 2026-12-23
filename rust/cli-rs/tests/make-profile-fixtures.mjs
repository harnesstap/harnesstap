// Records the read-only `profile` subcommands (`list`, `show`, `status`, `preview`) and `stash` of dist/bin.js, built
// with HT_RELEASE=1, for tests/fixtures.rs (`profile_runs_match_the_original`), in the format of
// environment-runs.json: each case gets its own HOME under a fixed folder, writes the state's
// files, makes the database with an argv the original rejects and runs the state's `sql` on it,
// then runs the argv from HOME/proj with the case's environment changes (`env`, null unsets;
// the colored runs). It records the files under HOME and every database row before the argv
// (paths as $HOME, once per state) and, when the argv changed them, after it, with stdout and
// stderr (ULIDs as <id>, times as <ts>). Writes tests/fixtures/profile-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-profile-fixtures.mjs'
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
const BASE = "/tmp/ht-cli-profile";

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
const res = (id, type, name, o = {}) => `INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, content_hash, created_at, updated_at) VALUES ('${id}', '${type}', ${sql(name)}, '', 'x', ${sql(JSON.stringify(o.metadata ?? {}))}, ${sql(o.source ?? "manual")}, '', 'manual', '', '', '${AT}', '${AT}');`;
const attach = (pid, rid, order) => `INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES ('${pid}', '${rid}', ${order}, 'all');`;

const P = (tag) => `01J0000000000000000PROF${tag}`;
const R = (tag) => `01J00000000000000000RES${tag}`;
const LONG = "A profile whose description is far longer than the fifty columns the profile table gives it";
const library = [
  "INSERT INTO environments (id, name, created_at, updated_at) VALUES ('01J0000000000000000000ENV1', 'staging', '2024-01-01T00:00:00.000Z', '2024-01-01T00:00:00.000Z');",
  plugin(P("WRK"), "work", { description: LONG }),
  plugin(P("TEM"), "team", { tags: ["profile", "project"], description: "Project profile", env: "01J0000000000000000000ENV1" }),
  plugin(P("GDF"), "global default", { description: "Home defaults" }),
  plugin(P("DRF"), "drafty", { version: "0.2.0", dirty: true }),
  plugin(P("ST1"), "stack", { version: "1.0.0", frozen: "2024-02-01T00:00:00.000Z", description: "Frozen" }),
  plugin(P("ST2"), "stack", { version: "1.1.0", description: "Head" }),
  plugin(P("PLN"), "plain", { tags: [], description: "Not a profile" }),
  // The latest version lost the tag: listed by neither, shown as not a profile.
  plugin(P("LP1"), "lapsed", { version: "1.0.0", frozen: "2024-02-01T00:00:00.000Z" }),
  plugin(P("LP2"), "lapsed", { version: "2.0.0", tags: ["core"] }),
  // A catalog slug a profile and a plain plugin share (profiles win), and one two profiles share.
  plugin(P("SHP"), "shared-profile", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/shared" }),
  plugin(P("SHL"), "shared-plugin", { tags: [], org: "beta", catalog: "public", origin: "catalog", locator: "beta/public/shared" }),
  plugin(P("DU1"), "dup-a", { org: "acme", catalog: "internal", origin: "catalog", locator: "acme/internal/dup" }),
  plugin(P("DU2"), "dup-b", { org: "beta", catalog: "public", origin: "catalog", locator: "beta/public/dup" }),
  plugin(P("KID"), "kid", { upKind: "extends", upRef: "work", upAt: "1.0.0" }),
  plugin(P("BAD"), "baddate", { at: "2024-01-01 00:00:00" }),
  `INSERT INTO plugin_excludes (plugin_id, entry, created_at) VALUES ('${P("KID")}', 'skill:lint', '${AT}');`,
  res(R("LNT"), "skill", "lint"),
  res(R("STY"), "rule", "style"),
  res(R("DTE"), "plugin", "team", { metadata: { source_kind: "local", version_constraint: "^1.0.0" }, source: "composition:plugin" }),
  attach(P("WRK"), R("LNT"), 0), attach(P("WRK"), R("STY"), 1), attach(P("WRK"), R("DTE"), 2),
  attach(P("TEM"), R("STY"), 0),
].join("\n");
// Names and descriptions whose width the port does not measure.
const unicode = [
  library,
  plugin(P("UNI"), "caf\u00e9", { description: "\u00e9t\u00e9 \u{1f680}" }),
].join("\n");

// `profile use --dry-run`: the library above with harnesses registered, a profile that pins a
// marketplace plugin, one whose dependency is missing, one with an MCP server.
const servers = ["profile", "use", "servers", "--on-conflict", "replace"];
const usable = [
  library,
  `INSERT INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', '["claude-code","cursor","codex"]', '${AT}');`,
  `UPDATE resources SET metadata = '{"globs":["*.ts"],"alwaysApply":false}' WHERE type = 'rule';`,
  plugin(P("PIN"), "pinned"), plugin(P("MIS"), "missing-dep"), plugin(P("PUB"), "published-dep"), plugin(P("MCP"), "servers"),
  res(R("DPN"), "plugin", "tool@market", { metadata: { source_kind: "marketplace", marketplace: "market" }, source: "composition:plugin" }),
  res(R("DMS"), "plugin", "nowhere", { metadata: { source_kind: "local" }, source: "composition:plugin" }),
  res(R("DPB"), "plugin", "@acme/pub", { metadata: { source_kind: "published" }, source: "composition:plugin" }),
  res(R("SRV"), "mcp_server", "files", { metadata: { transport: "stdio", command: "npx", args: ["files"] } }),
  attach(P("PIN"), R("DPN"), 0), attach(P("MIS"), R("DMS"), 0), attach(P("PUB"), R("DPB"), 0), attach(P("MCP"), R("SRV"), 0), attach(P("MCP"), R("LNT"), 1),
].join("\n");

const LONG_RULE = `UPDATE resources SET name = '${"x".repeat(300)}' WHERE type = 'rule';`;
const pointer = (name) => ({ ".harnesstap/active-profile.json": `${JSON.stringify({ name }, null, 2)}\n` });
const states = {
  nodb: {},
  "nodb-ghost": { files: pointer("ghost") },
  empty: { sql: "" },
  lib: { sql: library },
  uni: { sql: unicode, files: pointer("caf\u00e9") },
  work: { sql: library, files: pointer("work") },
  blank: { sql: library, files: pointer("") },
  cleared: { sql: library, files: pointer(" empty ") },
  number: { sql: library, files: { ".harnesstap/active-profile.json": "{\"name\": 5}\n" } },
  broken: { sql: library, files: { ".harnesstap/active-profile.json": "{ not json" } },
  ghost: { sql: library, files: pointer("ghost") },
  "ghost-uni": { sql: library, files: pointer("gh\u00f6st") },
  plain: { sql: library, files: pointer("plain") },
  lapsed: { sql: library, files: pointer("lapsed") },
  cursor: { sql: library, files: { ...pointer("ghost"), ".cursor/skills-cursor/x/SKILL.md": "---\nname: x\n---\n" } },
  claude: { sql: library, files: { ".claude.json": "{}\n" } },
  locked: { sql: library, files: { ...pointer("work"), ".harnesstap/profile-apply.lock": "4242\n" } },
  // `profile preview` (states last, so the indices above stay put): no database, the library
  // with no pointer, pointers at a missing profile and at a plugin that is not one, registered
  // harnesses, Cursor's own skills.
  "pv-nodb": {},
  "pv-lib": { sql: library },
  "pv-ghost": { sql: library, files: pointer("ghost") },
  "pv-plain": { sql: library, files: pointer("plain") },
  "pv-registered": { sql: `${library}\nINSERT INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', '["claude-code","cursor"]', '${AT}');` },
  "pv-cursor": { sql: library, files: { ".cursor/skills-cursor/x/SKILL.md": "---\nname: x\n---\n" } },
  // `applied` runs these for real first; `edits` then change files under HOME.
  use: { sql: usable },
  "use-none": { sql: library },
  "use-mine": { sql: usable, files: { ".claude/skills/lint/SKILL.md": "mine\n", ".cursor/mcp.json": "{\"mcpServers\":{\"mine\":{\"command\":\"x\"}}}\n" } },
  "use-applied": { sql: usable, applied: [["profile", "use", "servers", "--on-conflict", "replace"], ["profile", "use", "work", "--on-conflict", "replace"]] },
  "use-edited": { sql: usable, applied: [["profile", "use", "servers", "--on-conflict", "replace"]], edits: { ".claude/skills/lint/SKILL.md": "edited\n", ".claude/skills/extra/SKILL.md": "mine\n" } },
  // For real. The state after is recorded too.
  "go": { sql: usable },
  "go-mine": { sql: usable, files: { ".claude/skills/lint/SKILL.md": "mine\n", ".cursor/mcp.json": "{\"mcpServers\":{\"mine\":{\"command\":\"x\"}}}\n" } },
  "go-applied": { sql: usable, applied: [["profile", "use", "servers", "--on-conflict", "replace"]] },
  "go-edited": { sql: usable, applied: [["profile", "use", "servers", "--on-conflict", "replace"]], edits: { ".claude/skills/lint/SKILL.md": "edited\n" } },
  "go-edited-two": { sql: usable, applied: [["profile", "use", "servers", "--on-conflict", "replace"]], edits: { ".claude/skills/lint/SKILL.md": "edited\n", ".cursor/skills/lint/SKILL.md": "edited\n", ".agents/skills/lint/SKILL.md": "edited\n", ".claude.json": "{}\n" } },
  "go-plain": { sql: usable, files: pointer("plain") },
  "go-ghost": { sql: usable, files: pointer("ghost") },
  "go-missing": { sql: usable, files: pointer("missing-dep") },
  "go-broken": { sql: usable, applied: [["profile", "use", "servers", "--on-conflict", "replace"]], edits: { ".claude/plugins/installed_plugins.json": "{ broken", ".cursor/mcp.json": "{ broken" } },
  "go-odd": { sql: usable, files: { ...pointer("work"), ".claude/plugins/installed_plugins.json": "{\"version\":2,\"plugins\":{\"a@b\":5}}" } },
  "use-locked": { sql: usable, files: { ".harnesstap/profile-apply.lock": "4242\n" } },
  // Signed in, and with a registered catalog: nothing changes for a profile the library holds.
  "go-signed": { sql: usable, files: { ".harnesstap/cloud-accounts.json": "{\"accounts\":{}}" } },
  "go-registered": { sql: usable, files: { ".harnesstap/config.jsonc": "{\"catalog\":{\"registered\":[{\"org\":\"acme\",\"catalog\":\"internal\"}]}}\n" } },
  // `profile status` of a tagged profile: never applied, applied, its files or servers changed
  // since, files it does not own, a stack that changed, and Cursor's own skills.
  "st-none": { sql: usable, files: pointer("work") },
  "st-space": { sql: usable, files: pointer("global default") },
  "st-applied": { sql: usable, applied: [servers] },
  "st-edited": { sql: usable, applied: [servers], edits: { ".claude/skills/lint/SKILL.md": "edited\n", ".cursor/skills/lint/SKILL.md": "edited\n" } },
  "st-mcp": { sql: usable, applied: [servers], edits: { ".cursor/mcp.json": "{\"mcpServers\":{\"files\":{\"command\":\"other\"},\"mine\":{\"command\":\"x\"}}}\n", ".claude.json": "{}\n" } },
  "st-mine": { sql: usable, files: { ".claude/skills/lint/SKILL.md": "mine\n" }, applied: [["profile", "use", "servers", "--on-conflict", "skip"]] },
  "st-stack": { sql: usable, applied: [["profile", "use", "work"]], then: `DELETE FROM plugin_resources WHERE resource_id = '${R("DTE")}';` },
  "st-work": { sql: usable, applied: [["profile", "use", "work"]] },
  "st-host": { sql: usable, applied: [servers], edits: { ".cursor/skills-cursor/lint/SKILL.md": "---\nname: lint\n---\n" } },
  // `profile switch` when an apply fails once files are written (a rule whose file name is too
  // long), with a profile to go back to, without one, and with one that is gone.
  "go-long": { sql: usable, applied: [servers], then: LONG_RULE },
  "go-long-first": { sql: `${usable}\n${LONG_RULE}` },
  "go-long-ghost": { sql: `${usable}\n${LONG_RULE}`, files: pointer("ghost") },
  "go-pinned": { sql: usable, files: pointer("pinned") },
};

const c = (args, env) => (env ? { args, env } : { args });
const list = ["profile", "list"];
const show = ["profile", "show"];
const status = ["profile", "status"];
const stash = ["profile", "stash"];
const stashAll = [
  c(stash), c([...stash, "--format", "json"]), c([...stash, "--dry-run"]), c([...stash, "--harness", "claude-code"]),
  c([...stash, "--on-conflict", "skip"]), c([...stash, "--on-conflict", "bogus"]), c([...stash, "--format", "xml"]),
];
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const colored = (args) => [c(args, on("1")), c(args, on("3")), c([...args, "--no-color"], on("3")), c(args, { NO_COLOR: "1", FORCE_COLOR: "3" })];
const statusAll = [
  c(status), c([...status, "--format", "json"]), c([...status, "--check"]), c([...status, "--depth", "fast"]),
  c([...status, "--depth", "bogus", "--check"]), c([...status, "--harness", "bogus"]), c([...status, "--project", "."]),
  c([...status, "--format", "xml"]),
];
const statusSome = [c(status), c([...status, "--check"]), c([...status, "--depth", "fast"]), c([...status, "--depth", "fast", "--check"])];
const pv = (...rest) => c(["profile", "preview", ...rest]);
const use = (name, ...rest) => c(["profile", "use", name, "--dry-run", ...rest]);
const go = (name, ...rest) => c(["profile", "use", name, ...rest]);
const sw = (name, ...rest) => c(["profile", "switch", name, ...rest]);
const both = ["--scope", "both"];
const asJson = ["--format", "json"];
const argvs = {
  nodb: [
    c(list), c([...list, "--format", "json"]), c([...list, "--format", "xml"]), c([...show, "x"]), c([...show, "x", "--format", "json"]),
    c(show), c([...show, ""]), c([...show, "empty"]), ...statusAll, ...stashAll,
  ],
  "nodb-ghost": [c(status), c([...status, "--check"]), c(stash)],
  empty: [c(list), c(["p", "ls", "--format", "json"]), c([...list, "-s", "x"]), c([...show, "x"]), c(show), c(status), c([...status, "--check"]), c(stash)],
  lib: [
    c(list), c(["profile", "ls"]), c(["p", "list"]), c([...list, "--format", "json"]), c([...list, "-s", "WORK"]), c([...list, "--search", "  profile "]),
    c([...list, "-s", "project", "--format", "json"]), c([...list, "-s", "zzz"]), c([...list, "-s", "zzz", "--format", "json"]), c([...list, "-s", ""]),
    c([...list, "--format", "xml"]), c([...list, "--local-only", "--no-interactive"]), c([...list, "--interactive"]), c([...list, "--remote"]),
    c([...list, "--remote-only", "--format", "json"]), c([...list, "extra"]),
    c([...show, "work"]), c([...show, "work", "--format", "json"]), c([...show, "work", "--show-id"]), c([...show, "team"]),
    c([...show, "team", "--format", "json"]), c([...show, "global default"]), c([...show, "drafty"]), c([...show, "stack"]),
    c([...show, "stack", "--format", "json"]), c([...show, "stack@1.0.0"]), c([...show, "stack@1.0.0", "--format", "json"]), c([...show, P("ST1")]),
    c([...show, P("WRK"), "--format", "json"]), c([...show, "kid"]), c([...show, "kid", "--format", "json"]), c([...show, "shared"]),
    c([...show, "shared", "--format", "json"]), c([...show, "acme/internal/shared"]), c([...show, "dup"]), c([...show, "plain"]),
    c([...show, "lapsed"]), c([...show, "lapsed@1.0.0"]), c([...show, "baddate"]), c([...show, "nope"]), c([...show, "nope", "--format", "json"]),
    c([...show, ""]), c([...show, "", "--format", "xml"]), c(show), c([...show, "--format", "json"]), c([...show, "--format", "xml"]),
    c([...show, "empty"]), c([...show, " empty "]), c([...show, "work", "--format", "xml"]), c([...show, "work", "--interactive"]),
    c([...show, "a", "b"]),
    ...statusAll,
  ],
  uni: [c(list), c([...list, "--format", "json"]), c([...list, "-s", "caf\u00e9"]), c([...show, "caf\u00e9"]), c([...show, "caf\u00e9", "--format", "json"]), c(status)],
  work: [
    c(list), c([...list, "--format", "json"]), c([...show, "work"]), c([...show, "work", "--format", "json"]), c([...show, "team", "--format", "json"]),
    c(status), c([...status, "--format", "json"]), c([...status, "--check"]), c(stash), c([...stash, "--dry-run", "--format", "json"]),
  ],
  blank: [c(list), c(status), c([...status, "--check"]), ...colored(status), c(stash), ...colored(stash)],
  cleared: [c([...list, "--format", "json"]), c(status), c([...status, "--check"]), c(stash)],
  number: [c(status), c([...show, "work", "--format", "json"]), c(stash)],
  broken: [c(status), c([...status, "--check"]), c([...list, "--format", "json"]), c(stash)],
  ghost: [...statusAll, c([...status, "--check", "--depth", "fast"]), ...colored(status), ...colored(list), ...colored([...show, "work"]), c(stash)],
  "ghost-uni": [c(status), c([...status, "--check"])],
  locked: [c(stash), c([...stash, "--format", "json"]), c([...stash, "--on-conflict", "bogus"])],
  plain: [c(status), c([...status, "--check"]), c([...status, "--depth", "fast"]), ...colored(status)],
  lapsed: [c(status), c([...status, "--check"])],
  cursor: [c(status), c([...status, "--depth", "fast"]), c([...status, "--check", "--depth", "fast"])],
  claude: [c(status), c([...status, "--check"]), c([...status, "--depth", "fast"]), ...colored(status)],
  "pv-nodb": [
    pv("work"), pv("work", ...both), pv("work", ...both, ...asJson), pv("work", "--scope", "project", "--project", "sub/../x"),
    pv(" work ", ...asJson), pv("work", ...asJson, "--harness", "cursor"), pv("work", ...asJson, "--harness", " "),
    pv("work", "--scope", "project", "--project", "/nope", ...asJson), pv("work@1.0.0", ...both), pv("work", "--project", ""),
    pv("work", "--scope", "project", "--project", " "), pv("work", "--scope", "bogus"), pv("work", "--format", "xml"),
    pv("work", "--scope", "fatal: x"), pv("work", "--format", "fatal: x"),
    pv(), pv(""), pv(...asJson), pv(...both, "--project", ""), pv("empty"), pv(" empty ", ...both), pv("a", "b"), ...colored(["profile", "preview", "work", ...both]),
  ],
  "pv-lib": [
    pv("plain"), pv("plain", ...both), pv("plain", ...both, ...asJson), pv("plain", "--scope", "project"), pv("lapsed", ...both),
    pv("lapsed@1.0.0"), pv("work"), pv("nope", ...both), pv("dup"), pv("shared"), pv(P("PLN"), ...both), pv(), ...colored(["profile", "preview", "plain", ...both]),
  ],
  "pv-ghost": [pv(), pv(...both), pv("ghost", ...both, ...asJson), pv("plain", ...asJson)],
  "pv-plain": [pv(), pv(...asJson), pv("plain", ...both)],
  "pv-registered": [pv("nope", ...both), pv("nope", ...asJson), pv("plain"), pv("plain", ...both, ...asJson)],
  use: [
    ...["work", "team", "servers", "plain", "shared", "dup", "stack@1.0.0", "lapsed", "pinned", "missing-dep", "published-dep", P("WRK"), "empty", "nope"].map((n) => use(n)),
    ...["work", "team", "servers", "plain", "missing-dep", "published-dep"].map((n) => use(n, ...asJson)),
    use("published-dep", "--no-pull"), use("work", "--harness", "cursor"), use("work", "--harness", "bogus"), use("work", "--harness", "codex,gemini-cli", ...asJson),
    use("work", "--on-conflict", "bogus"), use("work", "--format", "xml"), use("work", "--no-interactive"), use("work", "--yes", "--force"), ...colored(["profile", "use", "work", "--dry-run"]),
  ],
  "use-none": [use("work"), use("work", ...asJson), use("work", "--harness", "claude-code")],
  "use-mine": ["cancel", "replace", "skip", "overwrite", "prompt"].flatMap((p) => [use("servers", "--on-conflict", p), use("servers", "--on-conflict", p, ...asJson)]).concat([use("servers"), use("servers", ...asJson), use("servers", "--harness", "claude-code")]),
  "use-applied": [use("work"), use("servers"), use("servers", ...asJson), use("team"), use("team", ...asJson), use("team", "--force-remove"), use("team", "--no-pull")],
  "use-edited": [use("servers"), use("servers", "--on-conflict", "replace", ...asJson), use("team"), use("team", ...asJson), use("team", "--force-remove"), use("team", "--force-remove", ...asJson)],
  go: [
    ...["work", "team", "servers", "shared", "plain", "missing-dep", "pinned", "published-dep", "stack@1.0.0"].map((n) => go(n)),
    go("work", ...asJson), go("servers", ...asJson), go("team", ...asJson), go("published-dep", "--no-pull"), go("work", "--harness", "cursor"),
    go("work", "--harness", "bogus"), go("work", "--on-conflict", "bogus"), go("work", "--on-conflict", "prompt"), go("work", "--yes"), go("work", "--changes", "bogus"),
    ...colored(["profile", "use", "work"]),
  ],
  "go-mine": ["cancel", "replace", "skip"].flatMap((p) => [go("servers", "--on-conflict", p), go("servers", "--on-conflict", p, ...asJson)]).concat([go("servers")]),
  "go-applied": [go("servers"), go("servers", "--force"), go("servers", ...asJson), go("work"), go("work", ...asJson), go("team"), go("team", "--changes", "bogus"), go("stack@1.0.0"), go("stack@1.0.0", ...asJson)],
  "go-edited": [
    go("servers"), go("servers", "--on-conflict", "replace"), go("servers", "--force-remove"), go("team"), go("team", ...asJson), go("team", "--changes", "discard"), go("team", "--changes", "discard", ...asJson),
    go("team", "--changes", "discard", "--force-remove"), go("team", "--changes", "discard", "--force-remove", ...asJson), go("team", "--changes", "save"), go("team", "--changes", "stash"), go("team", "--changes", "nope"),
    go("work", "--changes", "discard"), go("work", "--changes", "discard", "--on-conflict", "replace"), go("team", "--changes", "discard", "--harness", "cursor"),
  ],
  "go-edited-two": [go("team"), go("team", "--changes", "discard"), go("team", "--changes", "discard", "--on-conflict", "replace", "--force-remove")],
  "go-plain": [go("work"), go("plain")],
  "go-ghost": [go("work")],
  "go-missing": [go("work"), go("missing-dep")],
  "go-broken": [go("servers"), go("team"), go("team", "--changes", "discard")],
  "go-odd": [go("servers"), go("work")],
  "use-locked": [go("work"), go("work", ...asJson), use("work"), use("work", ...asJson), use("nope")],
  "pv-cursor": [pv("nope"), pv("nope", "--scope", "project"), pv("nope", ...both, ...asJson)],
  "go-signed": [go("work"), go("servers", ...asJson), go("published-dep"), use("work"), go("absent", "--no-pull")],
  "go-registered": [go("work"), go("servers", ...asJson), go("published-dep"), use("work"), go("absent", "--no-pull")],
  "st-none": statusSome,
  "st-space": [c(status)],
  "st-applied": [...statusSome, c([...status, "--harness", "cursor"]), c([...status, "--harness", "codex", "--check"]), ...colored(status)],
  "st-edited": [...statusSome, c([...status, "--harness", "cursor"])],
  "st-mcp": [...statusSome, c([...status, "--harness", "claude-code"])],
  "st-mine": statusSome,
  "st-stack": statusSome,
  "st-work": [...statusSome, c([...status, "--harness", "cursor"])],
  "st-host": statusSome,
  "go-long": [sw("work"), sw("work", ...asJson), go("work")],
  "go-long-first": [sw("work"), sw("work", ...asJson)],
  "go-long-ghost": [sw("work"), sw("work", ...asJson)],
  "go-pinned": [sw("servers"), sw("missing-dep"), go("servers"), sw("servers", "--dry-run")],
};
// `profile switch` in the states of `profile use` above.
const switches = {
  use: [
    ...["work", "servers", "stack@1.0.0", "missing-dep", "pinned", "empty", "nope", P("WRK")].map((n) => sw(n, "--dry-run")), sw("work", "--dry-run", ...asJson), sw("missing-dep", "--dry-run", ...asJson),
    ...colored(["profile", "switch", "work", "--dry-run"]),
  ],
  "use-mine": ["cancel", "replace", "skip"].flatMap((p) => [sw("servers", "--dry-run", "--on-conflict", p), sw("servers", "--dry-run", "--on-conflict", p, ...asJson)]),
  "use-applied": [sw("servers", "--dry-run"), sw("missing-dep", "--dry-run"), sw("missing-dep", "--dry-run", ...asJson)],
  "use-locked": [sw("work"), sw("work", ...asJson), sw("work", "--dry-run"), sw("nope")],
  go: [
    ...["work", "team", "servers", "shared", "plain", "missing-dep", "pinned", "published-dep", "stack@1.0.0", "nope", P("WRK")].map((n) => sw(n)),
    sw("work", ...asJson), sw("work", "--format=json"), sw("work", "--format", "human", "--format", "json"), sw("missing-dep", ...asJson), sw("published-dep", "--no-pull"), sw("work", "--harness", "cursor"),
    sw("work", "--harness", "bogus"), sw("work", "--on-conflict", "bogus"), sw("work", "--on-conflict", "prompt"), sw("work", "--no-interactive"), sw("work", "--changes", "bogus"),
    ...colored(["profile", "switch", "work"]),
  ],
  "go-mine": ["cancel", "replace", "skip"].flatMap((p) => [sw("servers", "--on-conflict", p), sw("servers", "--on-conflict", p, ...asJson)]).concat([sw("servers")]),
  "go-applied": [
    sw("servers"), sw("servers", ...asJson), sw("work"), sw("work", ...asJson), sw("team"), sw("stack@1.0.0", ...asJson), sw("servers@1.0.0"), sw("servers@1.0.0", ...asJson),
    sw("missing-dep"), sw("missing-dep", ...asJson), sw("missing-dep", "--on-conflict", "replace"), sw("work", "--harness", "bogus"), sw("work", "--harness", "bogus", ...asJson), sw("pinned"),
  ],
  "go-edited": [
    sw("servers"), sw("team"), sw("team", ...asJson), sw("team", "--changes", "discard"), sw("team", "--changes", "discard", ...asJson), sw("team", "--changes", "discard", "--force-remove"), sw("team", "--changes", "nope"),
    sw("missing-dep", "--changes", "discard"), sw("missing-dep", "--changes", "discard", "--on-conflict", "cancel"), sw("missing-dep", "--changes", "discard", "--on-conflict", "skip", ...asJson),
  ],
  "go-ghost": [sw("work"), sw("missing-dep"), sw("missing-dep", ...asJson)],
  "go-missing": [sw("work"), sw("missing-dep")],
  "go-signed": [sw("work"), sw("missing-dep", ...asJson)],
};
for (const [state, list] of Object.entries(switches)) argvs[state].push(...list);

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

// `--colored-only` (tests/fixtures/profile-colored-runs.json): the `list`, `ls` and `show` runs
// above without environment changes, under the color settings chalk and the `preAction` hook
// read (stdout is no terminal). `status` stays out: with `--no-color` its worker thread warns.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-profile-fixtures.mjs --colored-only'
const coloredOnly = process.argv.includes("--colored-only");
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const plain = cases.splice(0, cases.length).filter((c) => !c.env && ["list", "ls", "show"].includes(c.args[1]));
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
    for (const argv of def.applied ?? []) {
      const ran = await sandboxed(home, argv);
      if (ran.code !== 0) throw new Error(`${state}: ${argv.join(" ")}: ${ran.stdout}${ran.stderr}`);
    }
    if (def.applied) {
      // The state is kept from one run: install times that tie in one and not in another would
      // order the files differently.
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec("UPDATE global_apply_snapshot_installs SET installed_at = '2024-06-01T00:00:00.' || printf('%03d', rowid) || 'Z'");
      db.exec(def.then ?? "");
      db.close();
    }
    for (const [path, content] of Object.entries(def.edits ?? {})) {
      mkdirSync(resolve(join(home, path), ".."), { recursive: true });
      writeFileSync(join(home, path), content);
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
const file = coloredOnly ? "profile-colored-runs.json" : "profile-runs.json";
if (coloredOnly && !results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
writeFileSync(join(here, "fixtures", file), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} runs in ${file}`);
