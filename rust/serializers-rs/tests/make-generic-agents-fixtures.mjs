// Records src/platforms/generic-agents.ts (and src/services/kiro-hooks.ts through it) for
// tests/generic_agents_fixtures.rs: scan, scanGlobal and serialize (project and global)
// for every harness without a dedicated serializer, over random trees the test rebuilds
// at the same HOME (used as both project root and home root).
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-generic-agents-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { GenericAgentsSerializer } from "../../../src/platforms/generic-agents.ts";
import { getAllPlatforms } from "../../../src/platforms/registry.ts";
import { hasDedicatedPlatformSerializer } from "../../../src/services/platform-serializers.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-generic-agents-fixture";
const SHARED = new Set(["zed", "kiro", "droid", "devin", "windsurf"]);
const PREVIOUS = {
  windsurf: { project: [], global: ["~/.codeium/windsurf/mcp_config.json"] },
  devin: { project: [".devin/config.json"], global: ["~/.config/devin/config.json"] },
};

let seed = 0x9e4a11;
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
      const path = `${HOME}/${op[1]}`;
      if (op[0] === "dir") mkdirSync(path, { recursive: true });
      else {
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, op[2]);
      }
      return true;
    } catch {
      return false;
    }
  });
}

const rel = (p) => (p && p.startsWith("~/") ? p.slice(2) : p);
const PLATFORMS = getAllPlatforms().filter((p) => !hasDedicatedPlatformSerializer(p.id));

const RULE_TEXTS = [
  "---\ntrigger: glob\nglobs: \"src/**, test/**\"\ndescription: Globbed\n---\nGlob rule\n",
  "---\ntrigger: always_on\n---\nAlways rule\n",
  "---\ntrigger: model_decision\ndescription: When needed\nglob: \"*.ts\"\n---\nDecision rule\n",
  "---\ntrigger: manual\nglobs: [a, 5, true]\n---\nManual\n",
  "---\ndescription: Paths rule\npaths: [\"src/**\", \"lib/**\"]\n---\n  Paths body  \n",
  "---\ndescription: No paths\n---\nPlain fm\n",
  "---\npaths: notalist\n---\nOdd paths\n",
  "No frontmatter at all\n",
  "---\nname: [bad\n---\nBroken\n",
  "",
  "---\ntrigger: \"\"\npaths: [x]\n---\nEmpty trigger\n",
  "---\ntrigger: 5\n---\nNumber trigger\n",
];
const MCP_DOCS = [
  () => JSON.stringify({ mcpServers: { keep: { command: "k", args: ["a"] }, one: { url: "https://one" } }, theme: "x" }, null, 2),
  () => '{\n  // comment\n  "mcpServers": {\n    "keep": { "command": "k" }, // trailing\n  },\n  "other": true,\n}\n',
  () => JSON.stringify({ context_servers: { zz: { command: "z", env: { A: "1" } } }, assistant: { v: 2 } }),
  () => JSON.stringify({ servers: { s: { type: "sse", url: "https://s" } } }),
  () => "{ not json",
  () => "",
  () => "[]",
  () => JSON.stringify({ mcpServers: { "10": { serverUrl: "https://ten" }, bad: 1 } }),
  () => "model: gpt\nmcp: yes\n",
  () => JSON.stringify({ mcpServers: { one: { command: "old", args: ["--user"], env: { A: "1" }, alwaysAllow: ["r"] }, two: { url: "https://old", headers: { X: "y" }, type: "sse" }, mine: { command: "m" } }, autoApprove: true }, null, 4),
  () => JSON.stringify({ mcpServers: [] }),
  () => JSON.stringify({ mcpServers: { one: "str", two: null } }),
];
const HOOK_DOCS = [
  () => JSON.stringify({ version: "v1", hooks: [{ name: "lint", trigger: "PostToolUse", matcher: "*", action: { type: "command", command: "npm run lint" }, timeout: 30, description: "Lints" }] }),
  () => JSON.stringify({ hooks: [{ trigger: "AgentSpawn", action: { type: "command", command: "echo hi" } }, { trigger: "Nope", action: { type: "command", command: "x" } }, { trigger: "Stop", action: { type: "prompt", command: "p" } }, 5, { trigger: "Stop" }] }),
  () => JSON.stringify({ hooks: "x" }),
  () => "{ bad",
  () => JSON.stringify([1]),
  () => JSON.stringify({ hooks: [{ name: "", trigger: "SessionEnd", action: { type: "command", command: "bye" }, matcher: 7, timeout: "5" }] }),
];
const AGENT_TEXTS = [
  "---\nname: helper\ndescription: Helps\nmodel: sonnet\n---\nYou help.\n",
  "Plain agent body\n",
  "---\nname: [bad\n---\nx\n",
  "",
];

