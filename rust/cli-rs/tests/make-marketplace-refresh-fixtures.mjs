// Records `plugin search --refresh` of dist/bin.js (built with HT_RELEASE=1) on marketplaces that
// are git repositories on disk, for tests/marketplace_refresh.rs. Each case gets its own HOME with
// a config and cached copies, then runs its argv; it records the output, the exit code and each
// marketplace's cached files (without .git) and catalog, times as <ts>. The repositories have
// fixed dates, so their commits are the same everywhere. `cursor-public` is reached through
// `insteadOf`. No network: record with `--network none`, on Linux in Docker as user `node`:
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w \
//     node:24 sh -c 'umask 022; node rust/cli-rs/tests/make-marketplace-refresh-fixtures.mjs'
import { spawnSync } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const BASE = "/tmp/ht-cli-marketplace-refresh";
const REPOS = `${BASE}/repos`;
const HOME = `${BASE}/home`;

const json = (value) => `${JSON.stringify(value, null, 2)}\n`;
const skill = (name, description, folder = name) => ({ [`skills/${folder}/SKILL.md`]: `---\nname: ${name}\ndescription: ${description}\n---\nBody.\n` });
const under = (dir, files) => Object.fromEntries(Object.entries(files).map(([path, text]) => [`${dir}/${path}`, text]));

// Repository name -> branch -> files (a string, or a link's target).
const repos = {
  alpha: {
    main: {
      ".claude-plugin/marketplace.json": json({
        name: "alpha",
        plugins: [
          { name: "tools", version: "1.2.0", description: "Team tools", tags: ["team", "team", " ", 4], source: "./plugins/tools/" },
          { name: "pinned", source: { source: "github", repo: "acme/pinned", sha: "0123456789abcdef0123456789abcdef01234567" } },
          { name: "tagged", source: { source: "github", repo: "acme/tagged", ref: "v3" }, description: "" },
          { name: "nested", path: "." },
          { name: "deep" }, { name: "atroot" }, { name: "packaged", source: "packaged" },
          { name: "outside", source: "../outside" }, { name: "outside", source: "../outside" },
          { name: "tools", version: "v1.10.0", tags: ["later"] },
          { name: "tools", version: "nightly" },
          { version: "1.0.0" }, "text", null, { name: 4 },
        ],
      }),
      ".cursor-plugin/marketplace.json": json({ name: "alpha-cursor", plugins: [{ path: "plugins/tools/" }, { name: "tools", version: "2.0.0", path: "plugins\\tools" }, { path: "/" }] }),
      ".agents/plugins/marketplace.json": json({ plugins: [{ name: "tools", source: { path: "./plugins/tools" } }] }),
      ".github/plugin/marketplace.json": json({ plugins: { not: "a list" } }),
      "marketplace.json": json({ name: "root", plugins: [{ name: "rootonly" }] }),
      ...under("plugins/tools", {
        ".claude-plugin/plugin.json": json({ name: "tools", version: " 1.2.3 ", description: "From the manifest", keywords: ["cli", "team", 3, ""] }),
        ...skill("lint", "Lint: the code", "lint"), ...skill("audit", "Audit the code", "group/audit"),
        "skills/plain/SKILL.md": "No frontmatter.\n",
        "commands/ship.md": "---\ndescription: Ship it\n---\nShip.\n", "commands/ship.toml": "x = 1\n", "commands/run.toml": "x = 1\n",
        "commands/bad.md": "---\n: [\n---\n", "commands/notes.txt": "no\n", ".claude/commands/extra.md": "Extra.\n",
      }),
      ...under("group/deep", { "plugin.json": json({ name: "deep", version: "0.4.0", description: "Found by its folder" }) }),
      ...under("node_modules/deep", { "plugin.json": json({ name: "deep", version: "9.9.9" }) }),
      ...under("atroot", skill("root skill", "At the root")),
      ...under("packaged", { "plugin.json": json({ $schema: "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json", name: "packaged", version: "1.0.0", description: "" }) }),
    },
    next: {
      ".claude-plugin/marketplace.json": json({ name: "alpha", plugins: [{ name: "tools", version: "2.1.0", description: "Next tools" }, { name: "fresh", version: "0.1.0" }, { name: "outside", source: "../outside" }] }),
    },
    empty: { "README.md": "Nothing here.\n" },
  },
  beta: { trunk: { "marketplace.json": json({ name: "beta-official", plugins: [{ name: "solo", version: "1.0.0", description: "Alone" }] }) } },
  bare: { main: { "README.md": "No manifest.\n" } },
  broken: { main: { ".claude-plugin/marketplace.json": "{ \"plugins\": [" } },
  bundled: { main: { ".claude-plugin/marketplace.json": json({ plugins: [{ name: "real", version: "1.0.0" }] }), "catalog.json": json({ plugins: [{ name: "decoy", ref: "decoy@x" }], indexVersion: 2 }) } },
  // Its answers are edited after a recording: Rust does not use the catalog a repository ships (ADR-031).
  decoy: { main: { "catalog.json": json({ plugins: [{ name: "decoy", ref: "decoy@decoy" }], indexVersion: 2 }) } },
  linked: { main: { ".claude-plugin/marketplace.json": json({ plugins: [{ name: "one", source: "alias" }] }), "alias": { link: "plugins/one" }, ...under("plugins/one", { "plugin.json": json({ name: "one", version: "1.0.0" }), ...skill("inner", "Inside") }), "plugins/one/skills/again": { link: "inner" }, "plugins/one/commands": { link: "../../shared" }, "shared/go.md": "---\ndescription: Go\n---\n" } },
  odd: { main: { ".claude-plugin/marketplace.json": json({ plugins: [{ name: "odd", source: "odd" }] }), "odd/plugin.json": json({ name: "odd", keywords: "text" }) } },
  cursor: { main: { ".cursor-plugin/marketplace.json": json({ name: "cursor-public", plugins: [{ name: "builtin", version: "1.0.0", description: "Built in" }] }) } },
};

