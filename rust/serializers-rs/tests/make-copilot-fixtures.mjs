// Records src/platforms/copilot.ts (and src/plugins/copilot-installed.ts through scanGlobal,
// plus getInstalledCopilotPluginInstallPath) for tests/copilot_fixtures.rs: scan, scanGlobal
// and serialize (project and global) for github-copilot and copilot-cli over random trees the
// test rebuilds at the same HOME (project root and home root). A serialize whose home
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-copilot-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { CopilotSerializer } from "../../../src/platforms/copilot.ts";
import { getInstalledCopilotPluginInstallPath, loadInstalledCopilotPlugins } from "../../../src/plugins/copilot-installed.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-copilot-fixture";

let seed = 0xc0911a;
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
      mkdirSync(dirname(path), { recursive: true });
      if (op[0] === "dir") mkdirSync(path, { recursive: true });
      else if (op[0] === "link") symlinkSync(op[2], path);
      else writeFileSync(path, op[2]);
      return true;
    } catch {
      return false;
    }
  });
}

const RULES = [
  "---\napplyTo: \"src/**, test/**\"\ndescription: Scoped\n---\n  Scoped rule  \n",
  "---\napplyTo: \"**\"\n---\nEvery file\n",
  "---\napplyTo: [\"a/**\", 5, \" \", \"b\"]\n---\nList\n",
  "---\napplyTo: [\"**\", \"**\"]\ndescription: 7\n---\nAll stars\n",
  "---\ndescription: No applyTo\n---\nBody\n",
  "No frontmatter\n",
  "---\nname: [bad\n---\nBroken\n",
  "",
];
const MCP_DOCS = [
  () => JSON.stringify({ mcpServers: { keep: { command: "k", args: ["a"] }, one: { url: "https://one" } }, theme: "x" }, null, 2),
  () => '{\n  // comment\n  "servers": {\n    "keep": { "command": "k" },\n  },\n}\n',
  () => JSON.stringify({ servers: { gh: { type: "http", url: "https://gh" }, one: { command: "dup" } } }),
  () => "{ not json",
  () => "",
  () => "[]",
  () => JSON.stringify({ mcpServers: { "10": { url: "https://ten" }, bad: 1 } }),
  () => JSON.stringify({ mcpServers: { one: { type: "local", command: "old", args: ["--user"], env: { A: "1" }, tools: ["x"], cwd: "/u" }, two: { type: "http", url: "https://old", headers: { X: "y" } }, mine: { command: "m" } }, theme: "y" }, null, 4),
  () => JSON.stringify({ mcpServers: { one: "str", two: null } }),
];
const MANIFESTS = [
  (n) => JSON.stringify({ name: n, version: " 1.2.0 ", description: " A plugin ", repository: "https://r", homepage: "https://h" }),
  (n) => JSON.stringify({ name: n }),
  (n) => JSON.stringify({ name: n, version: "   " }),
  (n) => JSON.stringify({ name: n, version: 3 }),
  (n) => JSON.stringify({ name: n, description: 5 }),
  () => JSON.stringify({ version: "1" }),
  () => "{ bad",
];

function treeOps() {
  const ops = [];
  for (const instr of [".github/copilot-instructions.md", "AGENTS.md"]) if (chance(0.5)) ops.push(["file", instr, pick(["# Instructions\n", ""])]);
  for (const root of [".agents/skills", ".copilot/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta"]) + i;
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: D\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  for (let i = 0; i < int(3); i++) ops.push(["file", `.github/agents/${pick(["a", "b"])}${i}${pick([".md", ".txt"])}`, pick(["---\nname: helper\ndescription: Helps\n---\nYou help.\n", "Plain agent\n", ""])]);
  for (let i = 0; i < int(4); i++) ops.push(["file", `.github/instructions/${pick(["style", "tests"])}${i}${pick([".instructions.md", ".md"])}`, pick(RULES)]);
  for (const m of [".mcp.json", ".github/mcp.json", ".copilot/mcp-config.json"]) if (chance(0.45)) ops.push(["file", m, pick(MCP_DOCS)()]);
  if (chance(0.5)) ops.push(["file", ".copilot/settings.json", pick([JSON.stringify({ enabledPlugins: { "p0@mk": false, "p1@mk": true, "q0@other": "no" } }), JSON.stringify({ enabledPlugins: ["x"] }), "{ bad", JSON.stringify([1]), JSON.stringify({ enabledPlugins: null })])]);
  for (const mk of ["mk", "other", ".hidden"]) {
    if (!chance(0.6)) continue;
    for (let i = 0; i < int(3); i++) {
      const name = `${pick(["p", "q", "Zed"])}${i}`;
      const where = pick([".claude-plugin/plugin.json", "plugin.json", ".github/plugin/plugin.json"]);
      ops.push(["file", `.copilot/installed-plugins/${mk}/${name}/${where}`, (chance(0.06) ? pick(MANIFESTS.slice(3, 5)) : pick([...MANIFESTS.slice(0, 3), ...MANIFESTS.slice(5)]))(name)]);
    }
    if (chance(0.15)) ops.push(["file", `.copilot/installed-plugins/${mk}/afile`, "x"]);
    if (chance(0.15)) ops.push(["link", `.copilot/installed-plugins/${mk}/linked`, `${HOME}/.copilot/installed-plugins/${mk}`]);
  }
  return ops;
}