function opsFor(p) {
  const ops = [];
  const groups = [p.projectPaths ?? {}, p.globalPaths ?? {}];
  for (const g of groups) {
    const relp = (x) => (x && (x.startsWith("~/") || !x.startsWith("/")) ? rel(x) : undefined);
    const instr = relp(g.instructions);
    if (instr && chance(0.6)) ops.push(["file", instr, pick(["# Instructions\n", "", "Use tabs.\n"])]);
    const skillDirs = [g.skills, ...(g.pathAlternates?.skills ?? [])].map(relp).filter(Boolean);
    for (const dir of skillDirs) {
      for (let i = 0; i < int(3); i++) {
        const name = pick(["alpha", "beta"]) + i;
        ops.push(["file", `${dir.replace(/\/$/, "")}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: Does ${name}\n---\nBody\n`, "# No fm\n"])]);
      }
    }
    for (const rules of [g.rules, g.legacy_rules].map(relp).filter(Boolean)) {
      if (rules.endsWith("/")) {
        for (let i = 0; i < int(4); i++) ops.push(["file", `${rules}${pick(["r", "s", "t"])}${i}${pick([".md", ".mdc", ".txt"])}`, pick(RULE_TEXTS)]);
      } else if (chance(0.6)) ops.push(["file", rules, pick(["  Single rules file\n", ""])]);
    }
    const agents = relp(g.agents);
    if (agents) for (let i = 0; i < int(3); i++) ops.push(["file", `${agents}${pick(["a", "b"])}${i}${pick([".md", ".toml"])}`, pick(AGENT_TEXTS)]);
    for (const commands of [g.commands, ...(g.pathAlternates?.commands ?? [])].map(relp).filter(Boolean)) {
      const dir = commands.endsWith("/") ? commands : `${commands}/`;
      for (let i = 0; i < int(3); i++) ops.push(["file", `${dir}${pick(["deploy", "review"])}${i}${pick([".md", ".txt"])}`, pick(["Run it.\n", "", "---\ndescription: D\n---\nBody\n"])]);
    }
    const hooks = relp(g.hooks);
    if (hooks) {
      const dir = hooks.endsWith("/") ? hooks : `${hooks}/`;
      for (let i = 0; i < int(3); i++) ops.push(["file", `${dir}${pick(["h", "g"])}${i}${pick([".json", ".txt"])}`, pick(HOOK_DOCS)()]);
      if (chance(0.1)) ops.push(["dir", `${dir}dir.json`]);
    }
  }
  const mcps = [p.projectPaths?.mcp, p.globalPaths?.mcp ?? p.globalPaths?.settings, ...(PREVIOUS[p.id]?.project ?? []), ...(PREVIOUS[p.id]?.global ?? [])].map(rel).filter(Boolean);
  for (const m of mcps) if (chance(0.6)) ops.push(["file", m, pick(MCP_DOCS)()]);
  return ops;
}

