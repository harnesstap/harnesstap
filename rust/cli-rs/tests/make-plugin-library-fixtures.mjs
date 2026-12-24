// Records the local `plugin` subcommands that write (`delete`, `cut`, `fork`, `rollback`, `edit`,
// `add --to`) or check (`diff`, `doctor`, `validate`, `validate-package`) or explain (`why`), or look for newer versions (`check`, `update`)
// or stored offers (`search`), and `auto-update` and `catalog`, of
// dist/bin.js, built with HT_RELEASE=1, on a library in use: an active profile applied to
// Claude Code and Cursor files, plugins cut and edited by the original itself (`setup`), a
// marketplace and catalog plugins. For tests/fixtures.rs
// (`plugin_library_runs_match_the_original`). Each case gets its own HOME under a fixed folder
// with the state's rows, files and setup runs, then runs its argv from HOME/proj with its
// environment changes (`env`, null unsets). It records the files and rows before the argv once
// per state (paths as $HOME) and, when the argv changed them, a patch: each changed file and
// table (null: gone), with ULIDs as <id> and times as <ts>. Writes
// tests/fixtures/plugin-library-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-plugin-library-fixtures.mjs'
// Names of states after the script record only these and keep the other states' runs.
import { execFile } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-plugin-library";

const sql = (s) => (s === null ? "NULL" : typeof s === "number" ? s : `'${String(s).replaceAll("'", "''")}'`);
const AT = "2024-01-01T00:00:00.000Z";
const insert = (table, row) => `INSERT INTO ${table} (${Object.keys(row).map((k) => `"${k}"`).join(", ")}) VALUES (${Object.values(row).map(sql).join(", ")});`;
const P = (tag) => `01J0000000000000000PLUG${tag}`;
const R = (tag) => `01J00000000000000000RES${tag}`;
const ENV = "01J0000000000000000000ENV1";
const plugin = (tag, name, o = {}) => insert("plugins", {
  id: P(tag), name, version: o.version ?? "1.0.0", org_slug: o.org ?? "", catalog_slug: o.catalog ?? "",
  description: o.description ?? "", tags: JSON.stringify(o.tags ?? []), dirty: 0, frozen_at: o.frozen ?? null,
  origin: o.origin ?? "authored", origin_locator: o.locator ?? "", default_environment_id: o.env ?? null,
  ...(o.claude ? { claude_config: JSON.stringify(o.claude) } : {}), ...(o.needs ? { needs_config: JSON.stringify(o.needs) } : {}),
  ap_name: o.apName ?? "", upstream_kind: o.follows ? "extends" : o.forks ? "fork" : "", upstream_ref: o.follows ?? o.forks ?? "", upstream_version_at_link: o.at ?? "", created_at: AT, updated_at: AT,
});
const resource = (tag, type, name, content, metadata = {}, namespace = "") => insert("resources", {
  id: R(tag), type, name, description: `About ${name}`, content, metadata: JSON.stringify(metadata), source: "manual",
  namespace, origin_kind: "manual", origin_ref: "", content_hash: "", created_at: AT, updated_at: AT,
});
const attach = (tag, ...resources) => resources.map((r, order) => insert("plugin_resources", {
  plugin_id: P(tag), resource_id: R(r), order, harness_scope: "all",
}));

const library = [
  insert("environments", { id: ENV, name: "staging", created_at: AT, updated_at: AT }),
  resource("LNT", "skill", "lint", "---\nname: lint\ndescription: Lint\n---\nRun the linter.\n"),
  resource("DEP", "skill", "deploy", "---\nname: deploy\ndescription: Deploy\n---\nShip it.\n"),
  resource("STY", "rule", "style", "Use tabs.", { globs: ["*.ts"], alwaysApply: false }),
  resource("CMD", "command", "review", "Review the diff."),
  plugin("WRK", "work", { tags: ["profile"], description: "Everyday setup" }), ...attach("WRK", "LNT", "STY"),
  // `mine`: cut twice, then edited; `calm`: cut once and clean; `plain`: never cut.
  plugin("MIN", "mine", { description: "Team baseline", tags: ["team", "core"], env: ENV, claude: { marketplaces: { m: { source: "github", repo: "acme/m" } } }, needs: ["node"] }),
  ...attach("MIN", "LNT", "DEP"),
  plugin("CLM", "calm"), ...attach("CLM", "STY"),
  plugin("PLN", "plain", { version: "0.1.0" }),
  plugin("OLD", "legacy", { version: "dev" }),
  plugin("UNI", "caf\u00e9"),
  plugin("MKT", "toolkit", { origin: "upstream", locator: "toolkit@market-a", description: "From a marketplace", tags: ["tools"], claude: { marketplaces: { m: { source: "github", repo: "acme/m" } } }, needs: ["git"] }),
  ...attach("MKT", "CMD", "LNT"),
  plugin("SPC", "My Tools", { origin: "upstream", version: "weekly" }),
  plugin("CAT", "shared", { origin: "catalog", org: "acme", catalog: "internal", locator: "acme/internal/shared-slug@1.2.0", version: "1.2.0" }), ...attach("CAT", "DEP"),
  plugin("CA2", "Display Name", { origin: "catalog", org: "acme", catalog: "internal", apName: "display" }),
  plugin("TKN", "toolkit-taken", { origin: "upstream" }), plugin("TK2", "toolkit-taken-fork"),
  plugin("FRZ", "iced", { frozen: "2024-02-01T00:00:00.000Z" }),
].flat().join("\n");

// For `edit`: names found twice, a plugin that keeps in sync with `mine`, a cached catalog.
const editing = [
  library,
  resource("DU1", "skill", "twin", "---\nname: twin\ndescription: One\n---\nOne.\n", {}, "acme"),
  resource("DU2", "skill", "twin", "---\nname: twin\ndescription: Two\n---\nTwo.\n", {}, "beta"),
  resource("NSP", "skill", "scoped", "---\nname: scoped\ndescription: Scoped\n---\nScoped.\n", {}, "acme"),
  insert("environments", { id: "01J0000000000000000000ENV2", name: "prod", created_at: AT, updated_at: AT }),
  plugin("CHI", "child", { follows: "mine" }),
].join("\n");
const catalog = {
  indexVersion: 2, warnings: ["Skipped evil: source path leaves the marketplace repository.", "Skipped twice: source path leaves the marketplace repository."],
  plugins: [{ name: "web", version: "1.2.0" }, { name: "twice", version: "1.0.0" }],
};
const spec = (...attachments) => JSON.stringify({ attachments });

const states = {
  lib: {
    sql: library,
    files: { ".claude/settings.json": "{}\n", ".cursor/mcp.json": "{}\n", "proj/README.md": "x\n" },
    setup: [
      ["plugin", "cut", "mine", "--version", "1.1.0"], ["plugin", "cut", "mine", "--version", "2.0.0"],
      ["plugin", "edit", "mine", "--add", "style", "--type", "rule"], ["plugin", "edit", "mine", "--remove", "lint", "--type", "skill"],
      ["plugin", "cut", "calm", "--version", "1.1.0"], ["profile", "use", "work", "--harness", "claude-code,cursor"],
    ],
  },
};

states.edit = {
  sql: editing,
  files: {
    ...states.lib.files,
    ".harnesstap/cache/marketplaces/market-a/catalog.json": JSON.stringify(catalog),
    "proj/same.json": spec({ key: "skill:lint" }, { key: "skill:deploy" }, { key: "plugin:plain" }, { key: "plugin:web@market-a" }),
    "proj/swap.json": spec({ key: "rule:style", type: "rule" }, { key: "skill:scoped@acme" }, { key: "plugin:legacy", version_constraint: "*", embed: true }, { key: "nope:x" }, { key: 3 }),
    "proj/null.json": spec({ key: "plugin:iced", version_constraint: null, embed: null }),
    "proj/empty.json": spec(),
    "proj/cycle.json": spec({ key: "plugin:calm" }),
    "proj/version.json": spec({ key: "plugin:iced", version_constraint: "not a range" }),
    "proj/sync.json": spec({ key: "plugin:iced", sync: true }),
    "proj/none.json": "{}", "proj/list.json": "[1]", "proj/nil.json": "null", "proj/bad.json": "{\"attachments\": [}", "proj/blank.json": "",
  },
  setup: [
    ["plugin", "cut", "mine", "--version", "1.1.0"],
    ["plugin", "edit", "mine", "--add", "plain", "--type", "plugin"],
    ["plugin", "edit", "mine", "--add", "plugin:web@market-a", "--version", "^1.0.0"],
    ["plugin", "edit", "calm", "--add", "mine", "--type", "plugin", "--version", "^1.0.0"],
    ["profile", "use", "work", "--harness", "claude-code,cursor"],
  ],
};

