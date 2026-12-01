// Records src/platforms/grok-build.ts for tests/grok_build_fixtures.rs: scan, scanGlobal and
// serialize (project and global) over random trees the test rebuilds at the same HOME
// (project root and home root). Each serialize collects `surfaceWarnings` (a live config
// that does not parse is left alone with a warning), recorded as `warnings`.
// Each serialize that writes a shared config is followed by a chained one over its output
// (chain-serialize.mjs), with the record it returned.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-grok-build-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { GrokBuildSerializer } from "../../../src/platforms/grok-build.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-grok-build-fixture";
const CONFIG = ".grok/config.toml";
const HOOKS = ".grok/hooks/harnesstap.json";

let seed = 0x6a0b17;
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

const CONFIG_DOCS = [
  () => '# my grok config\nmodel_hint = "fast"\n\n[mcp_servers.mine]\ncommand = "m" # keep\nargs = ["--x"]\nstartup_timeout_sec = 9\n\n[mcp_servers.one]\ncommand = "old"\nenabled = false\n',
  () => '[permission]\nallow = ["Read"]\ndeny = []\n\n[[permission.rules]]\naction = "ask"\ntool = "Bash"\npattern = "rm *"\n',
  () => '[permission]\nallow = ["Bash(ls)"]\n',
  () => '[permission]\nask = ["Edit(src/**)", ""]\nrules = [{ action = "deny", tool = "Write" }, { action = "nope", tool = "X" }, { action = "allow", tool = "" }, { action = "allow", tool = "Web", pattern = 5 }, { action = "allow", tool = "Grep", pattern = "" }, 3]\n',
  () => '[models]\ndefault = "grok-4"\nfast = "grok-mini"\n\n[mcp_servers.web]\nurl = "https://w"\nheaders = { A = "b" }\ncwd = "/srv"\n',
  () => '[models]\ndefault = ""\n[mcp_servers]\nbad = 5\n"10" = { command = "ten", cwd = 7 }\nwhen = { url = 1979-05-27T07:32:00Z }\n',
  () => '[permission]\nrules = [{ action = "allow", tool = "A", pattern = [] }, { action = "allow", tool = "B", pattern = ["x", "y"] }, { action = "deny", tool = "C", pattern = false }, { action = "deny", tool = "D", pattern = 0 }, { action = "ask", tool = "E", pattern = { length = 0 } }, { action = "ask", tool = "F", pattern = { length = 2 } }, { action = "ask", tool = "G", pattern = true }]\n',
  () => '[mcp_servers]\none.command = "old"\nmine.command = "m"\n',
  () => "not = [toml",
  () => "",
  () => "   \n",
  () => 'title = "x"\n[mcp_servers.two]\nurl = "https://old"\nbearer_token_env_var = "TOK"\n',
];
const HOOK_DOCS = [
  () => JSON.stringify({ hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "mine.sh" }] }], Stop: [{ hooks: [{ type: "command", command: "done" }] }] } }, null, 2),
  () => '{\n  // user hooks\n  "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": "hi" }] }] },\n  "other": 1\n}\n',
  () => JSON.stringify({ version: "v1", hooks: [{ name: "lint", trigger: "PostToolUse", matcher: "*", action: { type: "command", command: "npm run lint" } }] }),
  () => JSON.stringify({ hooks: "x" }),
  () => "{ bad",
  () => JSON.stringify([1]),
];
const AGENT_TEXTS = ["---\nname: helper\ndescription: Helps\nmodel: sonnet\n---\nYou help.\n", "Plain agent body\n", "---\nname: [bad\n---\nx\n", ""];

function treeOps() {
  const ops = [];
  for (const c of ["AGENTS.md", "AGENT.md", "Agents.md"]) if (chance(0.4)) ops.push(["file", c, pick(["# Instructions\n", "", "Use tabs.\n"])]);
  for (const root of [".grok/skills", ".agents/skills", ".claude/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta", "gamma"]);
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: From ${root}\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  for (let i = 0; i < int(3); i++) ops.push(["file", `.grok/agents/${pick(["a", "b"])}${i}${pick([".md", ".toml"])}`, pick(AGENT_TEXTS)]);
  for (let i = 0; i < int(3); i++) ops.push(["file", `.agents/commands/${pick(["deploy", "review"])}${i}${pick([".md", ".txt"])}`, pick(["Run it.\n", "", "---\ndescription: D\n---\nBody\n"])]);
  for (let i = 0; i < int(3); i++) ops.push(["file", `.grok/hooks/${pick(["h", "g", "harnesstap"])}${i === 0 && chance(0.5) ? "" : i}${pick([".json", ".txt"])}`, pick(HOOK_DOCS)()]);
  if (chance(0.1)) ops.push(["dir", ".grok/hooks/dir.json"]);
  if (chance(0.6)) ops.push(["file", CONFIG, pick(CONFIG_DOCS)()]);
  return ops;
}

function resources(target) {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: `i${i}`, content: pick(["# Do this\n", "Second", ""]), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), source: pick([`.agents/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    add({ type: "agent", name: pick(["helper", "planner"]) + i, content: pick(["You help.", "---\nname: x\n---\nLive doc"]), description: pick(["", "Agent desc"]), metadata: pick([{}, { model: "sonnet", tools: ["Read"] }, { color: "blue" }]) });
  }
  for (let i = 0; i < int(3); i++) add({ type: "command", name: pick(["deploy0", "review", "ship"]), content: pick(["Run it.", "", "---\ndescription: D\n---\nB"]), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    add({
      type: "hook",
      name: pick(["lint", "fmt check", "日本"]),
      content: "",
      metadata: chance(0.04) ? null : pick([
        { event: "PostToolUse", script: "npm run lint", matcher: "*", timeout: 30 },
        { event: "PreToolUse", script: "x", matcher: "Bash" },
        { event: "Stop", script: "done" },
        { event: "SessionStart", script: "" },
        { event: "SessionEnd", script: "bye", requires_plugin_root: true },
      ]),
    });
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx", cwd: "/w" },
      { transport: "stdio", command: "", args: [], env: {}, cwd: "" },
      { transport: "stdio", command: "c", args: "ab", env: "x" },
      { transport: "stdio", command: "c", args: { length: 2 }, env: ["e"] },
      { transport: "stdio", command: "c", args: { length: 0 } },
      { transport: "http", url: "https://h", headers: { A: "b" } },
      { transport: "http", headers: {} },
      { transport: "http", url: "https://a", headers: [] },
      { url: "https://u", command: "ignored" },
      { transport: "sse", url: "" },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "mine", "__proto__"]), content: "", source: pick([CONFIG, `~/${CONFIG}`, "", ".mcp.json"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["grok-build"], ["claude-code"]]);
    add(r);
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.04) ? null : { action: pick(["allow", "deny", "ask", "allow", "other"]), pattern: pick(["Bash(ls)", "Read", "Edit(src/**)", "WebFetch"]) };
    add({ type: "permission", name: `p${i}`, content: "", metadata });
  }
  if (chance(0.4)) add({ type: "model_config", name: "default", content: "", metadata: chance(0.05) ? null : { model: pick(["grok-4", "grok-mini"]) } });
  return out.sort(() => rand() - 0.5);
}


const scenarios = [];
const nextRand = chainRand(0x4c4a1);
for (let i = 0; i < 500; i++) {
  const tree = buildTree(treeOps());
  const s = new GrokBuildSerializer();
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const target of ["project", "global"]) {
    const rs = resources(target);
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
writeFileSync(new URL("./fixtures/grok-build.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
