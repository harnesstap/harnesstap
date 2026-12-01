// Records src/platforms/minimax-code.ts for tests/minimax_code_fixtures.rs: scan, scanGlobal
// and serialize (project and global) over random trees the test rebuilds at the same HOME
// (project root and home root). Each serialize collects `surfaceWarnings` (a live MCP
// file that does not parse is left alone with a warning), recorded as `warnings`.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-minimax-code-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { MiniMaxCodeSerializer } from "../../../src/platforms/minimax-code.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-minimax-code-fixture";

let seed = 0x313a7c;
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
      mkdirSync(dirname(`${HOME}/${op[1]}`), { recursive: true });
      writeFileSync(`${HOME}/${op[1]}`, op[2]);
      return true;
    } catch {
      return false;
    }
  });
}

const MCP_DOCS = [
  () => JSON.stringify({ theme: "dark", mcpServers: { keep: { type: "stdio", command: "k", args: [], enabled: false }, web: { type: "SSE", url: "https://w", headers: { A: "b" } } } }, null, 2),
  () => JSON.stringify({ mcpServers: { s: { command: "s", enabled: "yes", type: 3 }, h: { url: "https://h", type: "streamable_http" } } }, null, 2),
  () => '{\n  // user comment\n  "mcpServers": {\n    "keep": { "command": "k" },\n  },\n}\n',
  () => JSON.stringify({ servers: { legacy: { command: "l" } }, other: [1, 2] }),
  () => "{ not json",
  () => "",
  () => "[]",
  () => JSON.stringify({ mcpServers: { "10": { url: "https://ten" }, bad: 5, one: { command: "dup" } } }),
];

function treeOps() {
  const ops = [];
  for (const c of ["AGENTS.md", "CLAUDE.md", ".agents/AGENTS.md"]) if (chance(0.4)) ops.push(["file", c, pick(["# Instructions\n", "   \n", "", "Use tabs.\n"])]);
  for (const root of [".minimax/skills", ".agents/skills", ".claude/skills", ".codex/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta", "gamma"]);
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: From ${root}\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  for (const m of [".mcp.json", ".minimax/mcp.json", ".minimax/mcp/mcp.json"]) if (chance(0.55)) ops.push(["file", m, pick(MCP_DOCS)()]);
  return ops;
}

function resources() {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: `i${i}`, content: pick(["# Do this\n", "Second", ""]), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), source: pick([`.agents/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx", enabled: false },
      { transport: "http", url: "https://s", connection_type: "SSE" },
      { transport: "http", url: "https://s", connection_type: "Http" },
      { transport: "http", url: "https://s", connection_type: "streamable_http" },
      { transport: "http", url: "https://s", connection_type: "other" },
      { transport: "http", url: "https://s", connection_type: 7 },
      { transport: "http", url: "https://s", connection_type: null },
      { transport: "stdio", command: "", args: null, env: {}, framing: "" },
      { transport: "http", url: "https://h", headers: { A: "b" }, enabled: true },
      { transport: "http", headers: {} },
      { url: "https://u", enabled: null },
      { transport: "stdio", command: "c", env: "ab" },
      { transport: "stdio", command: "c", env: ["x"] },
      { transport: "http", url: "https://a", headers: [] },
      { transport: "http", url: "https://a", headers: ["h"] },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "2", "__proto__", "keep"]), content: "", source: pick(["~/.minimax/mcp.json", ".mcp.json", "", "~/.claude.json#local:/p", "~/.minimax/mcp/mcp.json"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["minimax-code"], ["claude-code"]]);
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}


const scenarios = [];
const nextRand = chainRand(0x5c4a1);
for (let i = 0; i < 400; i++) {
  const tree = buildTree(treeOps());
  const s = new MiniMaxCodeSerializer();
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const target of ["project", "global"]) {
    const rs = resources();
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
  scenarios.push({ name: `tree-${i}`, tree, calls });
  for (const [n, next] of pendingChains.entries()) {
    const chainTree = buildTree(next.ops);
    const warnings = [];
    const call = { fn: "serialize", args: [next.resources, HOME, next.options], ...(await capture(() => s.serialize(next.resources, HOME, { ...next.options, surfaceWarnings: warnings }))) };
    if (warnings.length) call.warnings = warnings;
    scenarios.push({ name: `tree-${i}-chain-${next.target}-${n}`, tree: chainTree, calls: [call] });
  }
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/minimax-code.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.held ? `HELD ${c.held}` : c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
