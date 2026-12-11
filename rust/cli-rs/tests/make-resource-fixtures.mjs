// Records `resource show`, `resource delete`, `resource scope` and `resource sync` (dist/bin.js,
// built with HT_RELEASE=1) for tests/fixtures.rs (`resource_runs_match_the_original`), in the
// format of harness-runs.json: each case gets its own HOME under a fixed folder, writes the
// state's files (`$HOME` in a value is the HOME's real path), makes the database with an argv
// the original rejects and runs the state's `sql` on it, then runs the argv from HOME/proj. It
// records the files under HOME and every database row before the argv (paths as $HOME) and
// after it, with stdout and stderr (ULIDs as <id>, times as <ts>). A symbolic link is recorded
// as `{ $link: target }`. Writes
// tests/fixtures/resource-runs.json.
// Record on Linux, as a user who is not root (readdirSync sorts as libuv does, and CI's file
// system is case-sensitive), through rust/run-sandboxed.sh:
//   node rust/cli-rs/tests/make-resource-fixtures.mjs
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
const BASE = "/tmp/ht-cli-resource";

const sqlText = (s) => (s === null ? "NULL" : `'${s.replaceAll("'", "''")}'`);
let n = 0;
const id = () => `01J00000000000000000RES${String(n++).padStart(3, "0")}`;
const res = (type, name, o = {}) => {
  const rid = o.id ?? id();
  const metadata = o.metadata === null ? "null" : JSON.stringify(o.metadata ?? {});
  return `INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, content_hash, created_at, updated_at) VALUES ('${rid}', '${type}', ${sqlText(name)}, ${sqlText(o.description ?? "")}, ${sqlText(o.content ?? "")}, ${sqlText(metadata)}, ${sqlText(o.source ?? "manual")}, ${sqlText(o.namespace ?? "")}, '${o.kind ?? "manual"}', ${sqlText(o.ref ?? "")}, ${sqlText(o.hash ?? "")}, '2024-01-01T00:00:00.000Z', '${o.at ?? "2024-05-01T10:00:00.000Z"}');`;
};
const plugin = (pid, name) => `INSERT INTO plugins (id, name, tags, created_at, updated_at) VALUES ('${pid}', '${name}', '["profile"]', '2024-01-01T00:00:00.000Z', '2024-01-01T00:00:00.000Z');`;
const attach = (pid, rid, order, scope) => `INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES ('${pid}', '${rid}', ${order}, ${sqlText(scope ?? "all")});`;

const skill = (name) => `---\nname: ${name}\ndescription: Skill ${name}\n---\nUse ${name}.\n`;
const lines = (count) => Array.from({ length: count }, (_, i) => `line ${i + 1}`).join("\n");

