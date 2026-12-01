// Records src/platforms/claude-code.ts for tests/claude_code_fixtures.rs: scan, scanGlobal and
// serialize (project and global) over random trees the test rebuilds at the same HOME
// (project root and home root). Each serialize collects `surfaceWarnings` (a live config
// that does not parse is left alone with a warning), recorded as `warnings`.
// A serialize whose first host plugin pin comes before any plugin with a non-string
// `origin_ref` is marked `held` (the #703 question) unless the same call without the plugins
// fails too: the port refuses it.
// Each serialize that writes a shared config is followed by a chained one over its output
// (chain-serialize.mjs), with the record it returned.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-claude-code-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { ClaudeCodeSerializer } from "../../../src/platforms/claude-code.ts";
import { isHostPluginPinResource } from "../../../src/services/host-plugin-serialize.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-claude-code-fixture";
const MCP = ".mcp.json";
const SETTINGS = ".claude/settings.json";
const USER_JSON = ".claude.json";
// `scan` reads `~/.claude.json` through `resolveHomeRoot()`: HOME is the fixture home.
process.env.HOME = HOME;

let seed = 0xc1a0de;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

async function capture(fn) {
  try {
    const result = await fn();
    return { result: result === undefined ? null : JSON.parse(JSON.stringify(result)) };
  } catch (error) {
    return { error: `${error.name}: ${error.message}` };
  }
}

function buildTree(ops) {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  return ops.filter((op) => {
    try {
      if (op[0] === "dir") {
        mkdirSync(`${HOME}/${op[1]}`, { recursive: true });
        return true;
      }
      mkdirSync(dirname(`${HOME}/${op[1]}`), { recursive: true });
      writeFileSync(`${HOME}/${op[1]}`, op[2]);
      return true;
    } catch {
      return false;
    }
  });
}

const MCP_DOCS = [
  () => JSON.stringify({ mcpServers: { mine: { command: "m", args: ["--x"] }, one: { command: "old", args: ["-y", "pkg"], env: { A: "1" } } }, other: true }, null, 2),
  () => '{\n  "mcpServers": { "two": { "type": "http", "url": "https://old", "headers": { "A": "b" } }, "keep": { "command": "k", "cwd": "/w" } }\n}\n',
  () => JSON.stringify({ mcpServers: "x" }),
  () => "{ bad",
  () => "",
];
const userJsonDoc = () => pick([
  () => JSON.stringify({ numStartups: 3, mcpServers: { user1: { command: "u" }, one: { command: "old", args: ["-y", "pkg"] } }, projects: { [HOME]: { mcpServers: { one: { command: "local1" }, l2: { type: "http", url: "https://l" } }, allowedTools: [] }, [`${HOME}/`]: { mcpServers: { one: { command: "dup" } } }, "/elsewhere/p": { mcpServers: { e: { command: "e" } } }, [`${HOME}/sub/..`]: { mcpServers: { "one@local": { command: "x" } } }, "/bad": 5 } }, null, 2),
  () => JSON.stringify({ projects: [1] }),
  () => JSON.stringify({ mcpServers: { one: { command: "u1" }, "one@local": { command: "u2" }, "one@local2": { command: "u3" } }, projects: { [HOME]: { mcpServers: { one: { command: "l1" }, two: { command: "l2" } } } } }),
  () => JSON.stringify({ projects: { [HOME]: { mcpServers: "x" } }, oauthAccount: { a: 1 } }),
  () => '{\n  // comment\n  "mcpServers": {}\n}\n',
  () => "{ bad",
])();
const SETTINGS_DOCS = [
  () => JSON.stringify({ permissions: { allow: ["Bash(ls)", "Read"], deny: ["Write"], defaultMode: "plan" }, env: { MINE: "m", N: 2 }, model: "sonnet", hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "mine.sh" }] }], Stop: [{ hooks: [{ type: "command", command: "done" }] }] }, enabledPlugins: { "x@m": false } }, null, 2),
  () => JSON.stringify({ permissions: { ask: "ab" }, env: "xy", model: "  " }),
  () => JSON.stringify({ permissions: { allow: { a: 1 } }, env: { K: "v" } }),
  () => JSON.stringify({ permissions: { deny: 5 } }),
  () => JSON.stringify({ permissions: { allow: [null, 3, ["a"], { b: 1 }] }, env: [1, 2], model: 7 }),
  () => JSON.stringify({ permissions: null, env: null }),
  () => "null",
  () => "5",
  () => '{\n  // user settings\n  "permissions": { "allow": ["Mine(*)"] },\n  "theme": "dark"\n}\n',
  () => "{ bad",
  () => "",
];
const RULE_DOCS = [
  "---\npaths:\n  - src/**\n  - 5\n---\nScoped\n",
  "---\npaths: []\n---\nEmpty list\n",
  "---\npaths: src/**\n---\nString paths\n",
  "---\npaths: \"\"\n---\nEmpty string paths\n",
  "---\npaths: 0\n---\nZero paths\n",
  "---\npaths: 3\n---\nNumber paths\n",
  "---\npaths: true\n---\nTrue paths\n",
  "---\npaths: false\n---\nFalse paths\n",
  "---\npaths: { length: 0 }\n---\nObject paths\n",
  "---\npaths: { length: 2 }\n---\nObject paths 2\n",
  "---\npaths: 2024-01-02\n---\nDate paths\n",
  "---\npaths: !!binary aGk=\n---\nBinary paths\n",
  "---\npaths: .nan\n---\nNaN paths\n",
  "---\ndescription: d\n---\nNo paths\n",
  "No frontmatter\n",
  "---\nbad: [\n---\nx\n",
  "",
];
const AGENT_TEXTS = ["---\nname: helper\ndescription: Helps\nmodel: sonnet\ntools: Read, Grep\n---\nYou help.\n", "Plain agent body\n", "---\nname: [bad\n---\nx\n", ""];
const NAMES = ["alpha", "beta"];

