// Records `harness sync` of dist/bin.js, built with HT_RELEASE=1, for tests/fixtures.rs
// (`harness_sync_runs_match_the_original`), in the format of plugin-runs.json: homes with
// skills, rules, agents, commands, MCP servers and plugins of two to twelve harnesses, never
// synced, synced once (and then edited, removed or replaced by the user), with profiles and
// plugins applied, and projects with and without a git origin or their own harness set.
//
// Each state is built once (its files, then `steps`: commands of the original, writes, removals,
// links, sql) and snapshotted. Every run starts from that snapshot written again the way
// `rebuild` in fixtures.rs does it: in the recorded order, the n-th file dated n seconds after a
// fixed time, as the last write wins a conflict. Writes tests/fixtures/harness-sync-runs.json.
// Record on Linux, as a user who is not root, with Linux node_modules:
//   docker run --rm --user node -e TZ=UTC --tmpfs /tmp:exec -v "$PWD":/w -v <volume>:/w/node_modules \
//     -w /w node:24 sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-sync-fixtures.mjs'
import { execFile } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = import.meta.dirname;
const repo = resolve(here, "../../..");
const BASE = "/tmp/ht-cli-sync";
const sandbox = join(repo, "rust/run-sandboxed.sh");
const bin = join(repo, "dist/bin.js");

/** The files under a folder, as a state's `files`. */
function tree(dir, prefix = "") {
  const out = {};
  for (const name of readdirSync(dir).sort()) {
    const full = join(dir, name);
    if (statSync(full).isDirectory()) Object.assign(out, tree(full, `${prefix}${name}/`));
    else out[prefix + name] = readFileSync(full, "utf8");
  }
  return out;
}
const setup = (group) => tree(join(repo, "rust/agent-rs/cases", group, "setup/home"));
const recorded = (file, state) => JSON.parse(readFileSync(join(here, "fixtures", `${file}-runs.json`), "utf8")).states[state];

const skill = (name, body) => `---\nname: ${name}\ndescription: The ${name} skill\n---\n\n${body}\n`;
const agent = (name, body) => `---\nname: ${name}\ndescription: The ${name} agent\n---\n\n${body}\n`;
const config = (mode) => `{\n  // how plugin folders are shared\n  "harnessSync": { "pluginResources": "${mode}" }\n}\n`;
const git = (origin) => ({
  "HEAD": "ref: refs/heads/main\n", "objects/": true, "refs/": true,
  "config": `[core]\n\trepositoryformatversion = 0\n\tbare = false\n${origin ? `[remote "origin"]\n\turl = ${origin}\n` : ""}`,
});
const under = (prefix, files) => Object.fromEntries(Object.entries(files).map(([k, v]) => [prefix + k, v]));

const home = {
  ".agents/skills/shared/SKILL.md": skill("shared", "Shared by every harness."),
  ".claude.json": `${JSON.stringify({ numStartups: 4, mcpServers: { docs: { command: "npx", args: ["-y", "docs-mcp"], env: { MODE: "fast" } } } }, null, 2)}\n`,
  ".claude/CLAUDE.md": "# My rules\n\nWrite short answers.\n",
  ".claude/agents/helper.md": agent("helper", "Help from Claude."),
  ".claude/commands/ship.md": "---\ndescription: Ship it\n---\n\nRun the checks, then ship.\n",
  ".claude/settings.json": `${JSON.stringify({ model: "sonnet", env: { TEAM: "core" }, permissions: { allow: ["Bash(npm test)"], deny: ["Read(.env)"] }, hooks: { PostToolUse: [{ matcher: "Edit", hooks: [{ type: "command", command: "npm run lint" }] }] } }, null, 2)}\n`,
  ".claude/skills/review/SKILL.md": skill("review", "Review with care."),
  ".claude/skills/review/scripts/run.sh": "#!/bin/sh\necho review\n",
  ".codex/config.toml": "model = \"o4\"\n\n[mcp_servers.search]\ncommand = \"search-mcp\"\nargs = [\"--fast\"]\n",
  ".cursor/agents/helper.md": agent("helper", "Help from Cursor."),
  ".cursor/mcp.json": `${JSON.stringify({ mcpServers: { web: { url: "https://mcp.example.com/sse" } } }, null, 2)}\n`,
  ".cursor/rules/style.mdc": "---\ndescription: Style\nalwaysApply: true\n---\n\nUse tabs.\n",
  ".cursor/skills/lint/SKILL.md": skill("lint", "Lint the code."),
  "notes.txt": "mine\n",
};
const proj = under("proj/", {
  "AGENTS.md": "# Project\n\nBe kind.\n",
  ".claude/agents/tester.md": agent("tester", "Test it."),
  ".claude/skills/deploy/SKILL.md": skill("deploy", "Deploy the project."),
  ".cursor/rules/api.mdc": "---\ndescription: API\nglobs: src/api/**\nalwaysApply: false\n---\n\nVersion the API.\n",
  ".cursor/mcp.json": `${JSON.stringify({ mcpServers: { db: { command: "db-mcp" } } }, null, 2)}\n`,
  "src/index.ts": "export {};\n",
});
const set = (list) => ({ args: ["harness", "set", "--harnesses", list] });
const three = set("claude-code,cursor,codex");
const sync = (...more) => ({ args: ["harness", "sync", ...more] });
const projectSet = (list) => ({ args: ["harness", "project", "set", "--project", ".", "--harnesses", list] });
const material = setup("harness-sync-material");
const plugins = setup("harness-sync-plugins");

