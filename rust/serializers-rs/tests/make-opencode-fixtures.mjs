// Records src/platforms/opencode.ts for tests/opencode_fixtures.rs: scan, scanGlobal
// and serialize (project and global) over random trees the test rebuilds at the same HOME
// (project root and home root). Each serialize collects `surfaceWarnings` (a live
// opencode.json that does not parse is left alone with a warning), recorded as `warnings`.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-opencode-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { OpenCodeSerializer } from "../../../src/platforms/opencode.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-opencode-fixture";

let seed = 0x0c0de5;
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

const CONFIG_DOCS = [
  () => JSON.stringify({ $schema: "https://opencode.ai/config.json", theme: "dark", mcp: { keep: { type: "local", command: ["npx", "-y", "k"], environment: { A: "1" } }, web: { type: "remote", url: "https://w" } } }, null, 2),
  () => JSON.stringify({ mcp: { s: { command: "solo", env: { E: "e" } }, e: { command: [], environment: {}, env: { F: "f" } }, h: { type: "REMOTE", url: "https://h" } } }, null, 2),
  () => '{\n  // user comment\n  "mcp": {\n    "keep": { "command": "k" },\n  },\n}\n',
  () => JSON.stringify({ model: "x", other: [1, 2] }),
  () => "{ not json",
  () => "",
  () => "[]",
  () => "null",
  () => JSON.stringify({ mcp: "ab" }),
  () => JSON.stringify({ mcp: ["x", { command: "arr" }] }),
  () => JSON.stringify({ mcp: { "10": { url: "https://ten" }, bad: 5, nul: null, after: { command: "late" } } }),
  () => JSON.stringify({ mcp: { __proto__x: { command: "p" }, one: { command: ["a", 1, null] }, two: { command: 7, url: 3, environment: "", env: null } } }),
  () => '{"mcp": {"__proto__": {"command": "proto"}, "dup": {"command": "first"}, "dup": {"command": "second"}}}',
  () => JSON.stringify({ mcp: false }),
  () => JSON.stringify({ mcp: { one: { type: "remote", url: "https://o", headers: { Authorization: "Bearer t" }, enabled: false, timeout: 5 }, keep: { type: "local", command: "k", enabled: "no", user: true } } }, null, 2),
  () => JSON.stringify({ mcp: { two: { type: "local", command: ["c"], enabled: true, headers: null }, "10": { url: "https://t", headers: "ab", enabled: 0 } } }),
];

const agentDoc = (name) => pick([
  `---\nname: ${name}\ndescription: Agent ${name}\nmodel: gpt-5\n---\nYou help.\n`,
  `---\ndescription: No name\n---\nBody\n`,
  `---\nname: 5\n---\nNumeric\n`,
  "Plain agent\n",
  "",
  `---\nname: shared\n---\nShared\n`,
]);

function treeOps() {
  const ops = [];
  if (chance(0.5)) ops.push(["file", "AGENTS.md", pick(["# Instructions\n", "", "Use tabs.\n"])]);
  if (chance(0.3)) ops.push(["file", ".agents/AGENTS.md", pick(["# Home instructions\n", ""])]);
  for (const root of [".opencode/skills", ".agents/skills", ".claude/skills", ".config/opencode/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta", "gamma"]);
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: From ${root}\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  for (const root of [".opencode/agents", ".opencode/agent", ".config/opencode/agents", ".config/opencode/agent"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["helper", "planner", "shared"]);
      ops.push(["file", `${root}/${pick([name, `${name}.txt`, `${name}.agent`])}.md`, agentDoc(name)]);
    }
    if (chance(0.1)) ops.push(["file", `${root}/notes.txt`, "not an agent"]);
  }
  for (const root of [".opencode/commands", ".opencode/command", ".config/opencode/commands", ".config/opencode/command"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["build", "test", "deploy"]);
      ops.push(["file", `${root}/${name}.md`, pick([`Run ${name} from ${root}\n`, "", "---\ndescription: d\n---\nCmd\n"])]);
    }
    if (chance(0.1)) ops.push(["file", `${root}/readme.txt`, "skip"]);
    if (chance(0.05)) ops.push(["file", `${root}/x.md.bak`, "skip"]);
  }
  for (const m of ["opencode.json", ".config/opencode/opencode.json"]) if (chance(0.6)) ops.push(["file", m, pick(CONFIG_DOCS)()]);
  return ops;
}

const SOURCES = {
  instruction: ["", "manual", "AGENTS.md", "CLAUDE.md", ".github/copilot-instructions.md", "~/.agents/AGENTS.md", "notes/x.md", "~/.claude/CLAUDE.md", "GEMINI.md"],
  agent: ["", ".opencode/agent/a.md", ".opencode/agents/a.md", "~/.config/opencode/agent/a.md", ".config/opencode/agents/a.md", ".claude/agents/a.md", "x/opencode/agent/y.md"],
  command: ["", ".opencode/command/c.md", ".opencode/commands/c.md", "~/.config/opencode/command/c.md", ".claude/commands/c.md", "~/.config/opencode/commands/c.md"],
};

function resources() {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: `i${i}`, content: pick(["# Do this\n", "Second", ""]), source: pick(SOURCES.instruction), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), source: pick([`.agents/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    add({ type: "agent", name: pick(["helper", "planner"]) + i, content: pick(["You help.", "---\nname: x\n---\nLive"]), description: pick(["", "Agent desc"]), source: pick(SOURCES.agent), metadata: chance(0.04) ? null : pick([{}, { model: "gpt-5", tools: ["read"] }, { temperature: 0.2 }]) });
  }
  for (let i = 0; i < int(3); i++) {
    add({ type: "command", name: pick(["build", "test"]) + i, content: pick(["Run it", "---\ndescription: d\n---\nCmd"]), source: pick(SOURCES.command), metadata: {} });
    const r = out[out.length - 1];
    if (chance(0.04)) { if (chance(0.5)) delete r.source; else r.source = pick([null, 5]); }
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : chance(0.03) ? pick([{ transport: "stdio", command: "c", args: 5 }, { transport: "stdio", command: "c", args: {} }, { transport: "stdio", args: true }]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx" },
      { transport: "stdio", command: "", args: ["only"] },
      { transport: "stdio", command: "", args: [] },
      { transport: "stdio", command: "c", args: "ab" },
      { transport: "stdio", command: "c", args: null, env: null },
      { transport: "http", url: "https://s" },
      { transport: "http" },
      { transport: "sse", url: "" },
      { url: "https://u", env: { X: "x" } },
      { transport: "stdio", command: "c", env: "ab" },
      { transport: "http", url: "https://h", headers: { A: "1" }, enabled: false },
      { transport: "http", url: "https://h", headers: {}, enabled: true },
      { transport: "http", url: "https://h", headers: "xy", enabled: "false" },
      { url: "https://h", headers: [], enabled: null },
      { transport: "stdio", command: "c", enabled: false, headers: { B: "2" } },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "2", "__proto__", "keep"]), content: "", source: pick(["~/.config/opencode/opencode.json", "opencode.json", "", "~/.claude.json#local:/p", ".mcp.json"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["opencode"], ["claude-code"]]);
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}


const scenarios = [];
const nextRand = chainRand(0x7c4a1);
for (let i = 0; i < 400; i++) {
  const tree = buildTree(treeOps());
  const s = new OpenCodeSerializer();
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const target of ["project", "global"]) {
    for (let k = 0; k < 2; k++) {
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
writeFileSync(new URL("./fixtures/opencode.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.held ? `HELD ${c.held}` : c.error ? c.error.slice(0, 70) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