// For `why`: plugins that need each other, applied to HOME/proj, and other folders' lockfiles.
const taught = (tag, name, body) => resource(tag, "skill", name, `---\nname: ${name}\ndescription: ${name}\n---\n${body}\n`);
const envVar = (tag, name, value) => resource(tag, "env_var", name, "", { key: "TOKEN_URL", value, required: false });
const needing = (name, on, version) => ["plugin", "edit", name, "--add", on, "--type", "plugin", ...(version ? ["--version", version] : [])];
const locked = (root, ...entries) => `lockfile_version: "1"\nroot: ${root}\ndependencies: ${JSON.stringify(entries)}\n`;
states.why = {
  sql: [
    library,
    taught("AL1", "alpha", "One."), insert("resources", {
      id: R("AL2"), type: "skill", name: "alpha", description: "alpha", content: "---\nname: alpha\ndescription: alpha\n---\nTwo.\n", metadata: "{}", source: "manual",
      namespace: "other", origin_kind: "manual", origin_ref: "", content_hash: "", created_at: AT, updated_at: AT,
    }),
    envVar("EV1", "url-one", "http://one.invalid"), envVar("EV2", "url-two", "http://two.invalid"),
    plugin("COR", "core"), ...attach("COR", "AL1", "STY"),
    plugin("BAS", "base", { version: "2.1.0" }), ...attach("BAS", "AL2", "STY"),
    plugin("TOP", "top"), ...attach("TOP", "LNT"),
    plugin("LEF", "left"), ...attach("LEF", "AL1", "EV1"),
    plugin("RIG", "right"), ...attach("RIG", "AL2"),
    plugin("RI2", "right-env"), ...attach("RI2", "EV2"),
    plugin("TIE", "tie"), plugin("CLA", "clash"), plugin("FAR", "far"), plugin("PAI", "pair"), plugin("UPP", "upper"), plugin("DEE", "deep"),
  ].flat().join("\n"),
  files: {
    ...states.lib.files,
    "proj/other/apm.lock.yaml": locked("tie", { name: "left", version: "9.9.9" }, { name: "right", version: "1.0.0" }),
    "proj/unknown/apm.lock.yaml": locked("gone"),
    "proj/noroot/apm.lock.yaml": 'lockfile_version: "1"\nplugins: []\n',
    "proj/escape/apm.lock.yaml": locked('"\\e[31mred\\u202e"'),
    "proj/future/apm.lock.yaml": 'lockfile_version: "3"\n', "proj/list/apm.lock.yaml": "- 1\n", "proj/broken/apm.lock.yaml": "a: [1\n",
  },
  setup: [
    needing("base", "core", "^1.0.0"), needing("top", "base", "^2.0.0"), needing("top", "core"),
    needing("tie", "left"), needing("tie", "right"), needing("clash", "left"), needing("clash", "right-env"),
    needing("far", "core", "^1.0.0"), needing("far", "caf\u00e9"),
    ["apply", "top", "--project", "$HOME/proj", "--harness", "claude-code"],
    ["plugin", "cut", "core", "--version", "2.0.0"],
    needing("pair", "base"), needing("pair", "core", "^2.0.0"),
    needing("upper", "core", "^2.0.0"), needing("deep", "base"), needing("deep", "upper"),
  ],
};

// For `show` and `versions`: dates on both sides of clock changes, names found in several ways,
// text that drives a terminal.
const dated = {
  summer: "2024-07-01T12:00:00.000Z", before: "2024-03-10T06:59:59.000Z", after: "2024-03-10T07:00:00.000Z",
  first: "2024-11-03T05:30:00.000Z", second: "2024-11-03T06:30:00.000Z", old: "1999-12-31T23:59:59.999Z",
};
states.show = {
  sql: [
    library,
    ...Object.entries(dated).map(([name, at], i) => plugin(`D0${i}`, name).replaceAll(AT, at)),
    plugin("LNS", "lines", { description: "First line.\nSecond line.\n\nLast." }),
    plugin("ESC", "escape", { description: "red \u001b[31mtext", tags: ["a\u202eb"] }),
    resource("ESC", "rule", "bad\u001b[2Jrule", "x"), ...attach("ESC", "ESC"),
  ].flat().join("\n"),
};

// For `check` and `update`: links to parents in the library, results stored earlier, plugins
// without an origin to ask (`synced`), and names in a library that has some (`origin`). For
// `search`: the stored catalogs of `origin`.
const checked = (name, ref, o = {}) => insert("upstream_checks", {
  plugin_name: name, ref, local_version: o.local ?? "1.0.0", latest_in_range: o.range ?? "", latest_major: o.major ?? "",
  status: o.status ?? "current", checked_at: AT, dismissed_version: o.dismissed ?? "", message: o.message ?? "",
});
const FROZEN = "2024-02-01T00:00:00.000Z";
states.synced = {
  sql: [
    plugin("BS1", "base", { frozen: FROZEN }), plugin("BS2", "base", { version: "1.4.0", frozen: FROZEN }), plugin("BS3", "base", { version: "2.1.0" }),
    plugin("LEG", "legacy", { version: "dev" }),
    plugin("FOL", "follower", { follows: "base@^1.0.0", at: "1.0.0" }), plugin("NEW", "newest", { follows: "base@^2.0.0", at: "2.0.0" }),
    plugin("FRK", "forked", { forks: "base@^1.0.0", at: "1.0.0" }), plugin("AWY", "away", { forks: "gone@^1.0.0", at: "1.0.0" }),
    plugin("SET", "settled", { forks: "base@^1.0.0", at: "1.0.0" }), plugin("MVD", "moved", { follows: "base@^1.0.0", at: "1.0.0" }),
    plugin("ODD", "odd", { forks: "base@weird", at: "" }), plugin("UNV", "unversioned", { forks: "legacy@*", at: "" }), plugin("BAR", "bare", { follows: "base" }),
    plugin("TW1", "twice", { forks: "base@^1.0.0", at: "1.0.0" }), plugin("TW2", "twice", { version: "1.1.0", forks: "base@^1.0.0", at: "1.4.0" }),
    plugin("OLD", "stopped", { follows: "base@^1.0.0", frozen: FROZEN }),
    plugin("UP1", "nowhere", { origin: "upstream" }), plugin("UP2", "nowhere", { origin: "upstream", version: "2.0.0" }), plugin("UP3", "held", { origin: "upstream", frozen: FROZEN }),
    plugin("CT1", "loose", { origin: "catalog", version: "dev" }),
    checked("vanished", "base@^1.0.0"), checked("follower", "old@^1.0.0", { status: "update", range: "1.2.0" }),
    checked("settled", "base@^1.0.0", { status: "update", range: "1.4.0", dismissed: "1.4.0" }), checked("moved", "base@^1.0.0", { dismissed: "2.1.0" }),
    insert("notifications", { id: "01J0000000000000000NTF0001", kind: "update_available", title: "Told", body: "", plugin_name: "forked", payload: '{"version":"1.4.0"}', created_at: AT }),
  ].join("\n"),
  files: { "proj/README.md": "x\n" },
};
states.cleared = { sql: states.synced.sql, files: { ".harnesstap/upstream-update.lock": "4000000\n" } };
states.blank = { sql: "", files: {} };
const offers = {
  "market-a": [
    { name: "web", ref: "web@market-a", version: "1.2.0", description: "Web tools for HTTP work", tags: ["http"], contents: [{ type: "skill", name: "fetcher", description: "Gets a page" }], flavor: "claude" },
    { name: "Upper", ref: "Upper@market-a", version: "0123456789abcdef", manifestVersion: " 3.0.0 " },
    { name: "a-plugin-with-a-rather-long-name", ref: "a-plugin-with-a-rather-long-name@market-a", description: "A description that goes on for longer than the column that holds it is wide", contents: [{ name: "bare" }] },
  ],
  "cursor-public": [{ name: "cursor-tool", ref: "cursor-tool@cursor-public", description: "Built in" }],
};
states.origin = {
  sql: [library, plugin("TKB", "toolkit-b", { origin: "upstream", locator: "toolkit@market-a", version: "0.9.0" })].join("\n"),
  files: {
    ".harnesstap/config.jsonc": JSON.stringify({ plugins: { marketplaces: ["market-a", "missing"].map((name) => ({ name, url: `https://example.invalid/${name}.git`, platforms: ["claude-code"] })) } }),
    ...Object.fromEntries(Object.entries(offers).map(([name, plugins]) => [`.harnesstap/cache/marketplaces/${name}/catalog.json`, JSON.stringify({ indexVersion: 2, plugins })])),
  },
};

