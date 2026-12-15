// Records `compile`, `add`, `migrate export`, `migrate import`, `mirror` and `resource sync` runs
// of dist/bin.js built with HT_RELEASE=1, for tests/fixtures.rs (`cluster_runs_match_the_original`),
// in the format of refusal-runs.json: each case gets its own HOME under a fixed folder, writes the
// state's files, runs the state's `setup` argvs with the original, runs its `sql` on the
// database, then runs the argv from HOME/proj with the case's environment changes (`env`, null
// unsets; the colored runs). It records the files under HOME and every database row before the
// argv (paths as $HOME, once per state) and, when the argv changed them, after it, with stdout
// and stderr (ULIDs as <id>, times as <ts>). Writes tests/fixtures/cluster-runs.json.
// A gzip file (a workspace archive, whatever its name) that `tar -xzf` reads is recorded as its
// members (`$tar`: folders and contents), since its bytes hold member times.
// `add` clones from the git repositories in `repos`, made under /tmp/ht-cli-add-repos (the
// tests make them again from the JSON): the `git` states' .gitconfig sends https://github.com/
// there through file://. Only the folder of a clone's .git is recorded.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore
// src/generated/scenarios.ts), with no network:
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-cluster-fixtures.mjs'
import { execFile, execFileSync } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, symlinkSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-clusters";