const LINT = "01J0000000000000000000LINT";
const DEPLOY = "01J00000000000000000DEPLOY";
const GHOST = "01J000000000000000000GHOST";
const MANY = "01J0000000000000000000MANY";
const library = [
  res("skill", "lint", { id: LINT, content: "Use lint.\n", description: "Lints\nthe code" }),
  res("skill", "deploy", {
    id: DEPLOY, namespace: "acme", description: "Deploys", content: `${lines(20)}\n`, kind: "local_snapshot",
    ref: "$HOME/proj", source: ".claude/skills/deploy/SKILL.md", hash: "sha256:abc",
  }),
  res("skill", "live-skill", { metadata: { content_status: "live" }, source: "$HOME/proj/.claude/skills/live/SKILL.md", kind: "local_snapshot", ref: "$HOME/proj" }),
  res("rule", "style", { source: "$HOME/proj/docs/style.md" }),
  res("agent", "ghost", { id: GHOST, source: "$HOME/missing.md" }),
  res("instruction", "claude-instructions", { source: "CLAUDE.md", ref: "$HOME/proj", kind: "local_snapshot", content: "Be brief.\n" }),
  res("hook", "guard", { metadata: { event: "PreToolUse", script: "node x.js" }, content: "node x.js" }),
  res("mcp_server", "github", { namespace: "acme-plugin", kind: "marketplace_link", ref: "acme-plugin@market", content: "{}" }),
  res("skill", "dup", { content: "a" }),
  res("rule", "dup", { content: "b" }),
  res("plugin", "toolkit", { namespace: "market-a", kind: "marketplace_link", ref: "toolkit@market-a" }),
  res("skill", "nullmeta", { metadata: null, content: "x" }),
  res("skill", "baddate", { content: "x", at: "2024-01-01 00:00:00" }),
  res("skill", "caf\u00e9", { content: "\u00e9t\u00e9 \u{1f680}\n", description: "\u2713 done" }),
  res("env_var", "api-url", { content: "https://example.test", ref: " https://example.test/repo.git " }),
  res("skill", "escape", { source: "$HOME/proj/.claude/skills/escape/SKILL.md" }),
  res("skill", "hub", { source: "$HOME/.agents/skills/hub" }),
  res("skill", "bare", { source: "skills/bare/SKILL.md" }),
  res("skill", "spaced", { content: "   \n\t", source: "$HOME/proj/notes.md", at: "2099-01-01T00:00:00.000Z" }),
  // Candidate paths: which are tried under the roots, which only as written.
  res("skill", "manualonly", { source: "manual" }),
  res("skill", "spacedmanual", { source: " manual " }),
  res("skill", "comp", { source: "composition:pkg/SKILL.md", content: "x" }),
  res("skill", "atsrc", { source: "pin@market" }),
  res("skill", "solo", { source: "solo.md" }),
  res("rule", "elsewhere", { source: "rules/x.md", ref: "$HOME/other", kind: "local_snapshot" }),
  res("rule", "atref", { source: "inside.md", ref: "foo@bar" }),
  res("rule", "byorigin", { ref: "$HOME/proj/docs/style.md" }),
  res("rule", "tilde", { source: "~/tilde.md" }),
  res("rule", "homefile", { source: "~/home.md" }),
  plugin("01J000000000000000000PLUGA", "work"),
  plugin("01J000000000000000000PLUGB", "team"),
  attach("01J000000000000000000PLUGA", LINT, 0),
  attach("01J000000000000000000PLUGA", DEPLOY, 1, '["codex"]'),
  attach("01J000000000000000000PLUGB", DEPLOY, 0, '["cursor"]'),
  res("skill", "many", { id: MANY, content: "x" }),
  attach("01J000000000000000000PLUGA", MANY, 2, '["gemini-cli","codex","cursor"]'),
].join("\n");

const files = {
  "proj/.claude/skills/deploy/SKILL.md": skill("deploy"),
  "proj/.claude/skills/deploy/scripts/run.sh": "#!/bin/sh\n",
  "proj/.claude/skills/deploy/README.md": "Read me.\n",
  "proj/.claude/skills/deploy/node_modules/x/index.js": "x\n",
  "proj/.claude/skills/live/SKILL.md": `${skill("live")}${lines(18)}\n`,
  "proj/docs/style.md": "Use tabs.\n",
  "proj/CLAUDE.md": "Be brief on disk.\n",
  "proj/.claude/skills/escape/SKILL.md": skill("escape"),
  "outside/secret.md": "secret\n",
  ".agents/skills/hub/SKILL.md": skill("hub"),
  ".agents/skills/hub/Extra.md": "extra\n",
  ".agents/skills/hub/b.md": "b\n",
  ".agents/skills/bare/SKILL.md": skill("bare"),
  "proj/notes.md": "On disk notes.\n",
  "proj/manual": "project manual\n",
  ".agents/manual": "hub manual\n",
  ".agents/composition:pkg/SKILL.md": skill("comp"),
  ".agents/composition:pkg/extra.md": "extra\n",
  ".agents/pin@market": "pinned\n",
  ".agents/solo.md": "solo\n",
  "other/rules/x.md": "elsewhere\n",
  "proj/foo@bar/inside.md": "inside\n",
  ".agents/~/tilde.md": "tilde\n",
  "home.md": "home\n",
};
const links = { "proj/.claude/skills/escape/leak.md": "outside/secret.md" };