// For `editor`: plugins with resources of every type, dependencies kept inside, and names,
// versions and metadata the package format does not take.
const server = (tag, name, metadata) => resource(tag, "mcp_server", name, "{}", metadata);
const change = (tag, columns) => `UPDATE plugins SET ${Object.entries(columns).map(([k, v]) => `${k} = ${sql(v)}`).join(", ")} WHERE id = '${P(tag)}';`;
const scope = (tag, res, ...harnesses) => `UPDATE plugin_resources SET harness_scope = ${sql(JSON.stringify(harnesses))} WHERE plugin_id = '${P(tag)}' AND resource_id = '${R(res)}';`;
const embedding = (tag, res, name, constraint) => [
  resource(res, "plugin", name, "{}", { source_kind: "local", ...(constraint ? { version_constraint: constraint } : {}), sync_status: "never_synced", portable: "embed" }), ...attach(tag, res),
];
const opaque = (tag, path, content, encoding = "utf8") => insert("plugin_opaque_files", { plugin_id: P(tag), relative_path: path, encoding, content });
states.editor = {
  sql: [
    library,
    resource("S01", "skill", "My Skill", "Body.\n"), resource("S02", "skill", "my-skill", "---\nname: my-skill\ndescription: Own\n---\nOther.\n"), resource("S03", "skill", "my_skill", ""), resource("S04", "skill", "\u00c9tude", "Accents \u2603 \ud83d\ude00.\n"),
    plugin("SKL", "skills"), ...attach("SKL", "S01", "S02", "S03", "S04", "LNT"),
    server("M01", "local", { transport: "stdio", command: "node", args: ["a.js", "--x"], env: { API_TOKEN: "abc", MODE: "fast", REF: "${HOME_VALUE}" }, cwd: "./sub", enabled: true, mode: "required" }),
    server("M02", "remote", { transport: "http", url: "https://example.invalid/mcp", headers: { Authorization: "Bearer abc", "X-Plain": "1" } }),
    server("M03", "events", { transport: "http", url: "https://example.invalid/sse", http_transport: "sse" }), server("M04", "typed", { transport: "http", url: "https://example.invalid/t", connection_type: "ws" }),
    server("M05", "10", { transport: "stdio", command: "ten" }), server("M06", "nothing", { transport: "stdio" }), server("M07", "Bad name!", { transport: "stdio", command: "x" }),
    plugin("SRV", "servers"), ...attach("SRV", "M01", "M02", "M03", "M04", "M05"),
    plugin("SV2", "servers-odd"), ...attach("SV2", "M06", "M07"),
    resource("I01", "instruction", "house", "Be kind.\n", { scope: "global", order: 2 }), resource("A01", "agent", "helper", "Help.", { model: "opus", tools: ["Read", "Bash"], color: null }),
    resource("H01", "hook", "guard", '{"x":1}', { event: "PreToolUse", matcher: "Bash", handlers: [{ type: "command", command: "echo 'hi' \"there\"", timeout: 5 }] }), resource("H02", "hook", "after", "", { event: "Stop", ratio: 1.5, big: 12345678901 }),
    resource("P01", "permission", "allow-git", "Bash(git:*)", { action: "allow", patterns: [] }), resource("V01", "env_var", "token", "", { key: "TOKEN", value: "v\n2", required: true }), resource("V02", "env_var", "plain-var", "", { value: "" }),
    resource("X01", "model_config", "fast", "", { model: "m-1", options: { depth: { n: 1 } } }),
    plugin("ALL", "everything", { version: "2.3.4", description: "All \"kinds\"\nof it", tags: ["profile", "b", "a"], env: ENV, claude: { marketplaces: { m: { source: "github", repo: "acme/m" } }, enabledPlugins: { "x@m": true } }, needs: ["node", "git"], apName: "every-thing" }),
    ...attach("ALL", "LNT", "STY", "CMD", "I01", "A01", "H01", "H02", "P01", "V01", "V02", "X01", "M01", "DEP"), scope("ALL", "LNT", "cursor", "claude-code"), scope("ALL", "STY", "cursor"),
    change("ALL", { author_json: '{"name":"Ann","email":"a@example.invalid"}', homepage: "https://example.invalid", repository: "https://example.invalid/r", license: "MIT", opaque_extensions: '{"com.other":{"b":[1,2.5],"a":null}}' }),
    opaque("ALL", "docs/note.md", "Kept.\n"), opaque("ALL", "logo.png", "iVBORw0KGgo=", "base64"), opaque("ALL", "plugin.json", "{}"),
    plugin("INN", "inner", { version: "0.2.0" }), ...attach("INN", "S01", "M04"), plugin("MID", "middle"), ...attach("MID", "STY"), ...embedding("MID", "D01", "inner"),
    plugin("OUT", "outer", { follows: "mine@^1.0.0", at: "1.0.0" }), ...attach("OUT", "CMD"), ...embedding("OUT", "D02", "middle", "^1.0.0"),
    ...["skill:deploy", "rule:style"].map((entry) => insert("plugin_excludes", { plugin_id: P("OUT"), entry, created_at: AT })),
    plugin("LST", "lost"), ...embedding("LST", "D03", "absent"),
    plugin("CY1", "ring"), plugin("CY2", "gnir"), ...embedding("CY1", "D04", "gnir"), ...embedding("CY2", "D05", "ring"),
    plugin("FRE", "refers"), resource("D06", "plugin", "calm", "{}", { source_kind: "local", sync_status: "never_synced", portable: "reference" }), ...attach("FRE", "D06"),
    plugin("FKD", "forked", { forks: "mine@^1.0.0", at: "1.0.0" }), plugin("EXT", "gone-parent", { follows: "nowhere@^1.0.0" }),
    resource("BD1", "rule", "a/b", "Nested."), plugin("SLA", "nested"), ...attach("SLA", "BD1"), resource("BD2", "rule", "../../../up", "Up."), plugin("UPW", "upward"), ...attach("UPW", "BD2"),
    opaque("ODF", "../out.txt", "x"), plugin("ODF", "outside"),
    plugin("DRT", "unsaved"), change("DRT", { dirty: 1 }), plugin("DR2", "unsaved-upstream", { origin: "upstream" }), change("DR2", { dirty: 1 }),
    plugin("LIC", "badurl"), change("LIC", { homepage: "not a url", license: "" }), plugin("PRE", "early", { version: "1.0.0-beta.1+b" }),
  ].flat().join("\n"),
  files: { "proj/README.md": "x\n", ".harnesstap/plugins/calm@1.0.0.ap.json": "old\n" },
};
states.editorbare = { sql: "", files: {} };
states.editorblocked = { sql: library, files: { ".harnesstap/plugins/calm@1.0.0.ap.json/x": "a folder\n" } };

// For `create --on-conflict replace` and `from-project` of a plugin the library holds.
states.replace = {
  sql: library,
  files: {
    ...states.lib.files,
    // `lint` differs from the library's, `deploy` is the same file, `extra` is new.
    "proj/.claude/skills/lint/SKILL.md": "---\nname: lint\ndescription: Lint\n---\nAnother linter.\n",
    "proj/.claude/skills/deploy/SKILL.md": "---\nname: deploy\ndescription: Deploy\n---\nShip it.\n",
    "proj/.claude/skills/extra/SKILL.md": "---\nname: extra\ndescription: Extra\n---\nMore.\n",
    "proj/.cursor/rules/style.mdc": "---\ndescription: Style\nglobs: \"*.ts\"\n---\nUse spaces.\n",
    "same/.claude/skills/deploy/SKILL.md": "---\nname: deploy\ndescription: Deploy\n---\nShip it.\n",
    "blank/README.md": "x\n",
    "source/.claude-plugin/plugin.json": '{"name": "source"}', "source/skills/lint/SKILL.md": "---\nname: lint\ndescription: Lint\n---\nFrom a plugin.\n",
    "source/commands/review.md": "Look at it.\n",
  },
  setup: states.lib.setup,
};

// For `add --to`: a marketplace in each place the original looks for one.
const listing = (...names) => JSON.stringify({ name: "x", plugins: names.map((name) => ({ name, source: "./x" })) });
const registered = ["market-a", "bare", "elsewhere", "cloned", "broken", "unlisted", "both", "old", "org/tools"];
states.add = {
  sql: editing,
  files: {
    ...states.lib.files,
    ".harnesstap/config.jsonc": JSON.stringify({ plugins: { marketplaces: registered.map((name) => ({ name, url: `https://example.invalid/${name}.git`, platforms: ["claude-code"] })) } }),
    ".harnesstap/cache/marketplaces/market-a/catalog.json": JSON.stringify(catalog),
    ".harnesstap/cache/marketplaces/cloned/marketplace.json": listing("one"),
    ".harnesstap/cache/marketplaces/broken/.claude-plugin/marketplace.json": "{", ".harnesstap/cache/marketplaces/broken/.cursor-plugin/marketplace.json": listing("one"),
    ".harnesstap/cache/marketplaces/unlisted/marketplace.json": "{}",
    ".harnesstap/cache/marketplaces/both/marketplace.json": listing("one"), ".harnesstap/cache/marketplaces/both/catalog.json": JSON.stringify({ ...catalog, warnings: [] }),
    ".harnesstap/cache/marketplaces/old/catalog.json": JSON.stringify({ plugins: catalog.plugins }),
    ".claude/plugins/marketplaces/hosted/.claude-plugin/marketplace.json": listing("one"),
    ".claude/plugins/known_marketplaces.json": JSON.stringify({ elsewhere: { source: { source: "github", repo: "acme/else" }, installLocation: "$HOME/clones/else" }, hosted: { installLocation: "$HOME/gone" } }),
    "clones/else/.github/plugin/marketplace.json": listing("one"),
  },
  setup: [
    ["plugin", "cut", "mine", "--version", "1.1.0"], ["plugin", "edit", "mine", "--add", "plain", "--type", "plugin"],
    ["profile", "use", "work", "--harness", "claude-code,cursor"],
  ],
};

