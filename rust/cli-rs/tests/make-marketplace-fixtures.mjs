// Records the read-only `marketplace` subcommands (`list`, `show`) of dist/bin.js, built with
// HT_RELEASE=1, for tests/fixtures.rs (`marketplace_runs_match_the_original`), in the format of
// environment-runs.json without a database: each case gets its own HOME under a fixed folder,
// writes the state's files (`config.jsonc` or `config.json`, stored catalogs under
// `.harnesstap/cache/marketplaces/<name>/catalog.json`, Claude's `known_marketplaces.json`),
// then runs the argv from HOME/proj with the case's extra environment variables. It records the
// files under HOME before the argv (paths as $HOME, once per state) and, when the argv changed
// them, after it, with stdout and stderr (times as <ts>). Writes
// tests/fixtures/marketplace-runs.json.
// Record on Linux, as a user who is not root, with umask 022, through rust/run-sandboxed.sh,
// with Linux node_modules where dist/bin.js finds them, for example a volume filled once and
// mounted over the checkout's own node_modules (which would shadow one at /node_modules):
//   docker run --rm -v "$PWD/package.json":/src/package.json:ro -v "$PWD/bun.lock":/src/bun.lock:ro \
//     -v ht-mkt-nm:/inst/node_modules node:24 sh -c 'cp /src/package.json /src/bun.lock /inst/ && cd /inst \
//     && npm i -g bun@1.3.9 && bun install --frozen-lockfile --production && chown -R 1000:1000 node_modules'
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -v ht-mkt-nm:/w/node_modules:ro \
//     -w /w node:24 sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-marketplace-fixtures.mjs'
import { execFile } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-marketplace";

const json = (value) => `${JSON.stringify(value, null, 2)}\n`;
const mkt = (name, url, platforms = ["claude-code"], extra = {}) => ({ name, url, platforms, ...extra });
const config = (marketplaces, plugins = {}) => ({
  ".harnesstap/config.jsonc": `// marketplaces\n${JSON.stringify({ plugins: { ...plugins, marketplaces } }, null, 2).replace(/\n}$/, ",\n}")}\n`,
});
const catalogFile = (name, body) => ({
  [`.harnesstap/cache/marketplaces/${name}/catalog.json`]: typeof body === "string" ? body : json(body),
});
const plugin = (name, market, flavor, extra = {}) => ({
  name,
  ref: `${name}@${market}`,
  ...(flavor ? { flavor } : {}),
  ...extra,
});
const catalog = (name, plugins, extra = {}) => ({
  marketplaceName: name,
  plugins,
  marketplaceEntryName: name,
  refreshedAt: "2026-01-01T00:00:00.000Z",
  indexVersion: 2,
  ...extra,
});
const LONG_DESC = "A plugin whose description is far longer than the forty columns the table gives it";
const SHA = "0123456789ab";