const states = {
  nodb: {},
  empty: { sql: "" },
  lib: { sql: library, files, links },
};
const show = [
  ["resource", "show", "lint"], ["resource", "show", "lint", "--format", "json"], ["resource", "show", "deploy"],
  ["resource", "show", "deploy@acme", "--all-fields"], ["resource", "show", "deploy", "--full"],
  ["resource", "show", "live-skill"], ["resource", "show", "live-skill", "--full"], ["resource", "show", "style"],
  ["resource", "show", "ghost"], ["resource", "show", "claude-instructions"], ["resource", "show", "guard", "--all-fields"],
  ["resource", "show", "github", "--all-fields"], ["resource", "show", "dup"], ["resource", "show", "dup", "--show-id"],
  ["resource", "show", "dup", "--format", "json"], ["resource", "show", "toolkit"], ["resource", "show", "toolkit", "--format", "json"],
  ["resource", "show", "nullmeta"], ["resource", "show", "baddate"], ["resource", "show", "caf\u00e9"], ["resource", "show", "api-url"],
  ["resource", "show", "escape"], ["resource", "show", "hub"], ["resource", "show", "bare"],
  ["resource", "show", "spaced"], ["resource", "show", "skill:lint"], ["resource", "show", "rule:lint"], ["resource", "show", LINT],
  ["resource", "show", "nope"], ["resource", "show", "nope", "--format", "json"], ["resource", "show", "Quote\"d"],
  ["resource", "show"], ["resource", "show", ""], ["resource", "show", "--format", "xml"], ["resource", "show", "lint", "--interactive"],
  ["r", "show", "style", "--format=json"], ["resource", "show", "plugin_pin:toolkit@market-a", "--format", "json"],
  ["resource", "show", "plugin_pin:nope"], ...["manualonly", "spacedmanual", "comp", "atsrc", "solo", "elsewhere", "atref", "byorigin", "tilde", "homefile"].map((name) => ["resource", "show", name]),
];
const del = [
  ["resource", "delete", "lint"], ["resource", "delete", "nope"], ["resource", "delete", "dup"], ["resource", "delete"],
  ["resource", "delete", ""], ["resource", "delete", "--format", "json"], ["resource", "delete", "--format", "xml"],
  ["resource", "delete", "ghost", "--format", "json"], ["resource", "delete", "skill:deploy@acme"], ["resource", "delete", "toolkit"],
  ["resource", "delete", "-s", "x"], ["resource", "delete", "plugin_pin:toolkit@market-a"],
];
const scope = [
  ["resource", "scope", "deploy", "--add", "claude-code,codex"], ["resource", "scope", "lint", "--add", "codex"],
  ["resource", "scope", "deploy", "--add", "nope,codex"], ["resource", "scope", "deploy", "--add", " , "],
  ["resource", "scope", "ghost", "--add", "codex"], ["resource", "scope", "nope", "--add", "codex"],
  ["resource", "scope", "dup", "--add", "codex"], ["resource", "scope", "deploy", "--add", "codex, cursor,gemini-cli,claude-code,codex", "--format", "json"],
  ["resource", "scope", "deploy", "--add", "codex", "--format", "xml"], ["resource", "scope", "deploy", "--add", "gemini-cli", "--format", "json"],
  ["resource", "scope", "deploy", "--add", "cursor"], ["resource", "scope", "many", "--add", "claude-code"],
  ["resource", "scope", "many", "--add", "codex"], ["resource", "scope", "plugin_pin:toolkit@market-a", "--add", "codex", "--format", "json"], ["resource", "scope", "deploy", "--add", "codex,claude-code", "--format", "json"],
];
const argvs = {
  nodb: [["resource", "show", "x"], ["resource", "show", "--format", "xml"], ["resource", "show"], ["resource", "delete", "x"], ["resource", "delete"], ["resource", "scope", "x", "--add", "codex"]],
  empty: [["resource", "show"], ["resource", "show", "x"], ["resource", "show", "x", "--format", "json"], ["resource", "delete", "x"], ["resource", "scope", "x", "--add", "codex"]],
  lib: [...show, ...del, ...scope, ["resource", "sync", "--dry-run"]],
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
async function sandboxed(home, args, env = {}) {
  // env takes its -u options before any assignment.
  const entries = Object.entries(env);
  const assign = [...entries.filter(([, v]) => v === null).flatMap(([k]) => ["-u", k]),
    ...entries.filter(([, v]) => v !== null).map(([k, v]) => `${k}=${v}`)];
  try {
    const { stdout, stderr } = await run("bash", [sandbox, "env", ...assign, "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
    });
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}

const cases = [];
for (const [state, list] of Object.entries(argvs)) for (const args of list) cases.push({ state, args });

// `--colored-only` (tests/fixtures/resource-show-colored-runs.json): the `resource show` runs
// above under the color settings chalk and the `preAction` hook read (stdout is no terminal),
// in the format of plugin-runs.json (each state's files and rows once, `after` only when the
// run changed them).
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-resource-fixtures.mjs --colored-only'
// `--colored-writes-only` (tests/fixtures/resource-write-colored-runs.json): the same for the
// `delete` and `scope` runs.
const coloredWrites = process.argv.includes("--colored-writes-only");
const coloredOnly = coloredWrites || process.argv.includes("--colored-only");
const befores = {};
if (coloredOnly) {
  const on = (level) => ({ NO_COLOR: null, FORCE_COLOR: level });
  const settings = [
    [on("1")], [on("2")], [on("3")], [on("3"), ["--no-color"]], [on("2"), [], ["--no-color"]],
    [{ NO_COLOR: "1", FORCE_COLOR: "3" }], [on(null), ["--color"]], [on(null), [], ["--color"]],
  ];
  const kept = coloredWrites ? ["delete", "scope"] : ["show"];
  const plain = cases.splice(0, cases.length).filter((c) => kept.includes(c.args[1]));
  for (const { state, args } of plain) {
    for (const [env, before = [], after = []] of settings) cases.push({ state, args: [...before, ...args, ...after], env });
  }
}
const results = new Array(cases.length);
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { state, args, env } = cases[i];
    const def = states[state];
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    const real = realpathSync(home);
    for (const [path, content] of Object.entries(def.files ?? {})) {
      const full = join(home, path);
      mkdirSync(resolve(full, ".."), { recursive: true });
      writeFileSync(full, content);
    }
    for (const [path, target] of Object.entries(def.links ?? {})) symlinkSync(join(real, target), join(home, path));
    if (def.sql !== undefined) {
      await sandboxed(home, ["zzz-setup"]);
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec(def.sql.replaceAll("$HOME", real));
      db.close();
    }
    const before = snapshot(home, normHome);
    const unchanged = JSON.stringify(snapshot(home, normAll));
    const out = await sandboxed(home, args, env);
    const after = snapshot(home, normAll);
    if (coloredOnly) {
      befores[state] ??= before;
      results[i] = { state, args, env, stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code };
      if (JSON.stringify(after) !== unchanged) results[i].after = after;
    } else {
      results[i] = { state, args, before, stdout: normAll(out.stdout, home), stderr: normAll(out.stderr, home), code: out.code, after };
    }
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
if (coloredOnly) {
  if (!results.some((r) => r.stdout.includes("\x1b["))) throw new Error("no colored output recorded");
  const file = coloredWrites ? "resource-write-colored-runs.json" : "resource-show-colored-runs.json";
  writeFileSync(join(here, "fixtures", file), `${JSON.stringify({ states: befores, runs: results }, null, 1)}\n`);
  console.log(`${results.length} runs in ${file}`);
} else {
  writeFileSync(join(here, "fixtures", "resource-runs.json"), `${JSON.stringify(results, null, 1)}\n`);
  console.log(`${results.length} resource runs`);
}