// For `diff` and `doctor`: a plugin with every finding, plugins installed from a package, and
// packages in the project.
const skill = (name, body = "Do it.") => `---\nname: ${name}\ndescription: About ${name}\n---\n${body}\n`;
const manifest = (name, o = {}) => JSON.stringify({ $schema: "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json", name, version: "1.0.0", description: "A package", ...o });
const packaged = (root, files) => Object.fromEntries(Object.entries(files).map(([path, content]) => [`${root}/${path}`, content]));
const installedKit = {
  "plugin.json": manifest("kit"), "skills/good/SKILL.md": skill("good"), "skills/plain/SKILL.md": "No frontmatter.\n", "skills/other/SKILL.md": skill("another"),
  "skills/yaml/SKILL.md": "---\nname: yaml\ndescription: a: b\n---\nx\n", "commands/run.md": "Run.\n", "rules/tabs.md": "Tabs.\n", "agents/.hidden.md": "x\n",
  "mcp.json": JSON.stringify({ mcpServers: { ok: { command: "npx", args: ["x"] }, up: { command: "../../x" }, none: {} } }),
};
const niceKit = {
  "plugin.json": manifest("nicekit", { extensions: { "com.harnesstap": { sourceName: " Nice Kit " } } }),
  "skills/good/SKILL.md": skill("good"), "skills/plain/SKILL.md": "No frontmatter.\n", "skills/other/SKILL.md": skill("another"), "rules/tabs.md": "Tabs.\n",
  "skills/yaml/SKILL.md": "---\nname: yaml\ndescription: a: b\n---\nx\n",
};
const envelope = (files) => JSON.stringify({ schema: "urn:harnesstap:ap-package:v1", files: Object.fromEntries(Object.entries(files).map(([path, content]) => [path, { encoding: "utf8", content }])) });
const pkgA = { "plugin.json": manifest("pack", { keywords: ["a", "b"] }), "skills/one/SKILL.md": skill("one"), "skills/two/SKILL.md": skill("two") };
const pkgB = { "plugin.json": manifest("pack", { version: "2.0.0", description: "Another", keywords: ["a"] }), "skills/alpha/SKILL.md": skill("alpha"), "skills/one/SKILL.md": skill("one"), "skills/two/SKILL.md": skill("two", "Changed.") };
const installRow = (name, path) => insert("plugin_install_files", { plugin_name: name, plugin_version: "1.0.0", relative_path: path, content_hash: "sha256:0" });
const pin = (tag, ref, metadata) => insert("resources", {
  id: R(tag), type: "plugin", name: ref.split("@")[0].split("/").pop(), description: "", content: ref, metadata: JSON.stringify(metadata), source: "manual",
  namespace: ref.split("@")[1] ?? "", origin_kind: "manual", origin_ref: ref, content_hash: "", created_at: AT, updated_at: AT,
});
states.check = {
  sql: [
    editing,
    resource("BRU", "rule", "blank", "  \n"), resource("BMC", "mcp_server", "nocommand", "", { transport: "stdio" }), resource("BMU", "mcp_server", "nourl", "", { transport: "http", command: "x" }),
    resource("GMC", "mcp_server", "fine", "", { transport: "stdio", command: "npx" }), resource("GMU", "mcp_server", "web", "", { url: "https://example.invalid" }),
    resource("BPE", "permission", "Bash", "", { action: "maybe", pattern: "Bash" }), resource("GPE", "permission", "Read", "", { action: "allow", pattern: "Read" }),
    resource("BEN", "env_var", "KEY", "", { key: "KEY" }), resource("GEN", "env_var", "EMPTY", "", { key: "EMPTY", value: "" }), resource("BMO", "model_config", "model", "", {}),
    resource("CAF", "skill", "caf\u00e9", ""),
    pin("PI1", "bare", { source_kind: "marketplace", version_constraint: "bogus range" }), pin("PI2", "sha@market-a", { source_kind: "marketplace", version_constraint: "0123456789abcdef0123456789abcdef01234567" }),
    pin("PI3", "https://example.invalid/acme/tool.git", { source_kind: "git", version_constraint: "latest" }), pin("PI4", "https://example.invalid/acme/other.git", { source_kind: "git", version_constraint: "a b" }),
    pin("PI5", "https://example.invalid/acme/fixed.git", { source_kind: "git", version_constraint: "#main" }), pin("PI6", "good@market-a", { source_kind: "marketplace", version_constraint: "^1.0.0" }),
    plugin("BRK", "broken", { claude: { marketplaces: { m: { source: "github" }, n: { source: { source: "github" } }, o: {} }, plugins: [{ id: "bare" }, { id: "x@y" }] } }),
    ...attach("BRK", "BRU", "BMC", "BMU", "GMC", "GMU", "BPE", "GPE", "BEN", "GEN", "BMO", "DU1", "DU2", "PI1", "PI2", "PI3", "PI4", "PI5", "PI6"),
    plugin("WID", "wide"), ...attach("WID", "CAF"),
    plugin("KIT", "kit", { origin: "upstream" }), ...attach("KIT", "LNT", "PI6"), installRow("kit", "plugin.json"),
    plugin("NIC", "nicekit", { origin: "upstream" }), ...attach("NIC", "LNT"), installRow("nicekit", "plugin.json"),
    plugin("BAD", "badkit"), ...attach("BAD", "LNT"), installRow("badkit", "plugin.json"),
    plugin("GON", "gonekit"), ...attach("GON", "LNT"), installRow("gonekit", "plugin.json"),
    plugin("EMK", "emptykit", { origin: "catalog", org: "acme", catalog: "internal", locator: "acme/internal/emptykit@1.0.0" }), installRow("emptykit", "plugin.json"),
    plugin("TW1", "Same Name", { origin: "catalog", org: "acme", catalog: "internal", locator: "acme/internal/dup" }), plugin("TW2", "Other Name", { origin: "catalog", org: "beta", catalog: "internal", locator: "beta/internal/dup" }),
  ].join("\n"),
  files: {
    ...states.lib.files,
    ...packaged(".harnesstap/cache/agent-plugins/kit/1.0.0", installedKit),
    ...packaged(".harnesstap/cache/agent-plugins/nicekit/1.0.0", niceKit),
    ...packaged(".harnesstap/cache/agent-plugins/badkit/1.0.0", { "plugin.json": "{" }),
    ...packaged(".harnesstap/cache/agent-plugins/emptykit/1.0.0", { "plugin.json": manifest("emptykit"), "rules/tabs.md": "Tabs.\n" }),
    ...packaged("proj/a", pkgA), ...packaged("proj/b", pkgB), ...packaged("proj/kit", installedKit),
    ...packaged("proj/badjson", { "plugin.json": "{" }), ...packaged("proj/noname", { "plugin.json": "{}" }), "proj/folder/README.md": "x\n",
    "proj/a.ap.json": envelope(pkgA), "proj/b.AP.JSON": envelope(pkgB), "proj/bad.ap.json": "{", "proj/schema.ap.json": "{\"schema\":\"x\"}", "proj/escape.ap.json": envelope({ "../x": "y" }),
  },
  setup: [
    ["plugin", "cut", "mine", "--version", "1.1.0"], ["plugin", "edit", "mine", "--add", "plain", "--type", "plugin"],
    ["plugin", "edit", "mine", "--remove", "lint", "--type", "skill"], ["plugin", "edit", "mine", "--add", "lint", "--type", "skill"],
    ["profile", "use", "work", "--harness", "claude-code,cursor"],
  ],
};

// For `validate` and `validate-package`: packages as an author has them, no plugin.
const mcp = (mcpServers, o = {}) => JSON.stringify({ $schema: "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json", mcpServers, ...o });
const stdio = (command, o = {}) => ({ type: "stdio", command, ...o });
const full = {
  "plugin.json": manifest("full", { version: "weekly", color: "red", extensions: { "com.harnesstap": { sourceName: "Full Kit", skillNames: { good: "Good One" } }, "org.example": 3 } }),
  "skills/good/SKILL.md": skill("good"), "skills/good/scripts/run.sh": "echo\n", "skills/plain/SKILL.md": "No frontmatter.\n", "skills/other/SKILL.md": skill("another"), "skills/bare/SKILL.md": "---\ndescription: x\n---\nx\n",
  "skills/yaml/SKILL.md": "---\nname: yaml\ndescription: a: b\n---\nx\n", "skills/quiet/SKILL.md": "---\nname: quiet\n---\nx\n", "rules/tabs.md": "Tabs.\n", "instructions/x.MD": "x\n", "mcp-servers/s.json": "{}", "rules/.keep": "",
  "mcp.json": mcp({ ok: stdio("npx", { args: ["x"] }), web: { type: "streamable-http", url: "https://example.invalid/mcp" }, here: stdio("./bin/run", { cwd: "${PLUGIN_ROOT}" }), data: stdio("npx", { cwd: "${PLUGIN_DATA}/x" }),
    up: stdio("../x"), away: stdio("./../x"), abs: stdio("/bin/sh"), plain: { type: "sse", url: "http://example.invalid" }, odd: stdio("npx", { color: 1 }), kind: { command: "x" }, cwd: stdio("npx", { cwd: "/tmp" }) }),
  "bin/run": "#!/bin/sh\n",
};
const linked = {
  "plugin.json": manifest("linked"), "real/one/SKILL.md": skill("one"), "real/tool": "x\n", "skills/two/SKILL.md": { $link: "../../real/two.md" }, "real/two.md": skill("two"), "skills/one": { $link: "../real/one" },
  "skills/three/SKILL.md": { $link: "../../../outside/three.md" }, "skills/gone/SKILL.md": { $link: "nowhere" }, "loop": { $link: "." },
  "bin/in": { $link: "../real/tool" }, "bin/out": { $link: "../../outside/tool" }, "bin/abs": { $link: "/bin/sh" }, "bin/spin": { $link: "spin" }, "bin/missing": { $link: "nowhere" }, "work": { $link: "../outside" },
  "mcp.json": mcp({ in: stdio("./bin/in"), out: stdio("./bin/out"), abs: stdio("./bin/abs"), spin: stdio("./bin/spin"), missing: stdio("./bin/missing"), none: stdio("./bin/none"), work: stdio("npx", { cwd: "./work" }), root: stdio("npx", { cwd: "${PLUGIN_ROOT}/work" }), data: stdio("npx", { cwd: "${PLUGIN_DATA}/work" }) }),
};
const { $schema: _, ...unmarked } = JSON.parse(manifest("unmarked"));
states.validate = {
  sql: "",
  files: {
    ...packaged("proj/full", full), ...packaged("proj/linked", linked), "proj/outside/three.md": skill("three"), "proj/outside/tool": "x\n", "proj/alias": { $link: "a" }, "proj/alias-full": { $link: "full" },
    ...packaged("proj/a", pkgA), "proj/a.ap.json": envelope(pkgA), "proj/full.ap.json": envelope(full),
    ...packaged("proj/unmarked", { "plugin.json": JSON.stringify(unmarked) }), ...packaged("proj/legacy", { "plugin.json": JSON.stringify({ $schema: "https://agentplugins.org/schema/v1/plugin.schema.json", ...unmarked, name: "legacy" }) }),
    ...packaged("proj/other", { "plugin.json": JSON.stringify({ $schema: "https://example.invalid/x", ...unmarked }) }),
    ...packaged("proj/places", { "plugin.json": manifest("places"), "skills": "x\n", "mcp.json/x": "x\n" }), ...packaged("proj/badmcp", { "plugin.json": manifest("badmcp"), "mcp.json": "{" }),
    ...packaged("proj/oddmcp", { "plugin.json": manifest("oddmcp"), "mcp.json": mcp({}, { color: 1 }) }), ...packaged("proj/oldmcp", { "plugin.json": manifest("oldmcp"), "mcp.json": JSON.stringify({ mcpServers: { ok: { command: "npx" } } }) }),
    ...packaged("proj/badname", { "plugin.json": manifest("Bad Name", { color: 1, extensions: 3 }), "skills": "x\n" }), ...packaged("proj/badyaml", { "plugin.json": manifest("badyaml"), "agents/x.md": "---\na: b: c\n---\nx\n" }),
    ...packaged("proj/badjson", { "plugin.json": "{" }), ...packaged("proj/noname", { "plugin.json": "{}" }), ...packaged("proj/badunmarked", { "plugin.json": "{\"name\":\"Bad Name\"}" }), ...packaged("proj/listed", { "plugin.json": "[]" }), "proj/folder/README.md": "x\n", "proj/note.txt": "x\n", "proj/bad.zip": "x\n",
    "proj/bad.ap.json": "{", "proj/schema.ap.json": "{\"schema\":\"x\"}", "proj/escape.ap.json": envelope({ "../x": "y" }),
    ...packaged("proj/kit", installedKit),
  },
};