function resourcesFor(p, target) {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: `i${i}`, content: pick(["# Do this\n", "Second", ""]), metadata: {} });
  for (let i = 0; i < int(4); i++) {
    add({
      type: "rule",
      name: pick(["style", "tests", "go"]) + i,
      content: pick(["Rule body", "Multi\nline"]),
      description: pick(["", "Describes the rule"]),
      metadata: chance(0.15) ? pick([null, "str", { globs: "src/**" }, { globs: "" }, { globs: "", always_apply: false }, { globs: 5 }, { globs: [null, 3, "a"] }]) : pick([{ globs: [], always_apply: true }, { globs: ["src/**", "*.ts"] }, { globs: [], always_apply: false }, {}, { always_apply: false }]),
    });
  }
  for (let i = 0; i < int(3); i++) {
    add({
      type: "agent",
      name: pick(["helper", "planner"]) + i,
      content: pick(["You help.", "---\nname: x\n---\nLive doc"]),
      description: pick(["", "Agent desc"]),
      metadata: pick([{}, { model: "sonnet", tools: ["Read"] }, { color: "blue" }]),
    });
  }
  const skillNames = [];
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha0", "deploy0", "skill-x"]);
    skillNames.push(name);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill body\n`, "Plain skill\n"]), description: pick(["", "Skill desc"]), source: pick([`.agents/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    add({
      type: "command",
      name: pick(["deploy0", "review", "ship"]),
      content: pick(["Run it.", "---\ndescription: From fm\n---\n\n\nBody", "---\ndescription: 5\n---\nB", "---\ndescription: \"\"\n---\nEmpty fm description", ""]),
      description: pick(["", "Cmd desc"]),
      metadata: {},
    });
  }
  for (let i = 0; i < int(3); i++) {
    add({
      type: "hook",
      name: pick(["lint", "fmt check", "--x--", "日本"]),
      content: "",
      metadata: chance(0.05) ? null : pick([
        { event: "PostToolUse", script: "npm run lint", matcher: "*", timeout: 30 },
        { event: "PreToolUse", script: "x", matcher: "Bash" },
        { event: "PreToolUse", script: "x", matcher: " .* " },
        { event: "Stop", script: "done" },
        { event: "SessionStart", script: "" },
        { event: "Notification", script: "n" },
        { event: "SessionEnd", script: "bye", requires_plugin_root: true },
        { event: "PostToolUse", script: "y", matcher: 5 },
        { event: "Stop", script: "s", timeout: "10" },
      ]),
    });
  }
  const mcpSources = [p.projectPaths?.mcp, p.globalPaths?.mcp ?? p.globalPaths?.settings, ...(PREVIOUS[p.id]?.project ?? []), ...(PREVIOUS[p.id]?.global ?? []), ".mcp.json", ""].filter((x) => x !== undefined);
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { TOKEN: "t" } },
      { transport: "http", url: "https://h/mcp", headers: { Authorization: "Bearer x" } },
      { transport: "http", url: "https://h/sse", http_transport: "sse" },
      { url: "https://u", http_transport: "sse", disabled_tools: ["a"] },
      { transport: "stdio", command: "uvx", disabled_tools: ["b"], enabled_tools: ["c"] },
      { transport: "http", http_transport: "sse", headers: { A: "b" } },
      { transport: "stdio", command: "c", http_transport: "sse" },
      { transport: "stdio" },
      { transport: "http" },
      { transport: "http", url: null, headers: "ab" },
      { transport: "http", url: "https://c", connection_type: "sse", headers: 5 },
      { transport: "stdio", command: null, args: null, env: null },
      { transport: "stdio", args: ["only"], env: {} },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "2", "__proto__", "keep"]), content: "", source: pick(mcpSources), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([[p.id], ["claude-code"], []]);
    if (chance(0.05)) r.source = `~/.claude.json#local:/proj`;
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}

const scenarios = [];
const nextRand = chainRand(0x3c4a1);
for (let i = 0; i < 640; i++) {
  const p = PLATFORMS[i % PLATFORMS.length];
  const tree = buildTree(opsFor(p));
  const s = new GenericAgentsSerializer(p.id);
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const target of ["project", "global"]) {
    const rs = resourcesFor(p, target);
    const options = { target, projectRoot: HOME, ...(chance(0.2) ? { mergeLiveSkillMarkdown: false } : {}) };
    const warnings = [];
    const call = { fn: "serialize", args: [rs, HOME, options], ...(await capture(() => s.serialize(rs, HOME, { ...options, surfaceWarnings: warnings }))) };
    if (warnings.length) call.warnings = warnings;
    calls.push(call);
    if (call.result) {
      const next = chainedCall(tree, call.result, rs, options, nextRand);
      if (next) pendingChains.push({ target, ...next });
    }
  }
  scenarios.push({ name: `${p.id}-${i}`, platform: p.id, tree, calls });
  for (const [n, next] of pendingChains.entries()) {
    const chainTree = buildTree(next.ops);
    const warnings = [];
    const call = { fn: "serialize", args: [next.resources, HOME, next.options], ...(await capture(() => s.serialize(next.resources, HOME, { ...next.options, surfaceWarnings: warnings }))) };
    if (warnings.length) call.warnings = warnings;
    scenarios.push({ name: `${p.id}-${i}-chain-${next.target}-${n}`, platform: p.id, tree: chainTree, calls: [call] });
  }
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/generic-agents.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(PLATFORMS.length, "platforms", scenarios.length, total, stats);
