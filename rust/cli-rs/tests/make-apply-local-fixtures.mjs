// Records `ht apply <plugin>` for plugins of the local library (dist/bin.js, built with
// HT_RELEASE=1) for tests/fixtures.rs (`apply_local_runs_match_the_original`), in the format of
// apply-runs.json. Each case gets its own HOME: the source tree is scanned into the library, the
// state's plugins are made with `plugin create` and `plugin edit`, the state may apply once and
// then edit files, then the argv runs from HOME/proj. Selectors that are not in the library go
// to the catalog, which the sandbox refuses. Writes tests/fixtures/apply-local-runs.json.
// Record on Linux, as a user who is not root, through rust/run-sandboxed.sh, with
// better-sqlite3 built for Linux and loaded in place of the macOS one, and SHELL unset:
//   NODE_OPTIONS="--require <redirect.cjs>" node rust/cli-rs/tests/make-apply-local-fixtures.mjs
import { execFile } from "node:child_process";
import { isUtf8 } from "node:buffer";
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");


// The tree scanned into the library: Claude Code and Cursor resources, an MCP server whose env
// refers to an unset variable.
const source = {
  "src/.claude/skills/review/SKILL.md": "---\nname: review\ndescription: Review code\n---\nReview carefully.\n",
  "src/.claude/skills/review/notes.md": "Notes.\n",
  "src/.claude/commands/fix.md": "---\ndescription: Fix it\n---\nFix the bug.\n",
  "src/.claude/agents/helper.md": "---\nname: helper\ndescription: Helps\n---\nYou help.\n",
  "src/.cursor/rules/style.mdc": "---\ndescription: Style\nalwaysApply: true\n---\nUse tabs.\n",
  "src/.mcp.json": '{"mcpServers":{"docs":{"command":"npx","args":["docs-mcp"],"env":{"TOKEN":"${DOCS_TOKEN}"}}}}\n',
  "src/CLAUDE.md": "# Project\nBe kind.\n",
  "src/caf\u00e9/.claude/skills/r\u00e9sum\u00e9/SKILL.md": "---\nname: r\u00e9sum\u00e9\ndescription: R\u00e9sum\u00e9 \u{1f680}\n---\nSummarize.\n",
  // Scanned only by the states that use them: a word joiner (a warning) and a right-to-left
  // override (critical).
  "more/.claude/skills/joined/SKILL.md": "---\nname: joined\ndescription: Joined\n---\nWord\u2060joiner.\n",
  "more/.claude/skills/hidden/SKILL.md": "---\nname: hidden\ndescription: Hidden\n---\nAbc\u202edef.\n",
};
const policy = (enforcement) =>
  `name: org\nversion: 1.0.0\nenforcement: ${enforcement}\nmanifest:\n  content_types:\n    allow: [hook]\n`;
const trees = {
  bare: { ...source },
  // A harness folder the targets fall back to.
  claude: { ...source, "proj/.claude/settings.json": "{}\n" },
  // Targets declared in the manifest.
  manifest: { ...source, "proj/apm.yml": 'name: proj\nversion: "1.0.0"\ntargets:\n  - cursor\n' },
  // A file of the user's where the skill would go.
  conflict: { ...source, "proj/.claude/skills/review/SKILL.md": "Mine.\n" },
  // An org policy that allows only hooks, at each enforcement.
  policyWarn: { ...source, "proj/apm-policy.yml": policy("warn") },
  policyBlock: { ...source, "proj/apm-policy.yml": policy("block") },
  policyOff: { ...source, "proj/apm-policy.yml": policy("off") },
  // A manifest that opts in to executable trust, with a default environment.
  optIn: {
    ...source,
    "proj/apm.yml": 'name: proj\nversion: "1.0.0"\ndefault_environment: dev\nexecutables:\n  allow:\n    kit: { hooks: true }\n',
  },
  emptyEnv: { ...source, "proj/apm.yml": 'name: proj\nversion: "1.0.0"\ndefault_environment: ""\n' },
  // The user's link, out of the project, where the skill would go.
  link: { ...source, "proj/.claude/skills/review/SKILL.md": { $link: "/etc/hostname" } },
  // A lock that placed the skill in the Claude Code folder, with no ownership rows.
  placed: {
    ...source,
    "proj/apm.lock.yaml": 'lockfile_version: "1"\ndependencies: []\nlocal_deployed_file_hashes:\n  .claude/skills/review/SKILL.md: sha256:00\n',
  },
  // The skill's source in the project, with a companion that is not text.
  binary: {
    ...source,
    "proj/.claude/skills/review/SKILL.md": source["src/.claude/skills/review/SKILL.md"],
    "proj/.claude/skills/review/logo.bin": { $hex: "89504e470d0a1a0aff00fe" },
  },
};