// For `auto-update` and `catalog`: a config with comments and other keys, one the original only
// half understands, one it can't parse, and none at all.
const goesTo = (tag, org, catalog) => insert("plugin_publish_targets", { plugin_id: P(tag), org_slug: org, catalog_slug: catalog, created_at: AT });
const bound = [library, goesTo("MIN", "beta", "tools"), goesTo("MIN", "acme", "internal"), goesTo("MIN", "gone", "away"), goesTo("CLM", "gone", "away")].join("\n");
states.catalog = {
  sql: bound,
  files: {
    ".harnesstap/config.jsonc": `{
  // kept only by the parser
  "updates": { "mode": "install", "frequency": "weekly", "extra": 1 },
  "plugins": { "refreshMaxAgeHours": 3, },
  "catalog": {
    "cloudBaseUrl": "https://cloud.example.invalid//",
    "connectedOrgs": [" Acme ", "beta", "acme", "HarnessTap-Cloud", "", 7],
    "connectedPlugins": ["acme/internal/web", "acme//internal/web", "beta/tools/x"],
    "publicCatalog": false,
    "other": true,
    "registered": [{ "org": "Beta", "catalog": "Tools", "account": " me " }, { "org": "acme", "catalog": "internal" }, { "org": "acme", "catalog": "Alpha" }, { "org": "ACME", "catalog": "internal", "account": "late" }, { "org": 3, "catalog": "x" }, null],
  },
}
`,
  },
};
states.catalogodd = {
  sql: bound,
  files: { ".harnesstap/config.json": JSON.stringify({ z: 1, catalog: { cloudBaseUrl: " ", connectedOrgs: ["acme"], connectedPlugins: ["acme/web"], publicCatalog: "no", registered: [{ org: "acme", catalog: "internal" }] }, updates: { mode: "never", frequency: 3, prompted: "yes" }, a: { b: [] } }) },
};
states.catalogbad = { sql: bound, files: { ".harnesstap/config.jsonc": "{ \"catalog\": ", ".harnesstap/config.json": JSON.stringify({ catalog: { connectedOrgs: ["acme"] } }) } };
states.catalognone = { sql: bound, files: {} };

const c = (args, env) => (env ? { args, env } : { args });
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const del = (...rest) => ["plugin", "delete", ...rest];
const cut = (...rest) => ["plugin", "cut", ...rest];
const fork = (...rest) => ["plugin", "fork", ...rest];
const back = (...rest) => ["plugin", "rollback", ...rest];
const cat = (...rest) => ["plugin", "catalog", ...rest];
const bind = (...rest) => cat("bindings", ...rest);
const auto = (...rest) => ["plugin", "auto-update", ...rest];
const settled = [
  auto(), auto("--format", "json"), auto("--mode", "off"), auto("--mode", "install", "--format", "json"), cat("list"), cat("list", "--format", "json"), cat("registered"), cat("registered", "--format", "json"),
  cat("disconnect", "org", "Beta"), cat("disconnect", "plugin", "acme/internal/web"), cat("disconnect", "plugin", "bad"), cat("register", "acme/internal"), cat("register", "me@New/One"), cat("register", "new/one", "--format", "json"), cat("register", "bad"),
  cat("unregister", "acme/internal"), cat("unregister", "no/such", "--format", "json"), bind("mine"), bind("mine", "--format", "json"), bind("mine", "--clear"), bind("mine", "--add", "new/one"), bind("mine", "--remove", "gone/away"),
];
// One run of each outcome, also recorded in color.
const shown = [
  del("mine"), del("nope"), del(), cut("mine", "--version", "3.0.0"), cut("toolkit", "--version", "3.0.0"), cut("mine", "--version", "x"),
  fork("toolkit"), fork("mine"), fork("toolkit-taken"), back("mine", "--to", "1.0.0", "--yes"), back("mine", "--to", "1.0.0"),
  back("toolkit", "--to", "1.0.0", "--yes"), back("mine", "--to", "9.9.9", "--yes"), back("nope", "--to", "1.0.0"),
];
const edit = (...rest) => ["plugin", "edit", ...rest];
const add = (what, ...rest) => edit("mine", "--add", what, ...rest);
const drop = (what, ...rest) => edit("mine", "--remove", what, ...rest);
const applied = (file, ...rest) => edit("mine", "--apply", file, ...rest);
const edits = [
  add("style", "--type", "rule"), drop("lint", "--type", "skill"), add("lint"), add("style", "--type", "rule", "--dry-run"), add("iced", "--type", "plugin", "--version", "^1.0.0"),
  edit("mine", "--profile"), edit("mine", "--no-profile"), edit("mine", "--profile", "--dry-run"), edit("mine", "--environment", "prod"), edit("mine", "--clear-environment"),
  edit("mine", "--environment", "prod", "--dry-run"), edit("mine", "--environment", "nope"), edit("mine"), edit("nope"), edit("toolkit"), applied("swap.json"), applied("swap.json", "--dry-run"),
  edit("child", "--hide", "skill:lint"), edit("mine", "--hide", "skill:lint"), edit("nope", "--hide", "skill:lint"),
];
const to = (ref, ...rest) => ["plugin", "add", ref, "--to", "mine", ...rest];
const adds = [
  to("iced"), to("web@market-a"), to("nope@market-a"), to("web@market-b"), ["plugin", "add", "iced", "--to", "nope"], ["plugin", "add", "iced"],
  ["plugin", "add", "iced", "--layer", "mine"], ["plugin", "add", "iced", "--layer", "nope"], to("iced", "--format", "xml"),
];
const diff = (...rest) => ["plugin", "diff", ...rest];
const doctor = (...rest) => ["plugin", "doctor", ...rest];
const checks = [
  diff("mine", "mine"), diff("mine", "mine@1.0.0"), diff("mine", "toolkit"), diff("broken", "kit"), diff("./a", "./b"), diff("a", "a.ap.json"), diff("nope", "mine"), diff("mine", "nope"), diff("bad.ap.json", "mine"),
  doctor("mine"), doctor("work"), doctor("broken"), doctor("kit"), doctor("plain"), doctor("nope"), doctor("mine", "--check", "nope"), doctor(), doctor("dup"),
];
const validate = (...rest) => ["plugin", "validate", ...rest];
const lint = (...rest) => ["plugin", "validate-package", ...rest];
const packages = ["full", "linked", "alias", "alias-full", "a", "a.ap.json", "full.ap.json", "unmarked", "legacy", "other", "places", "badmcp", "oddmcp", "oldmcp", "badname", "badyaml", "badjson", "noname", "listed", "folder", "note.txt", "note.txt/x", "bad.zip",
  "bad.ap.json", "schema.ap.json", "escape.ap.json", "missing", "missing.zip", "missing.ap.json", "", "../proj/a", "kit"];
