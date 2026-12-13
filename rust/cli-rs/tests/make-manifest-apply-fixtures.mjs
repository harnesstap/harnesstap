// Records `ht apply`, `ht install` and `ht compile` with no selector, driven by a project
// `apm.yml` and its `.apm/` primitives (dist/bin.js, built with HT_RELEASE=1), for
// tests/fixtures.rs (`manifest_apply_runs_match_the_original`), in the format of
// apply-local-runs.json. Each case gets its own HOME: the tree is written, the state's setup argvs
// run from HOME/proj, then the argv. Writes tests/fixtures/manifest-apply-runs.json.
// Record on Linux in Docker as user `node`, with Linux node_modules in a volume (`bun install`
// and `HT_RELEASE=1 bun run build` in the container first, then restore src/generated/scenarios.ts):
//   docker run --rm --user node --network none -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-manifest-apply-fixtures.mjs'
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

// The `.apm/` primitives of the rust/app-cases `w-apply-*` trees, under `at`.
const skill = (n, extra = "") => `---\nname: skill-${n}\ndescription: Demo skill ${n}\n---\n# Skill ${n}\nDo thing ${n} with care.\n${extra}`;
const primitives = (at, extra = "") => ({
  [`${at}.apm/instructions/style.instructions.md`]: '---\ndescription: Style rule\napplyTo: "**/*.ts"\n---\nUse two spaces.\n',
  [`${at}.apm/agents/reviewer.agent.md`]: "---\nname: reviewer\ndescription: Reviews diffs\n---\nYou review diffs.\n",
  [`${at}.apm/skills/skill-1/SKILL.md`]: skill(1, extra),
  [`${at}.apm/skills/skill-2/SKILL.md`]: skill(2, extra),
  [`${at}.apm/skills/skill-3/SKILL.md`]: skill(3, extra),
});
const six = "targets: [claude, cursor, codex, copilot, gemini, opencode]\n";
const manifest = (extra = six) => `name: demo\nversion: "1.0.0"\n${extra}`;
const overlay = (extra) => ({ "proj/apm.yml": manifest(extra), ...primitives("proj/") });
const trees = {
  six: overlay(),
  unicode: { "proj/apm.yml": manifest(), ...primitives("proj/", "Unicode: café ✓ \u{1f680} İstanbul K\n") },
  // No targets (the harness folders decide), one unknown target, one target.
  bare: overlay(""),
  claudeDir: { ...overlay(""), "proj/.claude/settings.json": "{}\n" },
  badTarget: overlay("targets: [claude, nope]\n"),
  cursor: overlay("targets: [cursor]\n"),
  // The user's AGENTS.md where codex and gemini write theirs.
  conflict: { ...overlay(), "proj/AGENTS.md": "# Mine\n" },
  // The manifest in the parent folder.
  parent: { "apm.yml": manifest("targets: [claude]\n"), ...primitives("") },
  // Installables and a default profile (named on a dry run, installed otherwise), an environment
  // (imported unless a dry run), an inline MCP server (not ported).
  profile: overlay("targets: [claude]\ndefault_profile: work\nprofiles:\n  - name: work\n    source: local\n    selector: work\n"),
  environment: overlay("targets: [claude]\nenvironments:\n  dev:\n    values:\n      A: \"1\"\n"),
  mcp: overlay("targets: [claude]\ndependencies:\n  mcp:\n    - name: local-fs\n      registry: false\n      transport: stdio\n      command: npx\n"),
  // MCP servers defined inline (as in the w-apply-* MCP cases, with env and headers), one from
  // the registry (not ported) and a mix.
  mcpSix: overlay(`${six}dependencies:\n  mcp:\n    - name: local-fs\n      registry: false\n      transport: stdio\n      command: npx\n      args: ["-y", "@modelcontextprotocol/server-filesystem", "."]\n`),
  mcpRemote: overlay(`${six}dependencies:\n  mcp:\n    - name: remote-docs\n      registry: false\n      transport: http\n      url: https://mcp.example.invalid/mcp\n`),
  mcpEnv: overlay("targets: [claude, cursor, codex]\ndependencies:\n  mcp:\n    - name: tool\n      registry: false\n      command: tool-mcp\n      args: []\n      env:\n        TOKEN: ${TOOL_TOKEN}\n    - name: api\n      registry: false\n      url: https://api.example.invalid/mcp\n      headers:\n        Authorization: Bearer ${API_KEY}\n"),
  mcpRegistry: overlay("targets: [claude]\ndependencies:\n  mcp:\n    - io.github.example/server\n"),
  mcpMixed: overlay("targets: [claude]\ndependencies:\n  mcp:\n    - name: local\n      registry: false\n      command: npx\n    - io.github.example/server\n"),
  // An org policy that allows only hooks.
  policy: { ...overlay("targets: [claude]\n"), "proj/apm-policy.yml": "name: org\nversion: 1.0.0\nenforcement: block\nmanifest:\n  content_types:\n    allow: [hook]\n" },
};

const replace = ["--on-conflict", "replace"];
const states = {
  fresh: {},
  db: { setup: [["resource", "list"]] },
  // Applied once, then applied again as is, with a primitive edited, or with one removed.
  applied: { setup: [["apply", ...replace]] },
  edited: { setup: [["apply", ...replace]], add: { "proj/.apm/skills/skill-1/SKILL.md": skill(1, "Edited.\n") } },
  removed: { setup: [["apply", ...replace]], rm: ["proj/.apm/skills/skill-3"] },
  // A deployed file the user edited since.
  drifted: { setup: [["apply", ...replace]], add: { "proj/.claude/skills/skill-1/SKILL.md": "Mine.\n" } },
  // A profile plugin already named after the manifest.
  profileNamed: { setup: [["profile", "create", "demo"]] },
};

const argvs = [
  ["apply"], ["apply", "--dry-run"], ["apply", "--format", "json"], ["apply", "--dry-run", "--format", "json"],
  ["apply", ...replace], ["apply", "--all", ...replace], ["apply", "--target", "cursor", ...replace],
  ["apply", "--target", "nope", ...replace], ["apply", "--target", "cursor", "--all"],
  ["apply", "--update", ...replace], ["apply", "--force", ...replace], ["apply", "--on-conflict", "skip"],
  ["apply", "--on-conflict", "cancel"], ["apply", "--strict-plugin-versions", "--ignore-plugin-versions"],
  ["apply", "--explain"], ["apply", "--harness", "claude-code", ...replace],
  ["install", ...replace], ["install", "--dry-run"], ["compile", "-t", "claude,cursor", ...replace],
];
const few = [["apply"], ["apply", "--dry-run"], ["apply", ...replace], ["apply", "--format", "json", ...replace], ["install", "--dry-run"]];
// Every argv on the app-case tree fresh and applied; a few elsewhere.
const cases = [];
for (const tree of Object.keys(trees)) {
  for (const state of Object.keys(states)) {
    const more = tree === "six" || (["cursor", "parent", "mcpSix"].includes(tree) && state === "applied");
    if (state !== "fresh" && state !== "db" && !more) continue;
    const all = (["six", "mcpSix"].includes(tree) && (state === "fresh" || state === "applied")) || (tree === "conflict" && state === "fresh");
    for (const args of all ? argvs : few) cases.push({ tree, state, args });
  }
}

const BASE = "/tmp/ht-cli-manifest-apply";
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
writeFileSync(join(here, "fixtures", "manifest-apply-runs.json"), `${ascii(JSON.stringify(results, null, 1))}\n`);
console.log(`${results.length} manifest apply runs`);