function pluginOps(ops) {
  const plugins = {};
  for (let i = 0; i < int(3); i++) {
    const name = pick(NAMES);
    const market = pick(["m", "team"]);
    const dir = `${HOME}/.claude/plugins/cache/${market}/${name}/1.0.0`;
    plugins[`${name}@${market}`] = [{ scope: "user", installPath: dir, version: "1.0.0" }];
    ops.push(["file", `.claude/plugins/cache/${market}/${name}/1.0.0/.claude-plugin/plugin.json`, JSON.stringify({ name, version: "1.0.0" })]);
  }
  ops.push(["file", ".claude/plugins/installed_plugins.json", chance(0.1) ? "{ bad" : JSON.stringify({ version: 2, plugins })]);
}

function treeOps() {
  const ops = [];
  for (const c of ["CLAUDE.md", ".claude/CLAUDE.md"]) if (chance(0.4)) ops.push(["file", c, pick(["# Instructions\n", "", "Use tabs.\n"])]);
  for (let i = 0; i < int(4); i++) ops.push(["file", `.claude/rules/${pick(["style", "tests", "docs"])}${i}${pick([".md", ".md", ".mdc", ".MD"])}`, pick(RULE_DOCS)]);
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "beta", "gamma"]);
    ops.push(["file", `.claude/skills/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: Skill ${name}\n---\nBody\n`, "# No fm\n"])]);
  }
  for (let i = 0; i < int(3); i++) ops.push(["file", `.claude/agents/${pick(["a", "b"])}${i}${pick([".md", ".txt"])}`, pick(AGENT_TEXTS)]);
  for (let i = 0; i < int(3); i++) ops.push(["file", `.claude/commands/${pick(["deploy", "review"])}${i}${pick([".md", ".txt"])}`, pick(["Run it.\n", "", "---\ndescription: D\n---\nBody\n"])]);
  if (chance(0.5)) ops.push(["file", MCP, pick(MCP_DOCS)()]);
  if (chance(0.5)) ops.push(["file", USER_JSON, userJsonDoc()]);
  if (chance(0.6)) ops.push(["file", SETTINGS, pick(SETTINGS_DOCS)()]);
  if (chance(0.04)) ops.push(["dir", SETTINGS]);
  if (chance(0.4)) pluginOps(ops);
  return ops;
}