const states = {
  nodb: { files: home },
  unset: { files: home, steps: [{ args: ["plugin", "list"] }] },
  one: { files: home, steps: [set("cursor")] },
  bare: { files: {}, steps: [three] },
  home: { files: home, steps: [three] },
  pair: { files: home, steps: [set("cursor,claude-code")] },
  many: { files: home, steps: [set("claude-code,cursor,codex,goose,opencode,github-copilot,copilot-cli,gemini-cli,grok-build,deepseek-harness,muse-code,minimax-code")] },
  others: { files: home, steps: [set("claude-code,windsurf,roo,zed,amp")] },
  synced: { files: home, steps: [three, sync()] },
  "synced-copy": { files: home, steps: [three, sync("--plugin-resources", "copy")] },
  edited: {
    files: home,
    steps: [three, sync(), {
      append: { ".codex/AGENTS.md": "\nMine too.\n", ".codex/config.toml": "\n[mcp_servers.extra]\ncommand = \"extra\"\n", ".claude/skills/review/SKILL.md": "\nAnd slowly.\n" },
      write: { ".cursor/agents/helper.md": agent("helper", "Changed by hand.") },
    }],
  },
  removed: { files: home, steps: [three, sync(), { remove: [".claude/skills/review", ".cursor/rules/style.mdc", ".claude/agents/helper.md"] }] },
  fewer: { files: home, steps: [three, sync(), set("claude-code,cursor")] },
  mine: {
    files: { ...home, ".codex/AGENTS.md": "# Codex, by hand\n", ".cursor/commands/ship.md": "My own ship.\n", ".agents/skills/review/SKILL.md": skill("review", "My own review.") },
    steps: [three],
  },
  linked: { files: home, steps: [three, { remove: [".claude/CLAUDE.md"], write: { "dotfiles/AGENTS.md": "# Dotfiles\n" }, link: { ".claude/CLAUDE.md": "../dotfiles/AGENTS.md" } }] },
  broken: { files: { ...home, ".claude/settings.json": "{ not json", ".codex/config.toml": "model = \n" }, steps: [three] },
  blocked: { files: { ...home, ".codex/prompts": "a file\n", ".agents/skills": "a file\n", ".agents/skills/shared/SKILL.md": undefined }, steps: [three] },
  material: { files: material, steps: [three] },
  "material-copy": { files: { ...material, ".harnesstap/config.jsonc": config("copy") }, steps: [three] },
  "material-synced": { files: material, steps: [three, sync()] },
  "material-copied": { files: material, steps: [three, sync("--plugin-resources", "copy")] },
  "material-cloned": { files: material, steps: [three, sync("--plugin-resources", "clone")] },
  "material-edited": {
    files: material,
    steps: [three, sync("--plugin-resources", "copy"), {
      append: { ".agents/skills/apply/SKILL.md": "\nMine.\n" },
      write: { ".agents/skills/brainstorm/notes.md": "mine\n", ".agents/skills/zsh-tips/.harnesstap": "not json" },
    }],
  },
  "material-unmarked": { files: material, steps: [three, sync("--plugin-resources", "copy"), { remove: [".agents/skills/apply/.harnesstap"] }] },
  "material-mine": { files: { ...material, ".agents/skills/apply/SKILL.md": skill("apply", "My own apply.") }, steps: [three] },
  "material-updated": {
    files: material,
    steps: [three, sync(), { append: { ".claude/plugins/cache/obra/superpowers/1.0.0/skills/apply/SKILL.md": "\nNewer.\n" } }],
  },
  plugins: { files: plugins, steps: [three] },
  "plugins-synced": { files: plugins, steps: [three, sync()] },
  profile: { from: ["profile", "use-applied"], files: home, steps: [three] },
  "profile-synced": { from: ["profile", "use-applied"], files: home, steps: [three, sync()] },
  "profile-edited": { from: ["profile", "use-edited"], files: home, steps: [three] },
  work: { from: ["environment-write", "work"], files: { ...home, ...proj }, steps: [three] },
  project: { files: { ...home, ...proj }, steps: [three] },
  "project-git": { files: { ...home, ...proj, ...under("proj/.git/", git("")) }, steps: [three] },
  "project-origin": { files: { ...home, ...proj, ...under("proj/.git/", git("git@github.com:acme/site.git")) }, steps: [three] },
  "project-moved": { files: { ...home, ...proj }, steps: [three, projectSet("claude-code,cursor"), { write: under("proj/.git/", git("https://github.com/acme/site.git")) }] },
  "project-own": { files: { ...home, ...proj }, steps: [three, projectSet("cursor,codex")] },
  "project-only": { files: { ...home, ...proj }, steps: [projectSet("cursor,claude-code")] },
  "project-synced": { files: { ...home, ...proj }, steps: [three, sync("--project", ".")] },
  "project-edited": {
    files: { ...home, ...proj },
    steps: [three, sync("--project", "."), { append: { "proj/AGENTS.md": "\nMore.\n", "proj/.cursor/agents/tester.md": "\nMine.\n" }, remove: ["proj/.cursor/rules/api.mdc"] }],
  },
  "project-bare": { files: home, steps: [three] },
};