const why = (...rest) => ["plugin", "why", ...rest];
const made = (...rest) => ["plugin", "create", ...rest, "--on-conflict", "replace"];
const from = (...rest) => ["plugin", "from-project", ...rest];
const replaced = [
  made("plain"), made("plain", "--version", "0.1.0", "--description", "Anew", "--tags", "a, b"), made("mine", "--version", "2.0.0"), made("mine", "--version", "1.1.0", "--profile"), made("work"),
  from("mine"), from("calm"), from("plain"), from("shared", "--project", "../same"), from("plain", "--project", "../blank"), from("toolkit", "--project", "../source"), from("mine", "--harness", "cursor"),
];
const whys = [
  ...["top", "base", "core", "nope", "skill:alpha", "skill:lint", "rule:style", "skill:nope"].map((name) => why(name)),
  why("core", "--root", "base"), why("core", "--root", "far"), why("core", "--root", "core"), why("core", "--root", "nope"), why("left", "--project", "other"), why("right", "--project", "other"), why("tie", "--project", "other"),
  why("skill:alpha", "--project", "other"), why("left", "--root", "clash"), why("core", "--root", "pair"), why("core", "--root", "deep"), why("core", "--project", "unknown"), why("core", "--project", "noroot"), why("core", "--project", "missing"), why("core", "--project", "missing", "--root", "top"),
];
const asked = (...rest) => ["plugin", "check", ...rest];
const update = (...rest) => ["plugin", "update", ...rest];
const search = (...rest) => ["plugin", "search", ...rest];
// Each of `list` in every format, plain and at two color levels.
const formats = (list) => list.flatMap((args) => [c(args), c(args, on("1")), c(args, on("3")), c([...args, "--format", "json"]), c([...args, "--format", "xml"])]);
const opened = (...rest) => ["plugin", "editor", ...rest];
const argvs = {
  editor: [
    ...formats([
      ...["skills", "servers", "servers-odd", "everything", "inner", "middle", "outer", "lost", "ring", "refers", "forked", "gone-parent", "nested", "upward", "outside", "unsaved", "unsaved-upstream", "badurl", "early",
        "mine", "calm", "work", "legacy", "caf\u00e9", "toolkit", "My Tools", "shared", "iced", "nope", "", "mine@1.0.0", "mine@9.0.0", P("MIN"), "MINE"].map((name) => opened(name)),
      opened(), opened("calm", "extra"), opened("calm", "--nope"),
    ]),
    c(["layer", "editor", "calm"]), c(opened("calm", "-v")), c(opened("calm", "--interactive")), c(opened("calm", "--no-interactive")),
  ],
  editorbare: formats([opened(), opened("x"), opened("")]),
  editorblocked: formats([opened("calm"), opened("plain")]),
  synced: [
    ...formats([
      asked(), ...["base", "legacy", "follower", "newest", "forked", "away", "settled", "moved", "odd", "unversioned", "bare", "twice", "stopped", "nowhere", "nowhere@1.0.0", "held", "loose", "vanished", "nope", "", P("FOL"), P("UP1"), P("ZZZ")].map((name) => asked(name)),
      update(), update("--all"), update("nope", "--all"), update("--all", "--yes"), update("--all", "--yes", "--force"),
      ...["base", "follower", "nowhere", "nowhere@2.0.0", "held", "loose", "nope", "", P("UP3")].map((name) => update(name)),
    ]),
    c(asked("--refresh")), c(asked("follower", "extra")), c(update("nowhere", "--force", "--yes")), c(update("--all", "--no-interactive")),
  ],
  cleared: [c(update("nowhere")), c(update("--all", "--yes")), c(update("--all"))],
  blank: formats([asked(), asked("nope"), update("--all", "--yes"), search(), search("web")]),
  origin: formats([
    ...["mine", "iced", "toolkit-b", "toolkit-b@0.9.0", "toolkit-taken", "My Tools", "mine@2.0.0"].flatMap((name) => [asked(name), update(name)]),
    ...["", "web", "WEB", " http ", "fetcher", "gets a", "bare", "market-a", "cursor", "nope", "3.0.0"].map((q) => search(q)), search(), search("web", "--no-interactive"), search("web", "--plugin", "mine"),
    ["layer", "list"], ["layer", "show", "mine"], ["layer", "show", "nope"], ["layer", "check", "mine"], ["layer", "cut", "plain", "--version", "0.2.0"],
  ]),
  edit: [
    ...edits.map((args) => c(args)),
    ...edits.flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...edits.map((args) => c([...args, "--format", "json"])),
    ...[add("skill:lint"), add("rule:style"), add("rule:style", "--type", "skill"), add("style", "--type", "skill"), add("nope", "--type", "skill"), add("twin", "--type", "skill"), add("skill:twin"),
      add("twin@acme", "--type", "skill"), add("scoped", "--type", "skill"), add("scoped@acme", "--type", "skill"), add(R("STY"), "--type", "rule"), add("lint", "--type", "skill"),
      add("style", "--type", "rule", "--version", "1.0.0"), add("style", "--type", "rule", "--embed"), add("style", "--type", "rule", "--sync"), add("style", "--type", "bogus"), add("bogus:x"),
      add("style", "--type", ""), add("", "--type", "skill"), add("rule:style", "--add", "skill:nope"), add("rule:style", "--add", "command:review", "--remove", "skill:lint"),
      add("skill:nope", "--remove", "skill:lint"), add("rule:style", "--format", "xml")],
    ...[add("plugin:iced"), add("iced", "--type", "plugin_pin"), add("iced", "--type", "plugin", "--embed"), add("plugin:nowhere"), add("plugin:mine"), add("plugin:iced", "--version", "bogus range"),
      add("plugin:iced", "--version", "0123456789abcdef0123456789abcdef01234567"), add("plugin:iced", "--version", "latest"), add("plugin:iced", "--version", "*"), add("plugin:plain", "--version", "2.0.0"),
      add("plugin:web@market-a"), add("plugin:other@market-a", "--version", "1.0.0"), add("plugin:evil@market-a"), add("plugin:twice@market-a"), add("plugin:web@market-b"), add("plugin:toolkit@market-b"),
      add("plugin:acme/tool", "--version", "main"), add("plugin:github:acme/tool"), add("plugin:github:acme/tool", "--version", "v1.0.0"), add("plugin:github:acme/tool", "--version", "a b"),
      add("plugin:iced", "--sync"), add("plugin:web@market-a", "--sync")],
    ...[drop("rule:style"), drop("skill:nope"), drop("plugin:plain"), drop("plain", "--type", "plugin"), drop("plugin:web@market-a"), drop("web", "--type", "plugin"), drop("plugin:iced"), drop("lint"),
      drop("skill:lint", "--remove", "skill:deploy"), drop("skill:lint", "--remove", "skill:nope"), drop("skill:lint", "--dry-run"), drop("plugin:iced", "--dry-run")],
    ...["same.json", "null.json", "empty.json", "cycle.json", "version.json", "sync.json", "none.json", "list.json", "nil.json", "bad.json", "blank.json", "missing.json", ".", ""].map((file) => applied(file)),
    ...["empty.json", "cycle.json", "missing.json"].map((file) => applied(file, "--dry-run")),
    applied("empty.json", "--add", "rule:style"), applied("empty.json", "--type", "skill"), applied("empty.json", "--format", "json"),
    ...[edit("mine", "--environment", ENV), edit("mine", "--environment", "prod", "--clear-environment"), edit("mine", "--environment", ""), edit("mine", "--clear-environment", "--dry-run"), edit("mine", "--no-profile", "--dry-run"),
      edit("work", "--profile"), edit("work", "--no-profile"), edit("work", "--no-profile", "--format", "json"), edit("mine", "--profile", "--environment", "prod", "--add", "rule:style"),
      edit("mine", "--profile", "--environment", "prod", "--add", "rule:style", "--format", "json"), edit("mine", "--profile", "--environment", "nope", "--add", "rule:style"),
      edit("mine", "--profile", "--environment", "prod", "--add", "rule:style", "--dry-run"), edit("mine", "--clear-environment", "--add", "skill:nope"), edit("mine", "--profile", "--no-profile")],
    ...[edit(), edit("--profile"), edit("--format", "json"), edit("--format", "xml"), edit("mine", "--format", "xml"), edit(""), edit("", "--profile"), edit("mine", "--type", "skill"), edit("mine", "--type", "bogus"),
      edit("mine", "--type", "plugin_pin"), edit("mine", "--search", "lint"), edit("mine", "--show-id", "--all"), edit("mine", "--dry-run"), edit("mine", "--interactive"), edit("mine", "--no-interactive"),
      edit("mine", "--version", "1.0.0"), edit("mine", "extra"), edit("mine@1.0.0"), edit("mine@1.0.0", "--add", "rule:style"), edit("mine@^1.0.0", "--environment", "prod"), edit(P("MIN"), "--environment", "prod"),
      edit("calm", "--format", "json"), edit("child", "--format", "json"), edit("caf\u00e9", "--profile"), edit("legacy", "--add", "rule:style"), edit("iced", "--add", "rule:style"), edit("iced", "--profile"),
      edit("shared", "--profile"), edit("My Tools", "--add", "rule:style"), edit("nope", "--profile"), edit("nope", "--profile", "--type", "bogus")],
    ...[edit("--hide", "skill:lint"), edit("", "--hide", "skill:lint"), edit("child", "--hide", " skill:lint ", "--hide", "plugin:plain"), edit("child", "--hide", "bogus"), edit("child", "--hide", "skill:*"),
      edit("child", "--hide", "skill:a", "--unhide", "skill:a"), edit("child", "--unhide", "skill:a"), edit("child", "--hide", "skill:lint", "--format", "xml"), edit("child", "--hide", "skill:lint", "--add", "rule:style"),
      edit("child", "--hide", ""), edit("toolkit", "--hide", "skill:lint")],
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  lib: [
    ...shown.map((args) => c(args)),
    ...shown.flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...shown.map((args) => c([...args, "--format", "json"])),
    ...[del("mine", "--format", "xml"), del("--format", "xml"), del(""), del("mine@1.0.0"), del("mine@^1.0.0"), del(P("MIN")), del("work"), del("toolkit"),
      del("caf\u00e9"), del("mine", "extra"), del("mine", "--no-interactive"), del("mine", "--interactive"), del("iced"), del("shared"), del("acme/internal/shared")],
    ...[cut("mine"), cut("mine", "--version", "3.0.0", "--format", "xml"), cut("mine", "--version", "2.0.0"), cut("mine", "--version", "1.1.0"), cut("mine", "--version", ""),
      cut("mine", "--version", "v3.0.0"), cut("mine", "--version", "3.0.0-rc.1"), cut("mine@1.0.0", "--version", "3.0.0"), cut("calm", "--version", "1.2.0"),
      cut("plain", "--version", "1.0.0"), cut("plain", "--version", "1.0.0", "--format", "json"), cut("legacy", "--version", "1.0.0"), cut("iced", "--version", "2.0.0"),
      cut("work", "--version", "1.1.0"), cut("shared", "--version", "2.0.0"), cut("My Tools", "--version", "2.0.0"), cut("caf\u00e9", "--version", "2.0.0"), cut(P("PLN"), "--version", "2.0.0")],
    ...[fork("toolkit", "--as", "kit"), fork("toolkit", "--as", "  kit two "), fork("toolkit", "--as", " "), fork("toolkit", "--as", "mine"), fork("toolkit", "--as", "kit", "--format", "xml"),
      fork("My Tools"), fork("My Tools", "--as", "mine"), fork("My Tools", "--format", "json"), fork("shared"), fork("shared", "--format", "json"), fork("shared@1.2.0"), fork("Display Name", "--format", "json"),
      fork("Display Name"), fork("nope"), fork(P("MKT")), fork("default"), fork("toolkit", "--as", "q\"uote")],
    ...[back("mine", "--to", "1.1.0", "--yes"), back("mine", "--to", "1.0.0", "-y", "--format", "json"), back("mine", "--to", "2.0.0", "--yes"), back("mine", "--to", "1.0.0", "--yes", "--format", "xml"),
      back("mine@1.0.0", "--to", "1.1.0", "--yes"), back("calm", "--to", "1.0.0", "--yes"), back("calm", "--to", "1.0.0", "--no-interactive"), back("plain", "--to", "0.1.0", "--yes"),
      back("iced", "--to", "1.0.0", "--yes"), back("shared", "--to", "1.2.0", "--yes"), back("My Tools", "--to", "1", "--yes"), back("mine"), back("mine", "--to", "", "--yes"), back("mine", "--to", "^1.0.0", "--yes")],
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  add: [
    ...adds.map((args) => c(args)),
    ...adds.flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...adds.slice(0, -1).map((args) => c([...args, "--format", "json"])),
    ...["plain", "mine", "nowhere", "acme/internal/shared", "acme/tool", "https://github.com/acme/tool.git", "git@github.com:acme/tool.git", "./local/kit", "../kit", " iced ", "", "@market-a", "iced@", "a@b@market-a",
      "one@bare", "one@hosted", "two@hosted", "one@elsewhere", "two@elsewhere", "one@cloned", "two@cloned", "one@broken", "two@broken", "one@unlisted", "one@both", "web@both", "two@both", "one@old", "one@org/tools",
      "one@m", "one@ecc", "one@cursor-public", "one@claude-plugins-official", "one@My Market", "twice@market-a", "caf\u00e9"].map((ref) => to(ref)),
    ...["child", "toolkit", "shared", "iced", "calm", "work", "mine@1.1.0", "mine@^1.0.0", P("MIN"), " mine ", "My Tools", "caf\u00e9", "legacy"].map((name) => ["plugin", "add", "legacy", "--to", name]),
    ...[["plugin", "add"], ["plugin", "add", "--to", "mine"], ["plugin", "add", "kit@market-a"], ["plugin", "add", ""], ["plugin", "add", "org/catalog/name"], ["plugin", "add", "https://gitlab.com/acme/tool"],
      ["plugin", "add", "iced", "--to", ""], ["plugin", "add", "iced", "--to", " "], ["plugin", "add", "iced", "--layer", ""], ["plugin", "add", "iced", "--to", "", "--layer", "mine"], ["plugin", "add", "iced", "--to", "calm", "--layer", "mine"],
      ["plugin", "add", "iced", "--layer", "mine", "--format", "json"], ["plugin", "add", "iced", "--layer", "mine", "--format", "xml"], ["plugin", "add", "iced", "extra", "--to", "mine"], ["plugin", "add", "iced", "--format", "xml"],
      to("iced", "--force-remove"), to("iced", "--no-interactive"), to("iced", "--sync")],
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  check: [
    ...checks.map((args) => c(args)),
    ...checks.flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...checks.map((args) => c([...args, "--format", "json"])),
    ...[["b", "a"], ["a", "b.AP.JSON"], ["../proj/a", "b"], ["mine", "a"], ["kit", "kit"], ["./kit", "kit"], ["badjson", "a"], ["noname", "a"], ["folder", "a"], ["./folder", "a"], ["missing.ap.json", "a"], ["schema.ap.json", "a"],
      ["escape.ap.json", "a"], ["", "mine"], ["mine", ""], ["mine@1.0.0", "mine@^1.0.0"], ["child", "mine"], [P("MIN"), "work"], ["shared", "work"], ["acme/internal/shared", "work"], ["caf\u00e9", "wide"], ["legacy", "plain"]]
      .flatMap((pair) => [diff(...pair), diff(...pair, "--format", "json")]),
    diff("mine"), diff(), diff("mine", "work", "extra"), diff("mine", "work", "--format", "xml"),
    ...["mine@1.0.0", "mine@^1.0.0", P("MIN"), "MINE", "child", "toolkit", "shared", "acme/internal/shared", "shared-slug", "My Tools", "caf\u00e9", "wide", "legacy", "iced", "badkit", "gonekit", "emptykit", "toolkit-taken", "a@b@c", "nicekit", "NICE kit", "nice kit@1.0.0", "nice kit@2.0.0", "nice"]
      .flatMap((name) => [doctor(name), doctor(name, "--format", "json")]),
    ...["empty-plugin", "duplicate-resources", "empty-content", "plugin-metadata", "skipped-files"].flatMap((id) => [doctor("broken", "--check", id), doctor("kit", "--check", id, "--format", "json")]),
    doctor("broken", "--check", "empty-content", "empty-plugin"), doctor("broken", "--check", "skipped-files", "--check", "empty-plugin"), doctor("nope", "--check", "nope"), doctor("My Tools", "--check", "nope"),
    doctor("--check", "nope"), doctor(""), doctor("mine", "--format", "xml"), doctor("mine", "extra"), doctor("mine", "--no-interactive"), doctor("mine", "--interactive"), doctor("--no-interactive"), doctor("--list-checks"),
    doctor("mine", "--list-checks"), doctor("mine@bogus"), doctor("mine@0123456789abcdef0123456789abcdef01234567"), doctor("nope@bogus"), diff("mine@bogus", "work"), diff("mine", "work@0123456789abcdef0123456789abcdef01234567", "--format", "json"),
    ...["Nice Kit", "nope", "dup"].flatMap((name) => [["plugin", "show", name], ["plugin", "show", name, "--format", "json"], ["profile", "show", name]]),
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  show: [
    ...["UTC", "Etc/UTC", "America/New_York", "Asia/Kolkata", "Pacific/Auckland", "Europe/Paris", "", "bogus"].flatMap((TZ) =>
      ["mine", ...Object.keys(dated)].map((name) => c(["plugin", "show", name], { TZ }))),
    ...["mine@1.0.0", "mine@bogus", "mine@9.9.9", "nope", "nope@1.0.0", "a/b", "a/b/c", "acme/internal/shared-slug", "acme/internal/shared-slug@1.2.0", "display", "MINE", "toolkit", "toolkit@market-a", "legacy", "My Tools", "iced", "caf\u00e9", P("MIN"), "01J0000000000000000PLUGZZZ", " mine ", "@", "escape"].flatMap((name) =>
      ["show", "versions"].flatMap((verb) => [[[]], [[], on("1")], [[], on("3")], [["--format", "json"]], [["--format", "xml"]]].map(([rest, env]) => c(["plugin", verb, name, ...rest], { TZ: "UTC", ...env })))),
    ...[undefined, on("3")].map((env) => c(["plugin", "show", "lines"], { TZ: "UTC", ...env })),
    ...["mine", "escape"].map((name) => c(["plugin", "show", name, "--show-id"], { TZ: "UTC" })),
  ],
  replace: [
    ...replaced.map((args) => c(args)),
    ...replaced.flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...replaced.map((args) => c([...args, "--format", "json"])),
    ...[made("shared", "--version", "1.2.0"), made("iced"), made("toolkit"), made("caf\u00e9"), made("My Tools", "--version", "weekly"), made("fresh"), made("work", "--profile", "--format", "json"),
      ["plugin", "create", "plain", "--version", "0.1.0", "--on-conflict", "overwrite"], ["plugin", "create", "plain", "--version", "0.1.0", "--on-conflict", "bogus"], ["plugin", "create", "plain", "--version", "0.1.0", "--on-conflict", "merge"],
      ["plugin", "create", "plain", "--version", "0.1.0"], from("mine", "--format", "xml"), from("shared", "--project", "../same", "--format", "xml"), from("mine", "--no-interactive"), from("mine", "--interactive"),
      from("mine@1.0.0"), from(P("MIN")), from("MINE"), from("acme/internal/shared"), from("caf\u00e9"), from("work", "--description", "New"), from("mine", "--harness", "nope")],
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  why: [
    ...whys.map((args) => c(args)),
    ...whys.flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...whys.map((args) => c([...args, "--format", "json"])),
    ...[why(), why(""), why("core", "extra"), why("core", "--format", "xml"), why("core", "--root", "top", "--format", "xml"), why("core", "--root", ""), why("skill:alpha", "--root", "top@1.0.0"),
      why("core", "--root", "top@^9.0.0"), why("core", "--root", "core@1.0.0"), why("core", "--root", "core@bogus"), why("core", "--root", P("COR")), why("core@1.0.0"), why("CORE"), why("top", "--project", ""),
      why("skill:"), why(":"), why("env_var:url-one", "--root", "left"), why("env_var:TOKEN_URL", "--root", "left"), why("caf\u00e9", "--root", "far"), why("legacy", "--root", "legacy"), why("My Tools", "--root", "My Tools"),
      why("toolkit", "--root", "toolkit"), why("acme/internal/shared", "--root", "acme/internal/shared"), why("shared", "--root", "acme/internal/shared")],
    // `escape` is left to the test.
    ...["future", "list", "broken"].map((dir) => why("core", "--project", dir)),
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  validate: [
    ...packages.flatMap((path) => [validate(path), validate(path, "--format", "json"), lint(path), lint(path, "--format", "json"), lint(path, "--strict")]),
    ...["full", "places", "badname", "a", "missing"].flatMap((path) => [validate(path), lint(path)]).flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...["a", "unmarked", "legacy", "badname", "badunmarked", "kit"].flatMap((path) => [validate(path, "-v"), validate(path, "-v", "--format", "json"), lint(path, "--verbose"), lint(path, "--verbose", "--strict", "--format", "json")]),
    validate("a", "--spec", "1.0.0"), validate("a", "--spec", "2.0.0"), validate("missing", "--spec", "2.0.0", "--format", "json"), validate("a", "--spec", ""),
    validate(), lint(), validate("a", "extra"), validate("a", "--format", "xml"), lint("a", "--format", "xml"), ["plugin", "diff", "badyaml", "a"],
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  catalog: [
    ...settled, ...settled.flatMap((args) => [c(args, on("1")), c(args, on("3"))]),
    ...[cat("ls"), cat("list", "--base-url", "https://x.invalid///", "--format", "json"), cat("list", "--base-url", " "), cat("list", "extra"),
      cat("connect"), cat("connect", "org"), cat("connect", "plugin"), cat("connect", "team", "x"), cat("connect", "org", ""), cat("disconnect"), cat("disconnect", "org"), cat("disconnect", "plugin", ""), cat("disconnect", "team", "x"),
      cat("disconnect", "org", " HarnessDeck-Cloud "), cat("disconnect", "org", "harnesstap-cloud"), cat("disconnect", "org", "7"), cat("disconnect", "plugin", "/beta/tools/x/"), cat("disconnect", "plugin", "Acme/internal/web"),
      cat("register", "acme/internal", "--account", " bob "), cat("register", "acme/internal", "--account", " "), cat("register", "beta/tools", "--account", "bob"), cat("register", "zed@Acme/New", "--account", "bob", "--format", "json"),
      cat("register", "a@b@acme/x"), cat("register", " @acme/x"), cat("register", "acme/x", "--account", "a/b"), cat("register", "acme/x", "--account", "a@b"), cat("register", "\u00c9quipe/z"), cat("register"), cat("register", ""),
      cat("unregister", "bob@beta/tools"), cat("unregister", "acme/internal", "--format", "json"), cat("unregister", "acme"), cat("unregister"),
      bind("mine", "--add", "acme/internal", "--add", "new/one", "--add", "New/One"), bind("mine", "--add", "new/one", "--account", "bob", "--format", "json"), bind("mine", "--add", "acme/internal", "--account", "bob"),
      bind("mine", "--add", "new/one", "--add", "bad", "--add", "new/two"), bind("mine", "--add", "new/one", "--add", "bad", "--format", "json"), bind("mine", "--add", "acme/internal", "--add", "bad"),
      bind("mine", "--remove", "gone/away", "--remove", "acme/internal", "--remove", "beta/tools"), bind("mine", "--remove", "gone/away", "--remove", "bad"), bind("mine", "--remove", "no/such", "--format", "json"),
      bind("mine", "--clear", "--format", "json"), bind("mine", "--clear", "--add", "a/b"), bind("mine", "--clear", "--add", "a/b", "--remove", "a/b", "--format", "json"), bind("mine", "--add", "a/b", "--remove", "a/b"),
      bind("--clear"), bind("--add", "a/b"), bind("", "--remove", "a/b"), bind(), bind("", "--format", "json"), bind("--interactive"), bind("mine", "--interactive"), bind("nope"), bind("nope", "--clear", "--format", "json"),
      bind("work"), bind("work", "--add", "beta/tools"), bind("calm"), bind("calm", "--format", "json"), bind("mine@1.0.0"), bind(P("MIN")), bind("caf\u00e9", "--clear"), bind("shared", "--add", "acme/internal"), bind("mine", "extra"),
      ["plugin", "catalog"], ["plugin", "catalog", "nope"], ["plugin", "catalog", "--format", "json"]],
    ...["list", "registered"].map((name) => cat(name, "--format", "xml")), cat("register", "a/b", "--format", "xml"), cat("unregister", "a/b", "--format", "xml"), bind("mine", "--clear", "--format", "xml"),
    c(cat("list"), { HARNESSTAP_CLOUD_URL: "http://local.invalid//" }), c(cat("list"), { HARNESSTAP_CLOUD_URL: " " }), c(cat("list", "--base-url", "https://x.invalid"), { HARNESSTAP_CLOUD_URL: "http://local.invalid" }),
    ...[auto("--mode", "nope"), auto("--mode", "nope", "--frequency", "nope", "--format", "json"), auto("--frequency", "nope"), auto("--mode", "off", "--frequency", "nope"), auto("--mode", ""), auto("--format", "xml"), auto("--mode", "off", "--format", "xml"),
      auto("--mode", "notify"), auto("--mode", "install", "--frequency", "hourly"), auto("--frequency", "daily", "--format", "json"), auto("extra")],
  ].map((one) => (Array.isArray(one) ? c(one) : one)),
  ...Object.fromEntries(["catalogodd", "catalogbad", "catalognone"].map((state) => [state, [
    ...settled, bind("mine", "--add", "acme/internal", "--add", "acme/internal"), bind("work"), cat("disconnect", "org", "acme"), cat("unregister", "acme/internal"), cat("disconnect", "plugin", "a/b/c"), auto("--frequency", "hourly"),
  ].map((args) => c(args))])),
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
  const [unset, set] = [true, false].map((gone) => Object.entries(extra).filter(([, v]) => (v === null) === gone));
  const envArgs = [...unset.flatMap(([k]) => ["-u", k]), ...set.map(([k, v]) => `${k}=${v}`)];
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

/** What changed: each changed entry of `after` (null: gone), by file and by table. */
function patch(before, after) {
  const out = {};
  for (const part of ["files", "tables"]) {
    for (const key of new Set([...Object.keys(before[part]), ...Object.keys(after[part])])) {
      if (JSON.stringify(before[part][key]) !== JSON.stringify(after[part][key])) (out[part] ??= {})[key] = after[part][key] ?? null;
    }
  }
  return Object.keys(out).length ? out : undefined;
}

for (const key of Object.keys(process.env)) {
  if (key.startsWith("HARNESSTAP_")) throw new Error(`unset ${key}`);
}
const only = process.argv.slice(2);
const target = join(here, "fixtures", "plugin-library-runs.json");
const kept = only.length ? JSON.parse(readFileSync(target, "utf8")) : { states: {}, runs: [] };
const cases = Object.entries(argvs).filter(([state]) => !only.length || only.includes(state)).flatMap(([state, list]) => list.map((one) => ({ state, ...one })));
const results = new Array(cases.length);
const befores = Object.fromEntries(Object.entries(kept.states).filter(([state]) => !only.includes(state)));
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { state, args, env } = cases[i];
    const def = states[state];
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    for (const [path, content] of Object.entries(def.files ?? {})) {
      const full = join(home, path);
      mkdirSync(resolve(full, ".."), { recursive: true });
      if (content.$link) symlinkSync(content.$link, full);
      else writeFileSync(full, content.replaceAll("$HOME", home));
    }
    await sandboxed(home, ["zzz-setup"]);
    const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
    db.exec(def.sql);
    db.close();
    for (const argv of def.setup ?? []) {
      const { code, stderr } = await sandboxed(home, argv.map((arg) => arg.replaceAll("$HOME", home)));
      if (code !== 0) throw new Error(`setup ${argv.join(" ")}: ${stderr}`);
    }
    befores[state] ??= snapshot(home, normHome);
    const before = snapshot(home, normAll);
    const out = await sandboxed(home, args, env);
    const after = patch(before, snapshot(home, normAll));
    results[i] = { state, args, ...(env ? { env } : {}), stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code, ...(after ? { patch: after } : {}) };
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 10 }, worker));
rmSync(BASE, { recursive: true, force: true });
const order = Object.keys(argvs);
const runs = [...kept.runs.filter(({ state }) => !only.includes(state)), ...results]
  .sort((a, b) => order.indexOf(a.state) - order.indexOf(b.state));
const sorted = Object.fromEntries(order.filter((state) => befores[state]).map((state) => [state, befores[state]]));
writeFileSync(target, `${JSON.stringify({ states: sorted, runs }, null, 1)}\n`);
console.log(`${results.length} plugin library runs`);