const scan = [["scan", "../src"], ["scan", "../src/caf\u00e9"]];
const create = (name, ...adds) => [["plugin", "create", name], ["plugin", "edit", name, ...adds.flatMap((a) => ["--add", a])]];
const states = {
  one: { setup: [...scan, ...create("demo", "skill:review", "command:fix")] },
  full: {
    setup: [...scan, ...create("demo", "skill:review", "command:fix", "agent:helper", "instruction:style", "instruction:claude-instructions")],
  },
  mcp: { setup: [...scan, ...create("demo", "skill:review", "mcp_server:docs")] },
  unicode: { setup: [...scan, ...create("demo", "skill:r\u00e9sum\u00e9")] },
  two: { setup: [...scan, ...create("demo", "skill:review"), ...create("extra", "command:fix")] },
  dependency: { setup: [...scan, ...create("extra", "command:fix"), ...create("demo", "skill:review", "plugin:extra")] },
  // Applied once, then a resource left the plugin (a stale file to remove).
  stale: {
    setup: [...scan, ...create("demo", "skill:review", "command:fix", "agent:helper"), ["apply", "demo", "--target", "claude-code"], ["plugin", "edit", "demo", "--remove", "command:fix"]],
  },
  // A Claude Code plugin config (`claudeConfig.plugins`).
  claudeConfig: {
    setup: [...scan, ...create("demo", "skill:review", "command:fix")],
    sql: `UPDATE plugins SET claude_config = '{"plugins":[{"id":"tool@market"}]}' WHERE name = 'demo'`,
  },
  // An active environment with a variable.
  environment: {
    setup: [
      ...scan, ...create("demo", "skill:review", "command:fix"),
      ["environment", "create", "dev"], ["environment", "edit", "dev", "--var", "A=1"], ["environment", "use", "dev"],
    ],
  },
  unicodeWarn: { setup: [...scan, ["scan", "../more"], ...create("demo", "skill:joined")] },
  unicodeCritical: { setup: [...scan, ["scan", "../more"], ...create("demo", "skill:hidden")] },
  // Applied once, then a resource joined the plugin (the lock no longer covers every file).
  grown: {
    setup: [...scan, ...create("demo", "skill:review"), ["apply", "demo", "--target", "claude-code"], ["plugin", "edit", "demo", "--add", "command:fix"]],
  },
  // Applied once, then the project's Cursor skills set to always-on rules.
  cursorMode: {
    setup: [...scan, ...create("demo", "skill:review"), ["apply", "demo", "--target", "cursor"]],
    sql: `INSERT INTO project_harnesses (project_id, registered_harnesses, updated_at, cursor_skill_mode) SELECT id, '["cursor"]', '2026-01-01T00:00:00.000Z', 'always-on' FROM projects`,
  },
  // A stale file the user edited.
  staleEdited: {
    setup: [...scan, ...create("demo", "skill:review", "command:fix", "agent:helper"), ["apply", "demo", "--target", "claude-code"], ["plugin", "edit", "demo", "--remove", "command:fix"]],
    add: { "proj/.claude/commands/fix.md": "Edited.\n" },
  },
  // Applied once, then a deployed file was edited.
  edited: {
    setup: [...scan, ...create("demo", "skill:review", "command:fix"), ["apply", "demo", "--target", "claude-code"]],
    add: { "proj/.claude/commands/fix.md": "Edited.\n" },
  },
};