const REPOS = "/tmp/ht-cli-add-repos";
const repos = {
  "acme/skills": {
    "README.md": "# skills\n",
    "skills/tools/caveman/SKILL.md": "---\nname: caveman\ndescription: Talk like a caveman.\n---\nUgh.\n",
    "skills/grill-me/SKILL.md": "---\ndescription: '  Grill the plan.  '\n---\n",
    "skills/deep/a/b/SKILL.md": "---\nname: \u00c9mile\ndescription: Search in steps: search, timeline\n---\n",
    "skills/zeta/SKILL.md": "# No frontmatter\n",
    "skills/upper/SKILL.md": "---\nname: beta\ndescription: 42\n---\n",
    "skills/.hidden/SKILL.md": "---\nname: hidden\n---\n",
    "skills/notes.txt": "x\n",
    ".agents/skills/caveman/SKILL.md": "---\nname: caveman\ndescription: The later one wins.\n---\n",
    ".agents/skills/alpha/SKILL.md": "---\nname: \"  Alpha  \"\n---\n",
  },
  "acme/plain": { "README.md": "# plain\n" },
  "acme/plugin": { ".claude-plugin/plugin.json": "{\"name\":\"p\"}\n" },
  "acme/apm": { "apm.yml": "name: x\nversion: 1.0.0\n" },
  "acme/rules": { ".cursor/rules/a.mdc": "---\ndescription: a\n---\nBe brief.\n" },
  // A link the original follows and Rust does not: handed back after the clone.
  "acme/linked": { "skills/tools/a/SKILL.md": "---\nname: a\n---\n", "skills/alias": { $link: "tools" } },
  // No commit: the clone works, `rev-parse HEAD` does not.
  "acme/empty": null,
  // Installs: a package every skill of which imports (companions, an integer-like category, a
  // trimmed name), a name the import refuses, and a category named like an Object.prototype key.
  "acme/clean": {
    "skills/tools/caveman/SKILL.md": "---\nname: caveman\ndescription: Talk like a caveman.\n---\nUgh.\n",
    "skills/tools/caveman/scripts/run.sh": "echo ugh\n",
    "skills/tools/caveman/references/notes.md": "# Notes\n",
    "skills/grill-me/SKILL.md": "---\ndescription: '  Grill the plan.  '\n---\n\nAsk hard questions.\n",
    "skills/10/zed/SKILL.md": "---\nname: zed\n---\nZ\n",
    "skills/10/beta/SKILL.md": "---\nname: beta\ndescription: 42\n---\nB\n",
    ".agents/skills/alpha/SKILL.md": "---\nname: \"  Alpha  \"\n---\nA\n",
  },
  "acme/badname": { "skills/x/SKILL.md": "---\nname: a/b\n---\n" },
  "acme/proto": { "skills/constructor/x/SKILL.md": "---\nname: x\n---\n" },
};
// Fixed commit dates, so the sha an install records is the same in the tests.
const gitDates = { GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" };
function makeRepos() {
  rmSync(REPOS, { recursive: true, force: true });
  for (const [name, files] of Object.entries(repos)) {
    const dir = join(REPOS, `${name}.git`);
    const git = (...args) => execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-C", dir, ...args], { stdio: "ignore", env: { ...process.env, ...gitDates } });
    mkdirSync(dir, { recursive: true });
    git("init", "-q", "-b", "main");
    if (!files) continue;
    for (const [path, content] of Object.entries(files)) {
      mkdirSync(resolve(dir, path, ".."), { recursive: true });
      if (typeof content === "string") writeFileSync(join(dir, path), content);
      else symlinkSync(content.$link, join(dir, path));
    }
    git("add", "-A");
    git("commit", "-q", "-m", "init");
  }
}
const gitconfig = { ".gitconfig": `[url "file://${REPOS}/"]\n\tinsteadOf = https://github.com/\n` };
const manifest = "name: proj\nversion: 1.0.0\n";
const states = {
  nodb: {},
  empty: { sql: "" },
  // A plugin in the library and a resource scanned from a project.
  lib: { files: { "proj/CLAUDE.md": "# Rules\n" }, setup: [["plugin", "create", "mine"], ["scan", "."]] },
  apm: { files: { "proj/apm.yml": manifest, "proj/notes.txt": "x\n" } },
  apmdeps: { files: { "proj/apm.yml": `${manifest}dependencies:\n  apm:\n    - acme/tools\n` } },
  // Harnesses for the project, an empty list for it, a global preference.
  projset: { setup: [["harness", "project", "set", "--harnesses", "codex,cursor"]] },
  projnone: { setup: [["harness", "project", "set", "--harnesses", "codex"]], sql: "UPDATE project_harnesses SET registered_harnesses = '[]';" },
  global: { setup: [["harness", "set", "--harnesses", "cursor"]] },
  // A detected harness with resources, one detected from a settings file, a plugin source.
  rules: { files: { "proj/.cursor/rules/a.mdc": "---\ndescription: a\n---\nBe brief.\n" } },
  claude: { files: { "proj/.claude/settings.json": "{}\n" } },
  agents: { files: { "proj/AGENTS.md": "# Agents\n" } },
  pluginsrc: { files: { "proj/.claude-plugin/plugin.json": "{\"name\":\"p\"}\n" } },
  // A registered marketplace, a Claude marketplace folder, a plugin with no resources.
  mkt: { files: { ".harnesstap/config.jsonc": `${JSON.stringify({ plugins: { marketplaces: [{ name: "team-marketplace", url: "https://example.com/team.git", platforms: ["claude-code"] }] } }, null, 2)}\n` } },
  // A legacy config.json that registers `m`, and a config.jsonc that does not parse.
  legacymkt: { files: { ".harnesstap/config.json": `${JSON.stringify({ plugins: { marketplaces: [{ name: "m", url: "git@github.com:acme/m.git", platforms: ["claude-code"] }] } }, null, 2)}\n` } },
  badconfig: { files: { ".harnesstap/config.jsonc": "{ plugins: [unclosed\n" } },
  claudemkt: { files: { ".claude/plugins/marketplaces/other/.claude-plugin/marketplace.json": "{\"name\":\"other\",\"plugins\":[]}\n" } },
  plugin: { setup: [["plugin", "create", "solo"]] },
  // GitHub sources cloned from `repos`: a cache with a catalog and stale staging, a session.
  git: { files: gitconfig },
  gitcache: { files: { ...gitconfig, ".harnesstap/cache/sources/acme/skills/catalog.json": "{}\n", ".harnesstap/cache/sources/acme/skills/old.txt": "old\n", ".harnesstap/cache/sources/acme/skills.incoming/stale.txt": "x\n", ".harnesstap/cache/sources/acme/skills.previous/stale.txt": "x\n" } },
  gitsession: { files: { ...gitconfig, ".harnesstap/github-session.json": "{\"clientId\":\"c\",\"accessToken\":\"tok\"}\n" } },
  // `plugin create --from`: its database opens before the clone (states last, so the indices
  // of the runs above stay put).
  gitcreate: { files: gitconfig },
  gitcreatedb: { files: gitconfig, setup: [["plugin", "create", "solo"]] },
  gitcreatecache: { files: { ...gitconfig, ".harnesstap/cache/sources/acme/skills/catalog.json": "{}\n", ".harnesstap/cache/sources/acme/skills.incoming/stale.txt": "x\n" } },
  // `add --global|--project` installs (states last, so the indices above stay put; `hashes`:
  // content hashes and blob names carry the import time). No harness target, a global
  // preference, a detected harness, an install to run again, a plugin to attach to, a folder
  // or dangling link where a link goes, a linked harness folder.
  gitnone: { files: gitconfig, hashes: true },
  gitpref: { files: gitconfig, setup: [["harness", "set", "--harnesses", "claude-code,cursor"]], hashes: true },
  gitdetect: { files: { ...gitconfig, ".claude/settings.json": "{}\n" }, hashes: true },
  gitinstalled: { files: gitconfig, setup: [["harness", "set", "--harnesses", "claude-code"], ["add", "acme/clean", "--global", "--all", "-y"]], hashes: true },
  gitsolo: { files: gitconfig, setup: [["harness", "set", "--harnesses", "claude-code"], ["plugin", "create", "solo"]], hashes: true },
  gitclash: { files: { ...gitconfig, ".agents/skills/caveman/SKILL.md": "mine\n", ".claude/skills/zed": { $link: "/nowhere" } }, setup: [["harness", "set", "--harnesses", "claude-code"]], hashes: true },
  gitlinkdir: { files: { ...gitconfig, "dots/claude/x": "x\n", ".claude": { $link: "dots/claude" } }, setup: [["harness", "set", "--harnesses", "claude-code"]], hashes: true },
  // `plugin create --from` with `--all` or `--skill` (states last; `hashes` as above): no harness
  // target, a global preference, an existing `x` with one skill attached and a later version
  // of it, a folder where a link goes.
  gitpcnone: { files: gitconfig, hashes: true },
  gitpcpref: { files: gitconfig, setup: [["harness", "set", "--harnesses", "claude-code,cursor"]], hashes: true },
  gitpcx: {
    files: gitconfig,
    setup: [["harness", "set", "--harnesses", "claude-code"], ["plugin", "create", "x", "--from", "acme/clean", "--skill", "caveman", "--tags", "old", "-d", "Old."], ["plugin", "create", "x", "--version", "2.0.0"]],
    hashes: true,
  },
  gitpcclash: { files: { ...gitconfig, ".agents/skills/caveman/SKILL.md": "mine\n" }, setup: [["harness", "set", "--harnesses", "claude-code"]], hashes: true },
  // Workspace exports (states last, so the indices above stay put): no database, an output that
  // exists, a plugin, an environment, a harness preference with an active profile pointer.
  wsnodb: {},
  wsexists: { files: { "proj/s.tar.gz": "old\n" } },
  wsplugin: { setup: [["plugin", "create", "mine"]] },
  wsenv: { sql: "INSERT INTO environments (id, name, created_at, updated_at) VALUES ('01J0000000000000000000ENV1', 'staging', '2024-01-01T00:00:00.000Z', '2024-01-01T00:00:00.000Z');" },
  wspref: { files: { ".harnesstap/active-profile.json": "{\n  \"name\": \"work\"\n}\n" }, setup: [["harness", "set", "--harnesses", "cursor"]] },
};

const c = (args, env) => (env ? { args, env } : { args });
const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
const colored = (args) => [c(args, on("1")), c(args, on("3")), c(args, { NO_COLOR: "1", FORCE_COLOR: "3" })];
const cmd = (head) => (...rest) => c([...head, ...rest]);
const compile = cmd(["compile"]);
const compiles = [
  compile(), compile("--target", "cursor"), compile("-t", "claude,cursor", "--dry-run"), compile("--all"),
  compile("--format", "json"), compile("--format", "xml"), compile("extra"), compile("--all", "--target", "x"),
  compile("--target", "nope"), compile("--project", "missing"), compile("--on-conflict", "nope"),
  compile("--strict-plugin-versions", "--ignore-plugin-versions"), compile("--global"), ...colored(["compile"]),
];
const add = cmd(["add"]);
const adds = [
  add("./local/skills-repo", "--project", "."), add("./vendor/skills", "--project", ".", "--skill", "triage", "--yes"),
  add("x"), add("  x  "), add(""), add("."), add("notes.txt"), add("../proj"), add("a/b/c"), add("a b/c"),
  add("café"), add("owner/repo"), add("./x"), add("git@host:a/b"), add("fatal: x"),
  add("x", "--plugin", "a", "--create-plugin", "b"), add("x", "--method", "bad"), add("x", "--method", ""),
  add("x", "--method", "copy"), add("x", "--format", "xml"), add("x", "--format", "json"), add("x", "--list"),
  ...colored(["add", "x"]),
];
const gitAdds = [
  add("acme/skills", "--list"), add("acme/skills", "--list", "--format", "json"), add("acme/skills"),
  add("acme/skills", "--skill", "caveman", "-y"), add("acme/skills", "--format", "json"), add("acme/plain"),
  add("acme/plugin", "--list"), add("acme/apm"), add("acme/rules", "--format", "json"), add("acme/empty"), add("acme/nope"), add("acme/linked", "--list"),
  add("acme/skills", "--global", "--all", "-y"), add("acme/skills", "--harness", "cursor"),
  c(["add", "acme/skills", "--list"], { GH_TOKEN: "t" }), ...colored(["add", "acme/skills", "--list"]),
];
const pc = (from, ...rest) => c(["plugin", "create", "x", "--from", from, ...rest]);
const gitCreates = [
  pc("acme/skills"), pc("acme/skills", "--format", "json"), pc("acme/skills", "--dry-run", "--exclude-category", "a"),
  pc("acme/skills", "--skill", " , "), pc("acme/plain"), pc("acme/plugin", "--format", "json"), pc("acme/empty"), pc("acme/nope"),
  pc("acme/linked"), pc("x"), pc("fatal: x"), pc("."), pc("git@host:a/b"), pc("acme/skills", "--all"),
  pc("acme/skills", "--skill", "caveman", "--dry-run"), pc("acme/skills", "--install"), pc("acme/skills", "--global"),
  pc("acme/skills", "--project"), pc("acme/skills", "--method", "copy"), pc("acme/skills", "--on-conflict", "merge"),
  pc("acme/skills", "--harness", "cursor"), c(["plugin", "create", "a/b", "--from", "acme/skills"]),
  c(["plugin", "create", "x", "--from", "acme/plain"], { GH_TOKEN: "t" }),
  c(["plugin", "create", "x", "--from", "acme/skills", "-y"], { HARNESSTAP_FORCE_WIZARD: "1" }),
  ...colored(["plugin", "create", "x", "--from", "acme/plain"]),
];
const exp = cmd(["migrate", "export"]);
const imp = cmd(["migrate", "import"]);
const migrates = [
  exp("./my-setup", "--plugin", "my-setup"), exp("./my-setup.ap.json", "--plugin", "my-setup", "--single-file"),
  exp("./team", "--plugin", "my-setup", "--embed-plugins"), exp("--plugin", "nope"), exp("-o", "out", "--plugin", "nope"),
  exp("x", "-o", "y.zip", "--plugin", "nope"), exp("--plugin", " a , b"), exp("--plugin", ","), exp("x", "--plugin", "mine"),
  exp("x", "--environment", "e"), exp("x", "--plugin", "a", "--resource", "skill:r"), exp("x.ZIP", "--plugin", "a", "--single-file"),
  exp("x", "--archive", "--single-file", "--plugin", "a"), exp("x", "--archive", "--plugin", "nope"), exp("x", "--resource", "skill:a"),
  exp("./s.tar.gz"), exp(), exp("x", "--plugin", "nope", "--format", "json"), exp("x", "--plugin", "nope", "--format", "xml"),
  exp("x", "--plugin", "café"), c(["m", "export", "x", "--plugin", "nope"]), ...colored(["migrate", "export", "x", "--plugin", "nope"]),
  imp("./my-setup"), imp("./my-setup.ap.json"), imp("$d"), imp(), imp(""), imp("x", "--environment"),
  imp("x", "--plugin", "--resource"), imp("x", "--plugin"), imp("x", "--workspace"), imp("notes.txt"), imp("notes.txt/sub"),
  imp("."), imp("x", "--format", "json"), imp("x", "--format", "xml"), imp("fatal: x"), imp("../nope/x"),
  imp("x", "--no-strict"), ...colored(["migrate", "import", "x"]),
];
const mirror = cmd(["mirror"]);
const mirrors = [
  mirror(), mirror("."), mirror(".", "--dry-run"), mirror(".", "--format", "json"), mirror(".", "--dry-run", "--format", "json"),
  mirror(".", "--reference", "plugin"), mirror(".", "--reference", "agents", "--dry-run"), mirror(".", "--reference", "auto"),
  mirror(".", "--reference", "main"), mirror(".", "--reference", "bogus"), mirror(".", "--reference", ""), mirror("missing"),
  mirror(".", "--from", "codex"), mirror(".", "--force-shift-reference", "codex"), mirror(".", "--from", "codex", "--reference", "auto"),
  mirror(".", "--from", ""), mirror(".", "--from", "nope"), mirror(".", "--from", "cursor", "--reference", "plugin"),
  mirror(".", "--from", "codex", "--reference", "agents"), mirror(".", "--format", "xml"), mirror("~"),
  ...colored(["mirror", "."]),
];
const sync = cmd(["resource", "sync"]);
const syncs = [
  sync(), sync("--dry-run"), sync("--overwrite"), sync("--format", "json", "--dry-run"), sync("--check"), sync("--force"),
  sync("--on-conflict", "replace"), sync("--on-conflict", "overwrite"), sync("--on-conflict", "merge"), sync("--on-conflict", "bogus"),
  sync("--on-conflict", ""), sync("--format", "xml"), sync("--format", "json"), sync(""), ...colored(["resource", "sync"]),
];
const selectors = [
  sync("plugin:formatter@my-marketplace"), sync("plugin_pin:formatter@my-marketplace"), sync("formatter@team-marketplace", "--overwrite"),
  sync("formatter@team-marketplace", "--overwrite", "--force"), sync(" formatter@team-marketplace "), sync("formatter@m", "--dry-run"),
  sync("formatter@m", "--format", "json"), sync("plugin_pin:formatter@m", "--format", "json"), sync("formatter@m", "--check"),
  sync("formatter@m", "--on-conflict", "bogus"), sync("formatter@cursor-public"), sync("formatter@claude-plugins-official"),
  sync("formatter@other"), sync("skill:formatter"), sync("formatter"), sync("plugin:"), sync("formatter@caf\u00e9"),
  sync("acme/tools"), sync("formatter@fatal: x"), ...colored(["resource", "sync", "formatter@m"]),
];
const inst = (...rest) => add("acme/clean", ...rest);
const installs = [
  inst("--global", "--all", "-y"), inst("--global", "--skill", "caveman,grill-me", "-y", "--format", "json"),
  inst("--project", "--all", "-y"), inst("--project", "sub", "--skill", "alpha", "-y"), inst("--global", "--all"),
  inst("--global", "--all", "-y", "--dry-run"), inst("--global", "--skill", "caveman", "--dry-run", "--format", "json"),
  inst("--global", "--all", "-y", "--create-plugin", "bundle"), inst("--global", "--all", "-y", "--create-plugin", "bundle", "--format", "json"),
  inst("--global", "--all", "-y", "--plugin", "nope"), inst("--global", "--skill", "nope,caveman,x", "-y"), inst("--global", "-y"),
  inst("--global", "--project", "--all", "-y"), inst("--global", "--all", "-y", "--harness", "codex,cursor"),
  inst("--project", "--all", "-y", "--harness", "codex,codex"), inst("--global", "--all", "-y", "--harness", "nope"),
  inst("--global", "--all", "-y", "--method", "copy"), add("acme/skills", "--global", "--all", "-y"),
  add("acme/badname", "--global", "--all", "-y"), add("acme/proto", "--global", "--all", "-y"),
  add("acme/linked", "--global", "--all", "-y"), add("acme/nope", "--global", "--all", "-y"),
  c(["add", "acme/clean", "--global", "--all", "-y"], { LANG: "de_DE.UTF-8" }),
  c(["add", "acme/clean", "--global", "--all", "-y", "--format", "json"], on("3")),
  ...colored(["add", "acme/clean", "--global", "--all", "-y"]),
  c(["add", "acme/clean", "--global", "--all"], { HARNESSTAP_FORCE_WIZARD: "1" }),
  inst("--project", "sub", "--skill", "Alpha", "-y"),
];
const pcc = (...rest) => pc("acme/clean", ...rest);
const pccArgs = ["plugin", "create", "x", "--from", "acme/clean", "--all"];
const pcImports = [
  pcc("--all"), pcc("--skill", "caveman,zed", "--format", "json"), pcc("--all", "--dry-run"),
  pcc("--skill", "zed", "--dry-run", "--install", "--global", "--format", "json"), pcc("--all", "--install", "--global"),
  pcc("--all", "--tags", " a, ,b", "--profile", "-d", "Desc.", "--version", "2.0.0", "--format", "json"),
  pcc("--skill", "nope,caveman,y"), pcc("--all", "--exclude-category", "tools"), pcc("--all", "--method", "bad"),
  pcc("--all", "--method", "copy"), pcc("--all", "--install", "--global", "--method", "copy"), pcc("--all", "--on-conflict", "bogus"),
  pcc("--all", "--harness", "nope"), pcc("--all", "--install"), pcc("--all", "--global", "--project"),
  pc("acme/badname", "--all"), pc("acme/proto", "--all"), pc("acme/linked", "--all"), pc("acme/nope", "--all"), pc("acme/plain", "--all"),
  c(pccArgs, { LANG: "de_DE.UTF-8" }), c([...pccArgs, "--format", "json"], on("3")), ...colored(pccArgs),
  c([...pccArgs, "--interactive"], { HARNESSTAP_FORCE_WIZARD: "1" }), pcc("--all", "--version", ""),
  pcc("--all", "--on-conflict", "merge"), pcc("--all", "--install", "--project", "sub", "--harness", "codex"),
];
const argvs = {
  nodb: [...compiles, ...adds, ...migrates, ...mirrors, ...syncs, ...selectors],
  empty: [...compiles.slice(0, 4), ...migrates, ...mirrors, ...syncs, ...selectors],
  lib: [exp("x", "--plugin", "mine"), exp("x", "--plugin", "nope"), sync(), sync("--format", "json"), sync("formatter@m"), mirror(".")],
  mkt: [sync("formatter@team-marketplace"), sync("formatter@m"), sync("formatter@m", "--format", "json")],
  claudemkt: [sync("formatter@other"), sync("formatter@m")],
  legacymkt: [sync("formatter@m"), sync("formatter@n"), sync("formatter@n", "--format", "json")],
  badconfig: [sync("formatter@m"), sync("formatter@m", "--format", "json")],
  plugin: [sync("formatter@m"), sync()],
  git: gitAdds,
  gitcache: [add("acme/skills", "--list")],
  gitsession: [add("acme/skills", "--list", "--format", "json")],
  apm: [...compiles, add("notes.txt"), imp("notes.txt"), imp("apm.yml")],
  apmdeps: [compile(), compile("--dry-run")],
  projset: mirrors,
  projnone: [mirror("."), mirror(".", "--from", "codex"), mirror(".", "--dry-run", "--format", "json")],
  global: [mirror("."), mirror(".", "--reference", "auto"), mirror(".", "--from", "codex")],
  rules: [mirror("."), mirror(".", "--reference", "agents"), mirror(".", "--from", "codex", "--reference", "auto")],
  claude: [mirror("."), mirror(".", "--reference", "auto"), mirror(".", "--from", "codex")],
  agents: [mirror("."), mirror(".", "--reference", "agents"), mirror(".", "--from", "cursor", "--reference", "auto")],
  pluginsrc: [mirror(".", "--from", "codex", "--reference", "plugin"), mirror(".", "--from", "codex", "--reference", "auto")],
  gitcreate: gitCreates,
  gitcreatedb: [pc("acme/skills"), pc("acme/plain"), c(["plugin", "create", "solo", "--from", "acme/empty"])],
  gitcreatecache: [pc("acme/skills")],
  gitnone: [inst("--global", "--all", "-y"), inst("--project", "--skill", "caveman", "-y", "--format", "json"), inst("--global", "--all", "-y", "--dry-run")],
  gitpref: installs,
  gitdetect: [inst("--global", "--all", "-y")],
  gitinstalled: [inst("--global", "--all", "-y"), inst("--global", "--skill", "caveman", "-y", "--format", "json", "--create-plugin", "bundle")],
  gitsolo: [
    inst("--global", "--all", "-y", "--plugin", "solo"), inst("--global", "--skill", "zed", "-y", "--plugin", "solo", "--format", "json"),
    inst("--global", "--all", "-y", "--create-plugin", "solo"),
  ],
  gitclash: [inst("--global", "--all", "-y"), inst("--global", "--skill", "grill-me", "-y"), inst("--global", "--skill", "zed", "-y")],
  gitlinkdir: [inst("--global", "--all", "-y"), inst("--project", "--all", "-y")],
  gitpcnone: pcImports,
  gitpcpref: [
    pcc("--all", "--install", "--global"), pcc("--skill", "caveman", "--install", "--project", "--format", "json"),
    pcc("--all", "--install", "--global", "--method", "symlink", "--harness", "codex,cursor", "--format", "json"),
    pcc("--all", "--install", "--global", "--dry-run"),
  ],
  gitpcx: [
    pcc("--all"), pcc("--all", "--on-conflict", "skip"), pcc("--all", "--on-conflict", "merge"),
    pcc("--skill", "caveman", "--on-conflict", "merge", "--format", "json"), pcc("--skill", "caveman", "--on-conflict", "merge"),
    pcc("--all", "--on-conflict", "replace", "--format", "json"), pcc("--all", "--on-conflict", "overwrite", "-d", "New.", "--tags", "t"),
    pcc("--all", "--dry-run"), pcc("--all", "--dry-run", "--on-conflict", "merge"),
    pcc("--all", "--dry-run", "--on-conflict", "replace", "--format", "json"), pcc("--all", "--on-conflict", "merge", "--install", "--global"),
    c([...pccArgs, "--interactive", "-y", "--on-conflict", "merge"], { HARNESSTAP_FORCE_WIZARD: "1" }),
    pcc("--all", "--version", "2.0.0", "--on-conflict", "merge"),
  ],
  gitpcclash: [pcc("--all", "--install", "--global"), pcc("--all")],
  wsnodb: [
    exp("./s.tar.gz", "--include-plugins"), exp("s.tar.gz", "--embed-plugins", "--format", "json"), exp("S.TAR.GZ"),
    exp("state.json"), exp("state.json", "--include-plugins", "--format", "json"), exp("x.JSON"), exp("x.ap.json"),
    exp("out", "--workspace"), exp("--workspace"), exp("-o", "sub/dir/s.tar.gz"), exp("x.zip", "--workspace"),
    exp("x", "--workspace", "--single-file"), exp(".json"), exp("/s.tar.gz"), exp("s.tar.gz", "--format", "xml"),
    exp("s.tar.gz", "--plugin", ""), exp("~/s.tar.gz"), c(["m", "export", "s.tar.gz", "--include-plugins"]),
    ...colored(["migrate", "export", "c.tar.gz"]),
  ],
  wsexists: [exp("./s.tar.gz"), exp("./s.tar.gz", "--format", "json")],
  wsplugin: [exp("./s.tar.gz", "--include-plugins"), exp("s.json")],
  wsenv: [exp("./s.tar.gz"), exp("s.json", "--include-plugins")],
  wspref: [exp("./s.tar.gz"), exp("s.json"), exp("s.json", "--format", "json"), exp("s.tar.gz", "--include-plugins", "--format", "json")],
};

function normHome(text, home) {
  for (const from of [realpathSync(home), home]) text = text.split(from).join("$HOME");
  return text;
}
const normAll = (text, home) => normHome(text, home)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>");
// The members of a gzipped tar (folders as `true`, files as text), or null when `tar` cannot read it.
function untar(file) {
  const dir = mkdtempSync(join(tmpdir(), "ht-untar-"));
  try {
    execFileSync("tar", ["-xzf", file, "-C", dir], { stdio: "ignore" });
    const out = {};
    const walk = (d, rel) => {
      for (const name of readdirSync(d).sort()) {
        const full = join(d, name);
        if (statSync(full).isDirectory()) {
          out[`${rel}${name}/`] = true;
          walk(full, `${rel}${name}/`);
        } else out[`${rel}${name}`] = readFileSync(full, "utf8");
      }
    };
    walk(dir, "");
    return out;
  } catch {
    return null;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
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
        if (!/^\.harnesstap\/cache\/sources\/.*\/\.git$/.test(r)) walk(full, `${r}/`);
      } else {
        const head = readFileSync(full).subarray(0, 2);
        const members = head[0] === 0x1f && head[1] === 0x8b ? untar(full) : null;
        if (members) out[r] = { $tar: members };
        else out[r] = /\.db(-wal|-shm|-journal)?$/.test(name) ? "<db>" : readFileSync(full, "utf8");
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
// Content hashes (and so blob names) of imported skills carry the import time: the blobs are
// one sorted list of their contents (so their count is kept) and every sha256 hex is `<hash>`
// (`without_hashes` in fixtures.rs, which also checks each blob against its row).
const BLOBS = ".harnesstap/blobs/sha256/<blobs>";
function withoutHashes(snap) {
  const files = {};
  const blobs = [];
  for (const [path, content] of Object.entries(snap.files)) {
    if (/^\.harnesstap\/blobs\/sha256\/[0-9a-f]{2}\/[0-9a-f]{64}$/.test(path)) blobs.push(content);
    else files[path.replace(/^(\.harnesstap\/blobs\/sha256\/)[0-9a-f]{2}\/$/, "$1<h2>/")] = content;
  }
  if (blobs.length) files[BLOBS] = blobs.sort();
  return JSON.parse(JSON.stringify({ files, tables: snap.tables }).replace(/[0-9a-f]{64}/g, "<hash>").replace(/sha256\/[0-9a-f]{2}\/<hash>/g, "sha256/<h2>/<hash>"));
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
makeRepos();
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
      if (typeof content === "string") writeFileSync(full, content);
      else symlinkSync(content.$link, full);
    }
    for (const argv of def.setup ?? []) {
      const r = await sandboxed(home, argv);
      if (r.code !== 0) throw new Error(`setup ${argv.join(" ")}: ${r.stderr}`);
    }
    if (def.sql !== undefined) {
      if (!def.setup) await sandboxed(home, ["zzz-setup"]);
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec(def.sql);
      db.close();
    }
    befores[state] ??= snapshot(home, normHome);
    const shot = () => (def.hashes ? withoutHashes(snapshot(home, normAll)) : snapshot(home, normAll));
    const unchanged = JSON.stringify(shot());
    const out = await sandboxed(home, args, extra);
    const after = shot();
    results[i] = { state, args, ...(extra ? { env: extra } : {}), stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
    if (JSON.stringify(after) !== unchanged) results[i].after = after;
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
writeFileSync(join(here, "fixtures", "cluster-runs.json"), `${JSON.stringify({ repos, states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} cluster runs`);