function git(dir, ...args) {
  const done = spawnSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-C", dir, ...args], {
    env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z", GIT_CONFIG_GLOBAL: "/dev/null" }, encoding: "utf8",
  });
  if (done.status !== 0) throw new Error(`git ${args.join(" ")}: ${done.stderr}`);
}
rmSync(BASE, { recursive: true, force: true });
for (const [name, branches] of Object.entries(repos)) {
  const dir = `${REPOS}/${name}.git`;
  mkdirSync(dir, { recursive: true });
  Object.entries(branches).forEach(([branch, files], i) => {
    if (i === 0) git(dir, "init", "-q", "-b", branch);
    else { git(dir, "checkout", "-q", "--orphan", branch); git(dir, "rm", "-rqf", "."); }
    for (const [path, content] of Object.entries(files)) {
      mkdirSync(dirname(join(dir, path)), { recursive: true });
      if (typeof content === "string") writeFileSync(join(dir, path), content);
      else symlinkSync(content.link, join(dir, path));
    }
    git(dir, "add", "-A"); git(dir, "commit", "-q", "-m", branch);
  });
  git(dir, "checkout", "-q", Object.keys(branches)[0]);
}

const at = (name, repository = name, more = {}) => ({ name, url: `${REPOS}/${repository}.git`, platforms: ["claude-code"], ...more });
const old = (name, plugins) => json({ marketplaceName: name, plugins, marketplaceEntryName: name, refreshedAt: "2024-01-01T00:00:00.000Z", indexVersion: 2 });
const cursor = at("cursor-public", "cursor", { platforms: ["cursor", "claude-code"] });
// Case state -> marketplaces, and cached files under cache/marketplaces.
const states = {
  bare: { marketplaces: [] },
  alpha: { marketplaces: [at("alpha")] },
  tracked: { marketplaces: [at("alpha", "alpha", { trackedBranches: ["next", "main"] }), cursor] },
  renamed: { marketplaces: [at("mine", "beta"), at("cursoronly", "beta", { platforms: ["cursor"] }), at("copilot", "beta", { platforms: ["copilot-cli"] }), at("none", "beta", { platforms: ["goose", "goose"] }), cursor] },
  cached: { marketplaces: [at("beta"), at("bundled"), cursor], cache: { "beta/catalog.json": old("beta", [{ name: "gone", ref: "gone@beta" }]), "beta/stale.txt": "old\n", "bundled/catalog.json": old("bundled", []) } },
  failing: {
    marketplaces: [at("missing", "no-such"), at("bare"), at("broken"), at("goose", "beta", { platforms: ["goose"] }), at("badbranch", "alpha", { trackedBranches: ["nope"] }), at("emptybranch", "alpha", { trackedBranches: ["empty"] }), at("decoy"), at("beta"), cursor],
    cache: { "missing/catalog.json": old("missing", [{ name: "kept", ref: "kept@missing", version: "1.0.0" }]), "bare/catalog.json": old("bare", [{ name: "kept-too", ref: "kept-too@bare", version: "1.0.0" }]) },
  },
  linked: { marketplaces: [at("linked"), cursor] },
  odd: { marketplaces: [at("odd"), cursor] },
  offline: { marketplaces: [at("missing", "no-such"), { ...cursor, url: `${REPOS}/no-such.git` }] },
};
const S = ["plugin", "search"];
const cases = [
  ...Object.keys(states).flatMap((state) => [[state, [...S, "--refresh"]], [state, [...S, "--refresh", "--format", "json"]]]),
  ["alpha", [...S, "TOOLS", "--refresh"]], ["alpha", [...S, "audit the", "--refresh", "--format", "json"]], ["alpha", [...S, "zzz", "--refresh"]],
  ["failing", [...S, "kept", "--refresh"]], ["alpha", [...S, "--refresh", "--format", "xml"]], ["cached", ["layer", "search", "solo", "--refresh"]],
  ["cached", S], ["cached", [...S, "--refresh", "-v"]],
];