const registered = [
  mkt("alpha", "https://github.com/acme/alpha-marketplace", ["claude-code", "cursor"]),
  mkt("beta", "/srv/marketplaces/beta", ["cursor"], { trackedBranches: ["next", "beta"] }),
  mkt("goose-only", "https://example.com/goose.git", ["goose"]),
  mkt("bad-catalog", "https://example.com/bad"),
  mkt("null-catalog", "https://example.com/null"),
  mkt("no-plugins", "https://example.com/none"),
  mkt("cursor-public", "https://github.com/cursor/plugins.git", ["cursor"]),
  mkt("a-marketplace-name-much-longer-than-its-column", "https://example.com/an/exceedingly/long/marketplace/url/that/does/not/fit/the/column.git", ["copilot-cli", "goose"]),
  // Dropped by parseMarketplaces: no platform it knows, no URL, an array.
  mkt("unknown-platform", "https://example.com/u", ["vim"]),
  { name: "no-url", platforms: ["cursor"] },
  ["not", "an", "entry"],
  // A repeated name: both rows are listed; show finds the first.
  mkt("alpha", "https://example.com/alpha-again", ["goose"]),
];
const alphaPlugins = [
  plugin("formatter", "alpha", "claude-code", { version: "1.2.0", description: "Formats code", tags: ["fmt"], sourcePath: "plugins/formatter" }),
  plugin("linter", "alpha", "claude-code", { version: SHA, manifestVersion: "0.4.1", description: LONG_DESC }),
  plugin("sha-only", "alpha", "cursor", { version: "abcdef0123456789abcdef0123456789abcdef01" }),
  plugin("codex-tool", "alpha", "codex", { version: "  2.0.0  ", contents: [{ type: "skill", name: "s" }] }),
  plugin("no-flavor", "alpha", undefined, { manifestVersion: "  " }),
  plugin("again", "alpha", "cursor", { version: "v3", packageFormat: "agent-plugin", "10": "integer key" }),
];
const catalogs = {
  ...catalogFile("alpha", catalog("alpha", alphaPlugins, { warnings: ["Skipped plugin \"escape\": its source leaves the marketplace."], sha: "f".repeat(40), pluginVersions: [{ name: "formatter", version: "1.2.0", branch: "main" }] })),
  ...catalogFile("beta", catalog("beta", [plugin("b1", "beta", "cursor", { version: "0.1.0", description: "" })], { manifestName: "Beta Market", warnings: [] })),
  ...catalogFile("bad-catalog", "{ not json"),
  ...catalogFile("null-catalog", "null\n"),
  ...catalogFile("no-plugins", catalog("no-plugins", [], { warnings: ["One warning", "Two warnings"] })),
  ...catalogFile("cursor-public", catalog("cursor-public", { not: "an array" })),
};
const known = {
  ".claude/plugins/known_marketplaces.json": json({
    "claude-gh": { source: { source: "github", repo: "anthropics/claude-plugins" }, installLocation: "/nowhere/gh" },
    "claude-url": { source: { source: "github", repo: "https://github.com/acme/alpha-marketplace" } },
    "claude-dir": { source: { source: "directory", path: "/srv/claude-dir" }, installLocation: "/srv/claude-dir" },
    "claude-git": { source: { source: "git", url: "https://example.com/g.git" } },
    alpha: { source: { source: "github", repo: "acme/dup" } },
    "": { source: { source: "github", repo: "acme/blank" } },
  }),
};
const uniRegistered = [
  mkt("caf\u00e9", "https://example.com/caf\u00e9", ["cursor"]),
  mkt("\u65e5\u672c", "https://example.com/jp", ["claude-code"]),
  mkt("plain", "https://example.com/plain", ["claude-code"]),
];
const uniCatalogs = {
  ...catalogFile("caf\u00e9", catalog("caf\u00e9", [plugin("cr\u00e8me", "caf\u00e9", "cursor", { version: "1.0.0", description: "\u00e9t\u00e9 \u{1f680}" })])),
  ...catalogFile("plain", catalog("plain", [plugin("p", "plain", "claude-code", { version: "1.0.0", description: "na\u00efve" })])),
};
// Catalogs the action reads but whose fields are not plain strings.
const oddRegistered = ["num-version", "warn-string", "warn-mixed", "item-null", "num-flavor", "infinite", "surrogate", "num-desc", "plugins-ok"].map((n) => mkt(n, `https://example.com/${n}`));
const oddCatalogs = {
  ...catalogFile("num-version", catalog("num-version", [plugin("v", "num-version", "cursor", { version: 1 })])),
  ...catalogFile("warn-string", catalog("warn-string", [plugin("w", "warn-string", "cursor")], { warnings: "abc" })),
  ...catalogFile("warn-mixed", catalog("warn-mixed", [plugin("w", "warn-mixed", "cursor")], { warnings: ["ok", 3] })),
  ...catalogFile("item-null", catalog("item-null", [null])),
  ...catalogFile("num-flavor", catalog("num-flavor", [plugin("f", "num-flavor", undefined, { flavor: 7 })])),
  ...catalogFile("infinite", `{"plugins":[{"name":"i","ref":"i@infinite","size":1e999}],"indexVersion":2}\n`),
  ...catalogFile("surrogate", `{"plugins":[{"name":"s\\ud800","ref":"s@surrogate"}],"indexVersion":2}\n`),
  ...catalogFile("num-desc", catalog("num-desc", [plugin("d", "num-desc", "claude-code", { description: ["x"] })])),
  ...catalogFile("plugins-ok", catalog("plugins-ok", [plugin("ok", "plugins-ok", "claude-code", { version: 1.5e300, nested: { "2": 2, b: [1, -0, 0.1] } })])),
};