let onlyAlternate = false;
function resources(platformId) {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: `i${i}`, content: pick(["# Do this\n", "Second", ""]), source: chance(0.1) ? ".github/mcp.json" : "", metadata: {} });
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x", "../up"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), source: "", metadata: {} });
  }
  for (let i = 0; i < int(3); i++) add({ type: "agent", name: pick(["helper", "planner"]) + i, content: pick(["You help.", "---\nname: x\n---\nLive"]), description: pick(["", "Agent desc"]), metadata: pick([{}, { model: "gpt-5", tools: ["read"] }]) });
  for (let i = 0; i < int(3); i++) {
    add({
      type: "rule",
      name: pick(["style", "tests"]) + i,
      content: pick(["Rule body", "Multi\nline"]),
      description: pick(["", "Describes"]),
      metadata: chance(0.2) ? pick([null, "str", { globs: "src/**" }, { globs: ["a", "", 5] }, { globs: [null] }]) : pick([{ globs: [], always_apply: true }, { globs: ["src/**", "*.ts"] }, {}]),
    });
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" }, enabled_tools: ["a"] },
      { transport: "stdio", command: "", args: [], env: {} },
      { transport: "stdio", command: "c", args: "ab", env: "x" },
      { transport: "http", url: "https://h", headers: { A: "b" } },
      { transport: "http", url: "https://s", http_transport: "sse" },
      { url: "https://c", connection_type: "sse", enabled_tools: [] },
      { transport: "http", headers: [] },
      { transport: "stdio", command: "uvx", cwd: "/w" },
      { transport: "stdio", command: "e", env: ["E"] },
      { transport: "http", url: "https://a", headers: ["H"] },
      { transport: "stdio" },
      { transport: "http" },
      { transport: "http", url: null, enabled_tools: null, headers: "ab" },
      { transport: "stdio", command: null, args: null, env: null, cwd: "" },
      { transport: "stdio", args: ["only"], headers: 5 },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "2", "__proto__", "keep"]), content: "", source: onlyAlternate ? ".github/mcp.json" : pick([".mcp.json", ".github/mcp.json", ".copilot/mcp-config.json", "~/.copilot/mcp-config.json", "", "~/.claude.json#local:/p", ".vscode/mcp.json"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([[platformId], ["claude-code"]]);
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}

const scenarios = [];
const nextRand = chainRand(0x1c4a1);
for (let i = 0; i < 400; i++) {
  const platform = i % 2 === 0 ? "github-copilot" : "copilot-cli";
  const tree = buildTree(treeOps());
  const s = new CopilotSerializer(platform);
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const ref of ["p0@mk", "p1@mk", "Zed0@other", "q0", "x@nowhere", "p0@.hidden"]) {
    calls.push({ fn: "installPath", args: [HOME, ref], ...(await capture(() => getInstalledCopilotPluginInstallPath(HOME, ref))) });
  }
  calls.push({ fn: "installs", args: [HOME], ...(await capture(() => loadInstalledCopilotPlugins(HOME))) });
  for (const target of ["project", "global"]) {
    onlyAlternate = i % 10 === 3;
    const rs = resources(platform);
    const options = { target, projectRoot: HOME };
    const warnings = [];
    const call = { fn: "serialize", args: [rs, HOME, options], ...(await capture(() => s.serialize(rs, HOME, { ...options, surfaceWarnings: warnings }))) };
    if (warnings.length) call.warnings = warnings;
    calls.push(call);
    if (call.result) {
      const next = chainedCall(tree, call.result, rs, options, nextRand);
      if (next) pendingChains.push({ target, ...next });
    }
  }
  scenarios.push({ name: `${platform}-${i}`, platform, tree, calls });
  for (const [n, next] of pendingChains.entries()) {
    const chainTree = buildTree(next.ops);
    const warnings = [];
    const call = { fn: "serialize", args: [next.resources, HOME, next.options], ...(await capture(() => s.serialize(next.resources, HOME, { ...next.options, surfaceWarnings: warnings }))) };
    if (warnings.length) call.warnings = warnings;
    scenarios.push({ name: `${platform}-${i}-chain-${next.target}-${n}`, platform, tree: chainTree, calls: [call] });
  }
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/copilot.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 60) : c.result === null ? "null" : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
