// Records src/platforms/muse-code.ts for tests/muse_code_fixtures.rs: scan, scanGlobal and
// serialize (project and global) over random trees the test rebuilds at the same HOME
// (project root and home root). Each serialize collects `surfaceWarnings` (a live settings.json that
// does not parse is left alone with a warning), recorded as `warnings`.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-muse-code-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { MuseCodeSerializer } from "../../../src/platforms/muse-code.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-muse-code-fixture";
const SETTINGS = ".config/muse/settings.json";

let seed = 0x5e11a7;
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

const HOOKS_DOCS = [
  () => JSON.stringify({ hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "check.sh", timeout: 5, statusMessage: "Checking" }] }], Stop: [{ hooks: [{ type: "command", command: "done.sh" }] }] } }, null, 2),
  () => JSON.stringify({ PostToolUse: [{ matcher: "*", hooks: [{ type: "command", command: "fmt" }] }] }),
  () => "{ bad",
  () => "",
  () => JSON.stringify({ hooks: [] }),
  () => JSON.stringify({ version: 3, hooks: { Stop: "x", SessionStart: [{ hooks: [{ type: "command", command: "mine" }] }] }, extra: { a: 1 } }, null, 4),
  () => JSON.stringify({ hooks: null, other: true }),
  () => '{\n  // mine\n  "hooks": {\n    "PreToolUse": [],\n  },\n}\n',
  () => '{"hooks": {"__proto__": [1], "Stop": []}}',
];
const SETTINGS_DOCS = [
  () => JSON.stringify({ schema_version: 1, theme: "dark", mcp_servers: { keep: { transport: "stdio", command: "k", args: [], enabled: false, mode: "optional", framing: "lsp" }, web: { transport: "streamable_http", url: "https://w", headers: { A: "b" } } } }, null, 2),
  () => JSON.stringify({ mcp_servers: { s: { command: "s", enabled: "yes", mode: 3 } }, hooks: { Stop: [{ hooks: [{ type: "command", command: "user-stop.sh" }] }] } }, null, 2),
  () => '{\n  // user comment\n  "schema_version": 1,\n  "mcp_servers": {\n    "keep": { "command": "k" },\n  },\n}\n',
  () => JSON.stringify({ mcpServers: { legacy: { command: "l" } }, other: [1, 2] }),
  () => "{ not json",
  () => "",
  () => "[]",
  () => JSON.stringify({ mcp_servers: { "10": { url: "https://ten" }, bad: 5 } }),
  () => JSON.stringify({ schema_version: 2, hooks: { PreToolUse: [{ matcher: "Edit", hooks: [] }], Notification: [{ hooks: [{ type: "command", command: "n.sh" }] }] }, theme: "light" }, null, 2),
  () => JSON.stringify({ hooks: "str" }),
  () => JSON.stringify({ hooks: [1, 2] }),
];

function treeOps() {
  const ops = [];
  for (const c of ["AGENTS.md", "CLAUDE.md", ".agents/AGENTS.md", ".claude/CLAUDE.md"]) if (chance(0.35)) ops.push(["file", c, pick(["# Instructions\n", "   \n", "", "Use tabs.\n"])]);
  for (const root of [".agents/skills", ".claude/skills", ".codex/skills", ".config/muse/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta", "gamma"]);
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: From ${root}\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  if (chance(0.5)) ops.push(["file", ".muse/hooks.json", pick(HOOKS_DOCS)()]);
  if (chance(0.7)) ops.push(["file", SETTINGS, pick(SETTINGS_DOCS)()]);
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
  if (chance(0.45)) for (let i = 0; i < 1 + int(3); i++) add({ type: "hook", name: pick(["lint", "stop"]) + i, content: "", metadata: pick([{ event: "PreToolUse", script: "lint.sh", matcher: "Bash" }, { event: "Stop", script: "stop.sh", timeout: 9 }, { event: "SessionStart", script: "start.sh" }, { event: "SessionEnd", script: "end.sh", requires_plugin_root: true }, { event: "__proto__", script: "p.sh" }]) });
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx", enabled: false, mode: "optional", framing: "lsp" },
      { transport: "stdio", command: "", args: null, env: {}, framing: "" },
      { transport: "http", url: "https://h", headers: { A: "b" }, enabled: true },
      { transport: "http", headers: {} },
      { url: "https://u", mode: null, enabled: null },
      { transport: "stdio", command: "c", env: "ab" },
      { transport: "stdio", command: "c", env: ["x"] },
      { transport: "http", url: "https://a", headers: [] },
      { transport: "http", url: "https://a", headers: ["h"] },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "2", "__proto__", "keep"]), content: "", source: pick(["~/.config/muse/settings.json", ".mcp.json", "", "~/.claude.json#local:/p"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["muse-code"], ["claude-code"]]);
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}

const scenarios = [];
const nextRand = chainRand(0x6c4a1);
for (let i = 0; i < 400; i++) {
  const tree = buildTree(treeOps());
  const s = new MuseCodeSerializer();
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
writeFileSync(new URL("./fixtures/muse-code.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