const states = {
  none: {},
  empty: { files: config([]) },
  reg: { files: { ...config(registered, { marketplaceRefreshMaxAgeMinutes: 5 }), ...catalogs } },
  claude: { files: { ...config(registered.slice(0, 3)), ...catalogFile("alpha", catalog("alpha", alphaPlugins)), ...known } },
  claudeonly: { files: known },
  // A catalog stored before indexVersion 2: listCatalogPlugins rewrites it.
  stale: {
    files: {
      ...config([mkt("old", "https://example.com/old"), mkt("v1", "https://example.com/v1"), mkt("fresh", "https://example.com/fresh")]),
      ...catalogFile("old", { marketplaceName: "old", plugins: [plugin("o", "old", "cursor")], refreshedAt: "2020-01-01T00:00:00.000Z" }),
      ...catalogFile("v1", catalog("v1", [plugin("o", "v1", "cursor")], { indexVersion: 1 })),
      ...catalogFile("fresh", catalog("fresh", [plugin("f", "fresh", "claude-code", { version: "1.0.0" })], { refreshedAt: "2099-01-01T00:00:00.000Z" })),
    },
  },
  uni: { files: { ...config(uniRegistered), ...uniCatalogs } },
  odd: { files: { ...config(oddRegistered), ...oddCatalogs } },
  legacy: { files: { ".harnesstap/config.json": json({ plugins: { marketplaces: [mkt("legacy", "git@github.com:acme/legacy.git")] } }) } },
  broken: { files: { ".harnesstap/config.jsonc": "{ \"plugins\": { \"marketplaces\": [ \n" } },
  nullcfg: { files: { ".harnesstap/config.jsonc": "null\n" } },
};

const c = (args, env) => (env ? { args, env } : { args });
const L = ["marketplace", "list"];
const S = ["marketplace", "show"];
const J = ["--format", "json"];
const both = (args) => [c(args), c([...args, ...J])];
const argvs = {
  none: [...both(L), c(["mkt", "ls"]), c([...L, "--format", "xml"]), ...both([...S, "alpha"]), c([...S, "alpha", "--refresh"]), c([...S, "alpha", "--format", "xml"])],
  empty: [...both(L), ...both([...S, "x"])],
  reg: [
    ...both(L), c(["mkt", "ls"]), c(["marketplace", "ls", ...J]), c([...L, "--format", "xml"]), c([...L, "--format", ""]), c([...L, "--format"]),
    c([...L, "--bogus"]), c([...L, "extra"]), c([...L, "--no-interactive"]),
    ...both([...S, "alpha"]), c(["mkt", "show", "alpha", "--no-interactive"]), ...both([...S, "beta"]), ...both([...S, "goose-only"]),
    ...both([...S, "bad-catalog"]), ...both([...S, "null-catalog"]), ...both([...S, "no-plugins"]), ...both([...S, "cursor-public"]),
    ...both([...S, "a-marketplace-name-much-longer-than-its-column"]), ...both([...S, "unknown-platform"]), ...both([...S, "nope"]),
    c([...S, ""]), c(S), c([...S, "alpha", "beta"]), c([...S, "alpha", "--format", "xml"]), c([...S, "nope", "--format", "xml"]),
    c([...S, "alpha", "--refresh"]), c([...S, "alpha", "--refresh", ...J]), c([...S, "nope", "--refresh"]),
    c([...S, "alpha", "--interactive"]), c([...S, "alpha", "--bogus"]),
    c([...S, "alpha", ...J], { HARNESSTAP_FORCE_WIZARD: "1" }), c([...S, "alpha", "--no-interactive"], { HARNESSTAP_FORCE_WIZARD: "1" }),
    c([...S, "alpha"], { HARNESSTAP_FORCE_WIZARD: "1", CI: "1" }), c([...S, "alpha"], { HARNESSTAP_FORCE_WIZARD: "1", HARNESSTAP_NO_INTERACTIVE: "1" }),
    c([...S, "no-plugins"], { HARNESSTAP_FORCE_WIZARD: "1" }),
  ],
  claude: [...both(L), ...both([...S, "alpha"]), ...both([...S, "claude-gh"]), c([...S, "cursor-public"])],
  claudeonly: [...both(L), ...both([...S, "claude-gh"]), ...both([...S, "cursor-public"])],
  stale: [...both(L), ...both([...S, "fresh"]), ...both([...S, "old"]), ...both([...S, "v1"])],
  uni: [...both(L), ...both([...S, "caf\u00e9"]), ...both([...S, "\u65e5\u672c"]), ...both([...S, "plain"])],
  odd: [
    ...both(L),
    ...["num-version", "warn-string", "warn-mixed", "item-null", "num-flavor", "infinite", "surrogate", "num-desc", "plugins-ok"].flatMap((n) => both([...S, n])),
  ],
  legacy: [...both(L), ...both([...S, "legacy"])],
  broken: [...both(L), c([...S, "x"])],
  nullcfg: [...both(L)],
};