const argvs = [
  ["apply", "demo"],
  ["apply", "demo", "--target", "claude-code"],
  ["apply", "demo", "--target", "cursor", "--format", "json"],
  ["apply", "demo", "--harness", "claude-code,cursor"],
  ["apply", "demo", "--target", "claude-code", "--dry-run"],
  ["apply", "demo", "--target", "claude-code", "--dry-run", "--format", "json"],
  ["apply", "demo", "--target", "claude-code", "--format", "json"],
  ["apply", "demo", "--target", "claude-code", "--on-conflict", "replace"],
  ["apply", "demo", "--target", "claude-code", "--on-conflict", "skip"],
  ["apply", "demo", "--target", "claude-code", "--strict"],
  ["apply", "demo", "--target", "claude-code", "--update"],
  ["apply", "demo", "--target", "claude-code", "--force-remove"],
  ["apply", "demo", "--target", "claude-code", "--force"],
  ["apply", "demo", "--target", "bogus"],
  ["apply", "demo", "--all"],
  ["apply", "demo", "--explain", "--target", "claude-code"],
  ["apply", "demo", "extra", "--target", "claude-code"],
  ["apply", "nope", "--target", "claude-code"],
  ["apply", "demo@1.0.0", "--target", "claude-code"],
  ["apply", "demo@2.0.0", "--target", "claude-code"],
];

// Every argv for a few states; three argvs for every other tree and state (each run carries the
// whole library, so the matrix stays small).
const everyArgv = [["bare", "one"], ["conflict", "one"], ["bare", "stale"], ["bare", "edited"], ["claude", "full"]];
const fewArgvs = [
  ["apply", "demo", "--target", "claude-code"],
  ["apply", "demo", "--target", "cursor", "--format", "json"],
  ["apply", "demo"],
];
// The first trees and states as a matrix; the later ones only in `extra`.
const matrixTrees = ["bare", "claude", "manifest", "conflict"];
const matrixStates = ["one", "full", "mcp", "unicode", "two", "dependency", "stale", "edited"];
const cc = ["apply", "demo", "--target", "claude-code"];
const extra = [
  ["bare", "one", ["apply", "./nope.json", "--target", "claude-code"]],
  ["bare", "one", [...cc, "--all"]],
  ["bare", "one", ["apply", "demo", "--harness", "cursor", "--target", "claude-code"]],
  ["bare", "one", [...cc, "--on-conflict", "prompt"]],
  ["bare", "one", [...cc, "--interactive"]],
  ["bare", "one", [...cc, "--no-interactive"]],
  ["bare", "claudeConfig", cc],
  ["bare", "claudeConfig", ["apply", "demo", "--target", "cursor"]],
  ["bare", "environment", cc],
  ["bare", "environment", [...cc, "--format", "json"]],
  ["bare", "unicodeWarn", cc],
  ["bare", "unicodeWarn", [...cc, "--force"]],
  ["bare", "unicodeWarn", [...cc, "--format", "json"]],
  ["bare", "unicodeCritical", cc],
  ["bare", "unicodeCritical", [...cc, "--force"]],
  ["bare", "grown", cc],
  ["bare", "grown", ["apply", "demo@1.0.0", "--target", "claude-code"]],
  ["bare", "staleEdited", cc],
  ["bare", "staleEdited", [...cc, "--force-remove"]],
  ["bare", "staleEdited", [...cc, "--dry-run"]],
  ["bare", "staleEdited", [...cc, "--dry-run", "--force-remove"]],
  ["bare", "staleEdited", [...cc, "--dry-run", "--format", "json"]],
  ["policyWarn", "one", cc],
  ["policyWarn", "one", [...cc, "--format", "json"]],
  ["policyBlock", "one", cc],
  ["policyOff", "one", cc],
  ["optIn", "one", cc],
  ["optIn", "stale", cc],
  ["optIn", "edited", cc],
  ["optIn", "edited", [...cc, "--update"]],
  ["optIn", "edited", ["apply", "demo", "--target", "cursor"]],
  ["bare", "edited", ["apply", "demo", "--target", "cursor"]],
  ["bare", "cursorMode", ["apply", "demo", "--target", "cursor"]],
  ["placed", "one", ["apply", "demo", "--target", "cursor"]],
  ["bare", "one", ["apply", "demo", "--target", "cursor"]],
  ["emptyEnv", "one", cc],
  ["link", "one", cc],
  ["link", "one", [...cc, "--dry-run"]],
  ["binary", "one", ["apply", "demo", "--target", "opencode"]],
  ["binary", "one", ["apply", "demo", "--target", "opencode", "--format", "json"]],
  ["binary", "one", ["apply", "demo", "--target", "opencode", "--dry-run"]],
];
const cases = [];
for (const tree of matrixTrees) {
  for (const state of matrixStates) {
    const all = everyArgv.some(([t, s]) => t === tree && s === state);
    for (const args of all ? argvs : fewArgvs) cases.push({ tree, state, args });
    if (state === "two") cases.push({ tree, state, args: ["apply", "demo", "extra", "--target", "claude-code"] });
  }
}
for (const [tree, state, args] of extra) cases.push({ tree, state, args });