const json = ["--format", "json"];
const dry = ["--dry-run"];
const mode = (m) => ["--plugin-resources", m];
const all = [[], json, dry, [...dry, ...json], mode("copy"), [...mode("clone"), ...json], [...mode("symlink"), ...dry]];
const some = [[], json, [...dry, ...json], [...mode("copy"), ...json]];
const refusals = [["--format", "xml"], mode("hardlink"), [...mode("hardlink"), "--format", "xml"], [...mode(""), ...dry], ["--project", "", ...dry]];
const inProject = (list) => list.map((more) => ["--project", ".", ...more]);
const runs = {
  nodb: [[], json, dry, ...refusals], unset: [[], json, dry, ...refusals], one: [[], json, dry], bare: some,
  home: [...all, ...refusals], pair: all, many: some, others: some, synced: all, "synced-copy": some, edited: all,
  removed: some, fewer: some, mine: all, linked: all, broken: some, blocked: some,
  material: all, "material-copy": some, "material-synced": all, "material-copied": all, "material-cloned": all,
  "material-edited": all, "material-unmarked": some, "material-mine": all, "material-updated": all,
  plugins: some, "plugins-synced": some, profile: all, "profile-synced": some, "profile-edited": some,
  work: [...some, ...inProject(some)],
  project: [...inProject(all), ["--project", "../proj/"], ["--project", "../proj/src"], ["--project", "missing"], ["--project", "missing", ...json]],
  "project-git": inProject(some), "project-origin": inProject(all), "project-moved": inProject(some),
  "project-own": inProject(all), "project-only": [...inProject(some), []], "project-synced": inProject(all),
  "project-edited": inProject(all), "project-bare": inProject(some),
};

const norm = (text, at) => text.split(at).join("$HOME");
const normAll = (text, at) => norm(text, at)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>");

function snapshot(at, normalize) {
  const files = {};
  const walk = (dir, rel) => {
    for (const name of readdirSync(dir).sort()) {
      const full = join(dir, name);
      const path = `${rel}${name}`;
      if (lstatSync(full).isSymbolicLink()) files[path] = { $link: readlinkSync(full) };
      else if (statSync(full).isDirectory()) {
        files[`${path}/`] = true;
        walk(full, `${path}/`);
      } else files[path] = /\.db(-wal|-shm|-journal)?$/.test(name) ? "<db>" : readFileSync(full, "utf8");
    }
  };
  walk(at, "");
  const tables = {};
  const dbPath = join(at, ".harnesstap/harnesstap.db");
  if (existsSync(dbPath)) {
    const db = new DatabaseSync(dbPath);
    for (const { name } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all()) {
      const rows = db.prepare(`SELECT * FROM "${name}"`).all().map((row) =>
        Object.fromEntries(Object.entries(row).map(([k, v]) => [k, v instanceof Uint8Array ? { $blob: Buffer.from(v).toString("hex") } : v])));
      if (rows.length) tables[name] = rows;
    }
    db.close();
  }
  return JSON.parse(normalize(JSON.stringify({ files, tables }), at));
}