function normHome(text, home) {
  for (const from of [realpathSync(home), home]) text = text.split(from).join("$HOME");
  return text;
}
const normAll = (text, home) => normHome(text, home).replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>");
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
  // No database is expected; a run that makes one shows up as a `<db>` file.
  return JSON.parse(norm(JSON.stringify({ files: out, tables: {} }), home));
}
// run-sandboxed.sh sets NO_COLOR and FORCE_COLOR, so the colored runs' values go through `env`
// (null unsets).
async function sandboxed(home, args, extra = {}, color = {}) {
  const envArgs = Object.entries(color).flatMap(([k, v]) => (v === null ? ["-u", k] : [`${k}=${v}`]));
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...envArgs, "node", bin, ...args], {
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
  if (key.startsWith("HARNESSTAP_") || key === "CI") throw new Error(`unset ${key}`);
}
if (!existsSync(bin)) throw new Error("build dist/bin.js with HT_RELEASE=1 first");
const cases = [];
for (const [state, list] of Object.entries(argvs)) for (const one of list) cases.push({ state, ...one });

// `--colored-only` (tests/fixtures/marketplace-colored-runs.json): the runs above without extra
// variables, under the color settings chalk and the `preAction` hook read (stdout is no
// terminal), recorded with their `env` like profile-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-marketplace-fixtures.mjs --colored-only'
const coloredOnly = process.argv.includes("--colored-only");
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const plain = cases.splice(0, cases.length).filter((c) => !c.env);
  for (const { state, args } of plain) {
    for (const [color, before = [], after = []] of settings) cases.push({ state, args: [...before, ...args, ...after], color });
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
    for (const [path, content] of Object.entries(def.files ?? {})) {
      const full = join(home, path);
      mkdirSync(resolve(full, ".."), { recursive: true });
      writeFileSync(full, content);
    }
    befores[state] ??= snapshot(home, normHome);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args, extra, color);
    const after = snapshot(home, normAll);
    results[i] = { state, args, ...(extra ? { env: extra } : {}), ...(color ? { env: color } : {}), stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (JSON.stringify(after) !== unchanged) results[i].after = after;
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
const file = coloredOnly ? "marketplace-colored-runs.json" : "marketplace-runs.json";
if (coloredOnly && !results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
writeFileSync(join(here, "fixtures", file), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} runs in ${file}`);