const BASE = "/tmp/ht-cli-apply-local";
function normHome(text, home) {
  for (const from of [realpathSync(home), home]) text = text.split(from).join("$HOME");
  return text;
}
const normAll = (text, home) => normHome(text, home)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>");
function snapshot(home, norm) {
  const files = {};
  const walk = (dir, rel) => {
    for (const name of readdirSync(dir).sort()) {
      const full = join(dir, name);
      const r = `${rel}${name}`;
      const stat = lstatSync(full);
      if (stat.isSymbolicLink()) files[r] = { $link: readlinkSync(full) };
      else if (stat.isDirectory()) {
        files[`${r}/`] = true;
        walk(full, `${r}/`);
      } else if (/\.db(-wal|-shm|-journal)?$/.test(name)) files[r] = "<db>";
      else {
        const bytes = readFileSync(full);
        files[r] = isUtf8(bytes) ? bytes.toString("utf8") : { $hex: bytes.toString("hex") };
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
  return JSON.parse(norm(JSON.stringify({ files, tables }), home));
}
function writeFiles(home, files = {}) {
  for (const [path, content] of Object.entries(files)) {
    const full = join(home, path);
    if (content === true) mkdirSync(full, { recursive: true });
    else {
      mkdirSync(resolve(full, ".."), { recursive: true });
      if (content.$link) symlinkSync(content.$link, full);
      else writeFileSync(full, content.$hex ? Buffer.from(content.$hex, "hex") : content);
    }
  }
}
async function sandboxed(home, args) {
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
    });
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}

const results = new Array(cases.length);
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { tree, state, args } = cases[i];
    const def = states[state];
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    writeFiles(home, trees[tree]);
    for (const setup of def.setup ?? []) await sandboxed(home, setup);
    if (def.sql && existsSync(join(home, ".harnesstap", "harnesstap.db"))) {
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec(def.sql);
      db.close();
    }
    // Edits only to the files the tree has; `add` files always.
    writeFiles(home, Object.fromEntries(Object.entries(def.post ?? {}).filter(([p]) => p in trees[tree])));
    writeFiles(home, def.add);
    for (const path of def.rm ?? []) rmSync(join(home, path), { recursive: true, force: true });
    const before = snapshot(home, normHome);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args);
    const after = snapshot(home, normAll);
    results[i] = {
      state: `${tree}/${state}`, args, before, stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code,
      after: JSON.stringify(after) === unchanged ? null : after,
    };
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
// Anything past ASCII as a JSON escape (the right-to-left override among them).
const ascii = (text) => text.replace(/[\u007f-\uffff]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`);
writeFileSync(join(here, "fixtures", "apply-local-runs.json"), `${ascii(JSON.stringify(results, null, 1))}\n`);
console.log(`${results.length} apply-local runs`);