function cached(dir, prefix = "") {
  const files = {};
  if (!existsSync(dir)) return files;
  for (const name of readdirSync(dir).sort()) {
    const path = join(dir, name);
    if (name === ".git") continue;
    const stat = lstatSync(path);
    if (stat.isDirectory()) Object.assign(files, cached(path, `${prefix}${name}/`));
    else files[prefix + name] = name === "catalog.json" ? readFileSync(path, "utf8").replace(/("refreshedAt": ")20(?!24)[^"]*/, "$1<ts>") : stat.isSymbolicLink() ? "link" : "file";
  }
  return files;
}
const runs = [];
for (const [state, args] of cases) {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(`${HOME}/proj`, { recursive: true });
  const { marketplaces, cache = {} } = states[state];
  const files = { ".harnesstap/config.jsonc": json({ plugins: { marketplaces } }), ".gitconfig": `[url "${REPOS}/cursor.git"]\n\tinsteadOf = https://github.com/cursor/plugins.git\n`,
    ...Object.fromEntries(Object.entries(cache).map(([path, text]) => [`.harnesstap/cache/marketplaces/${path}`, text])) };
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(HOME, path)), { recursive: true });
    writeFileSync(join(HOME, path), text);
  }
  const done = spawnSync("bash", [join(repo, "rust", "run-sandboxed.sh"), "env", "GH_TOKEN=fake-token", `GIT_CONFIG_GLOBAL=${HOME}/.gitconfig`, "node", join(repo, "dist", "bin.js"), ...args], {
    cwd: `${HOME}/proj`, env: { ...process.env, HT_SANDBOX_HOME: HOME }, encoding: "utf8",
  });
  runs.push({ state, args, files, stdout: done.stdout, stderr: done.stderr, code: done.status, cache: cached(`${HOME}/.harnesstap/cache/marketplaces`) });
  console.log(`${state} ${args.join(" ")}: ${done.status}`);
}
writeFileSync(join(here, "fixtures", "marketplace-refresh-runs.json"), `${JSON.stringify({ repos, runs }, null, 1)}\n`);
rmSync(BASE, { recursive: true, force: true });