async function original(at, args) {
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "node", bin, ...args], {
      timeout: 60000, maxBuffer: 1 << 28, cwd: join(at, "proj"),
      env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: at },
    });
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}

function put(at, files) {
  for (const [path, content] of Object.entries(files)) {
    if (content === undefined) continue;
    const full = join(at, path);
    mkdirSync(content === true ? full : dirname(full), { recursive: true });
    if (typeof content === "string" && content !== "<db>") writeFileSync(full, content);
    else if (content.$link !== undefined) symlinkSync(content.$link, full);
  }
}

/** What `rebuild` in fixtures.rs does. */
function rebuild(at, state) {
  mkdirSync(join(at, "proj"), { recursive: true });
  const before = JSON.parse(JSON.stringify(state).split("$HOME").join(at));
  put(at, before.files);
  for (const [n, [path, content]] of Object.entries(before.files).entries()) {
    if (typeof content === "string" && content !== "<db>") utimesSync(join(at, path), 1700000000 + n, 1700000000 + n);
  }
}
function fill(at, before) {
  const db = new DatabaseSync(join(at, ".harnesstap/harnesstap.db"));
  db.exec("PRAGMA foreign_keys = OFF; BEGIN");
  for (const [table, rows] of Object.entries(JSON.parse(JSON.stringify(before.tables).split("$HOME").join(at)))) {
    db.exec(`DELETE FROM "${table}"`);
    for (const row of rows) {
      const keys = Object.keys(row);
      db.prepare(`INSERT INTO "${table}" (${keys.map((k) => `"${k}"`).join(", ")}) VALUES (${keys.map(() => "?").join(", ")})`)
        .run(...Object.values(row).map((v) => (v?.$blob !== undefined ? Buffer.from(v.$blob, "hex") : v)));
    }
  }
  db.exec("COMMIT");
  db.close();
}

async function pool(items, work) {
  let next = 0;
  await Promise.all(Array.from({ length: 8 }, async () => {
    while (next < items.length) await work(items[next], next++);
  }));
}

rmSync(BASE, { recursive: true, force: true });
const wanted = Object.keys(runs);
const befores = Object.fromEntries(wanted.map((name) => [name, undefined]));
mkdirSync(join(BASE, "template/proj"), { recursive: true });
await original(join(BASE, "template"), ["plugin", "list"]);
const template = readFileSync(join(BASE, "template/.harnesstap/harnesstap.db"));
const library = (at, state) => {
  if (Object.keys(state.tables).length === 0) return;
  writeFileSync(join(at, ".harnesstap/harnesstap.db"), template);
  fill(at, state);
};
await pool(wanted, async (name) => {
  const { from, files, steps = [] } = states[name];
  const at = join(BASE, `state-${name}`);
  mkdirSync(join(at, "proj"), { recursive: true });
  if (from) {
    const base = recorded(...from);
    rebuild(at, base);
    library(at, base);
  }
  put(at, files);
  for (const step of steps) {
    if (step.args) {
      const { code, stderr } = await original(at, step.args);
      if (code !== 0) throw new Error(`[${name}] ${step.args.join(" ")}: ${stderr}`);
    }
    for (const path of step.remove ?? []) rmSync(join(at, path), { recursive: true });
    put(at, step.write ?? {});
    for (const [path, text] of Object.entries(step.append ?? {})) writeFileSync(join(at, path), readFileSync(join(at, path), "utf8") + text);
    for (const [path, target] of Object.entries(step.link ?? {})) symlinkSync(target, join(at, path));
  }
  befores[name] = snapshot(at, norm);
});
const cases = wanted.flatMap((state) => runs[state].map((more) => ({ state, args: ["harness", "sync", ...more] })));
const results = new Array(cases.length);
await pool(cases, async ({ state, args }, i) => {
  const at = join(BASE, String(i));
  rebuild(at, befores[state]);
  library(at, befores[state]);
  const unchanged = JSON.stringify(snapshot(at, normAll));
  const out = await original(at, args);
  const after = snapshot(at, normAll);
  results[i] = { state, args, stdout: normAll(out.stdout, at), stderr: normAll(out.stderr, at), code: out.code };
  if (JSON.stringify(after) !== unchanged) results[i].after = after;
  rmSync(at, { recursive: true, force: true });
});
rmSync(BASE, { recursive: true, force: true });
writeFileSync(join(here, "fixtures/harness-sync-runs.json"), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} runs over ${wanted.length} states`);