function resources(target) {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: `i${i}`, content: pick(["# Do this\n", "Second", ""]), source: pick(["", "CLAUDE.md", "AGENTS.md", ".claude/CLAUDE.md", "~/.claude/CLAUDE.md"]), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    const metadata = chance(0.04) ? pick([null, "str", {}]) : chance(0.06) ? pick([{ globs: null }, { globs: { length: 1 } }]) : pick([
      { globs: [], always_apply: true },
      { globs: ["src/**", "*.ts"], always_apply: false },
      { globs: "src/**" },
      { globs: "" },
      { globs: { length: 0 } },
      { globs: 5 },
    ]);
    add({ type: "rule", name: pick(["style", "tests", ""]), content: pick(["Use tabs.", ""]), metadata });
  }
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), description: pick(["", "Skill desc"]), source: pick([`.claude/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) add({ type: "agent", name: pick(["helper", "planner"]) + i, content: pick(["You help.", "---\nname: x\n---\nLive doc"]), description: pick(["", "Agent desc"]), metadata: pick([{}, { model: "sonnet", tools: ["Read"] }, { color: "blue" }]) });
  for (let i = 0; i < int(3); i++) add({ type: "command", name: pick(["deploy0", "review", "ship"]), content: pick(["Run it.", "", "---\ndescription: D\n---\nB"]), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    add({ type: "hook", name: pick(["lint", "fmt check"]), content: "", metadata: chance(0.04) ? null : pick([
      { event: "PostToolUse", script: "npm run lint", matcher: "*", timeout: 30 },
      { event: "PreToolUse", script: "x", matcher: "Bash" },
      { event: "Stop", script: "done" },
      { event: "SessionStart", script: "" },
      { event: "SessionEnd", script: "${CLAUDE_PLUGIN_ROOT}/bye.sh" },
    ]) });
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx", cwd: "/w", args: 5 },
      { transport: "stdio", command: "", args: [], env: {}, cwd: "" },
      { transport: "http", url: "https://h", headers: { A: "b" }, env: { E: "e" } },
      { transport: "http", url: "", headers: {} },
      { transport: "http", url: "https://a", headers: "ab" },
      { url: "https://u", command: "c" },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "mine", "__proto__"]), content: "", source: pick([MCP, "~/.claude.json", "", `~/.claude.json#local:${HOME}`]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["claude-code"], ["cursor"]]);
    add(r);
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.04) ? pick([null, { action: "other", pattern: "x" }, { action: 5 }, {}]) : { action: pick(["allow", "deny", "ask"]), pattern: pick(["Bash(ls)", "Read", "Edit(src/**)", "Mine(*)", undefined]) };
    add({ type: "permission", name: `p${i}`, content: "", metadata });
  }
  for (let i = 0; i < int(3); i++) {
    const metadata = chance(0.04) ? null : pick([{ key: "PATH", value: "/usr/bin" }, { key: "MINE", value: "x" }, { key: "N", value: 2 }, { value: "nokey" }, { key: 7, value: "seven" }, { key: "__proto__", value: "p" }, { key: "U" }]);
    add({ type: "env_var", name: `e${i}`, content: "", metadata });
  }
  for (let i = 0; i < int(2); i++) add({ type: "model_config", name: "default", content: "", metadata: chance(0.1) ? null : pick([{ model: "sonnet" }, { model: "" }, {}]) });
  for (let i = 0; i < (chance(0.2) ? int(3) + 1 : 0); i++) {
    const metadata = chance(0.1) ? pick([null, "str"]) : pick([{ source_kind: "marketplace", marketplace_name: "m", resolved_version: "1.0.0" }, { source_kind: "local" }, { source_kind: "catalog" }, {}]);
    const r = { type: "plugin", name: pick(NAMES), content: "", metadata };
    const origin = pick([undefined, null, "alpha@m", "noat", 5, ["@"]]);
    if (origin !== undefined) r.origin_ref = origin;
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}

const HELD = "Held: claude-code would copy host plugin trees into ~/.claude/plugins and register them; held for a decision";
function pinComesFirst(rs) {
  for (const r of rs) {
    if (r.type !== "plugin") continue;
    try {
      if (isHostPluginPinResource(r)) return true;
    } catch {
      return false;
    }
  }
  return false;
}

async function serializeCall(s, rs, options) {
  const warnings = [];
  const call = { fn: "serialize", args: [rs, HOME, options], ...(await capture(() => s.serialize(rs, HOME, { ...options, surfaceWarnings: warnings }))) };
  if (warnings.length) call.warnings = warnings;
  if (pinComesFirst(rs)) {
    const without = rs.filter((r) => r.type !== "plugin");
    const plainWarnings = [];
    const plain = await capture(() => s.serialize(without, HOME, { ...options, surfaceWarnings: plainWarnings }));
    if (!plain.error) {
      // The warnings pushed before the host plugin trees, as the port pushes them.
      call.held = HELD;
      delete call.warnings;
      if (plainWarnings.length) call.warnings = plainWarnings;
    }
  }
  return call;
}

const scenarios = [];
const nextRand = chainRand(0xc1a0c);
for (let i = 0; i < 500; i++) {
  const tree = buildTree(treeOps());
  const s = new ClaudeCodeSerializer();
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const target of ["project", "global"]) {
    const rs = resources(target);
    // `serialize` overrides `options.projectRoot` with its own argument.
    const options = { target, ...pick([{ projectRoot: HOME }, {}, { projectRoot: "/tmp/ht-claude-code-elsewhere" }]) };
    const call = await serializeCall(s, rs, options);
    calls.push(call);
    if (call.result && !call.held) {
      const next = chainedCall(tree, call.result, rs, options, nextRand);
      if (next) pendingChains.push({ target, ...next });
    }
  }
  scenarios.push({ name: `tree-${i}`, tree, calls });
  for (const [n, next] of pendingChains.entries()) {
    const chainTree = buildTree(next.ops);
    const call = await serializeCall(s, next.resources, next.options);
    scenarios.push({ name: `tree-${i}-chain-${next.target}-${n}`, tree: chainTree, calls: [call] });
  }
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/claude-code.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.held ? "HELD" : c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
