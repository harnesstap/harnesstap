// Records src/platforms/cursor.ts for tests/cursor_fixtures.rs: scan, scanGlobal and
// serialize (project and global) over random trees the test rebuilds at the same HOME
// (project root and home root). Each serialize collects `surfaceWarnings` (a live config
// that does not parse is left alone with a warning), recorded as `warnings`.
// A home serialize with a host plugin pin is marked `held` (the #703 question) unless the
// same call without the plugins fails too: the port refuses it.
// Each serialize that writes a shared config is followed by a chained one over its output
// (chain-serialize.mjs), with the record it returned.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-cursor-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { CursorSerializer } from "../../../src/platforms/cursor.ts";
import { isHostPluginPinResource } from "../../../src/services/host-plugin-serialize.ts";
import { clearCursorPluginInstallsCache } from "../../../src/plugins/cursor-inventory.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-cursor-fixture";
const MCP = ".cursor/mcp.json";
const HOOKS = ".cursor/hooks.json";

let seed = 0xc4a501;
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
  // The original caches the Cursor installs per input signature; every call reads the tree fresh.
  clearCursorPluginInstallsCache();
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
  () => '{\n  // my servers\n  "mcpServers": { "two": { "url": "https://old", "headers": { "A": "b" } }, "keep": { "type": "stdio", "command": "k" } },\n}\n',
  () => JSON.stringify({ mcpServers: { web: { url: "https://w", auth: { CLIENT_ID: "c" } }, f: { command: "f", envFile: ".env" } } }),
  () => JSON.stringify({ mcpServers: "x" }),
  () => JSON.stringify({ servers: { vs: { command: "v" } } }),
  () => "{ bad",
  () => "",
  () => JSON.stringify([1]),
];
const HOOK_DOCS = [
  () => JSON.stringify({ version: 1, hooks: { beforeShellExecution: [{ command: "mine.sh" }], stop: [{ command: "done" }] } }, null, 2),
  () => '{\n  // user hooks\n  "version": 1,\n  "hooks": { "afterFileEdit": [{ "command": "fmt" }] },\n  "other": 1\n}\n',
  () => JSON.stringify({ hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "x" }] }] } }),
  () => JSON.stringify({ hooks: "x" }),
  () => "{ bad",
];
const RULE_DOCS = [
  "---\nalwaysApply: true\ndescription: Always\n---\nAlways body\n",
  "---\nalwaysApply: true\nglobs: src/**\n---\nScoped always\n",
  "---\nglobs: \"*.ts, *.tsx ,\"\ndescription: TS\n---\n  TS rule  \n",
  "---\nglobs:\n  - a/**\n  - 5\n---\nList globs\n",
  "---\nglobs: []\nalwaysApply: true\n---\nEmpty list\n",
  "---\nglobs: 7\nalwaysApply: true\n---\nNumber globs\n",
  "---\nglobs: { length: 0 }\nalwaysApply: true\n---\nObject globs\n",
  "---\nglobs: { length: 2 }\n---\nObject globs 2\n",
  "---\nglobs: 2024-01-02\nalwaysApply: true\n---\nDate globs\n",
  "---\ndescription: 42\nalwaysApply: false\n---\nNumber description\n",
  "---\nalwaysApply: \"true\"\n---\nString true\n",
  "---\nglobs: \"\"\nalwaysApply: true\ndescription: \"\"\n---\nEmpty string globs\n",
  "---\nglobs: false\nalwaysApply: true\ndescription: false\n---\nFalse globs\n",
  "---\nglobs: 0\nalwaysApply: true\ndescription: 0\n---\nZero globs\n",
  "---\nglobs: ~\nalwaysApply: true\ndescription: ~\n---\nNull globs\n",
  "---\nglobs: .nan\nalwaysApply: true\ndescription: .nan\n---\nNaN globs\n",
  "---\nglobs: true\ndescription: true\n---\nTrue globs\n",
  "---\nglobs: 3\ndescription: 1.5\n---\nNumber globs\n",
  "---\nglobs: !!binary aGk=\n---\nBinary globs\n",
  "---\nglobs: !!binary \"\"\nalwaysApply: true\n---\nEmpty binary globs\n",
  "No frontmatter\n",
  "---\nbad: [\n---\nx\n",
  "",
];
const AGENT_TEXTS = ["---\nname: helper\ndescription: Helps\nmodel: fast\n---\nYou help.\n", "Plain agent body\n", "---\nname: [bad\n---\nx\n", ""];
const NAMES = ["alpha", "beta", "ship-it"];
const MARKETS = ["cursor-public", "team", "local"];

function pluginOps(ops) {
  const base = ".cursor/plugins";
  if (chance(0.03)) ops.push(["file", `${base}/cache`, "file"]);
  else for (let i = 0; i < int(3); i++) {
    const name = pick(NAMES);
    const dir = `${base}/cache/${pick(MARKETS)}/${name}/${pick(["1.0.0", "abc123"])}`;
    ops.push(["file", `${dir}/.cursor-plugin/plugin.json`, JSON.stringify({ name, version: "1.0.0" })]);
  }
  for (let i = 0; i < int(3); i++) {
    const name = pick(NAMES);
    const dir = `${base}/local/${name}${i}`;
    ops.push(["file", `${dir}/.cursor-plugin/plugin.json`, JSON.stringify({ name, version: "0.1.0" })]);
    if (chance(0.5)) ops.push(["file", `${dir}/.harnesstap-plugin.json`, JSON.stringify({ schema: "https://harnesstap.dev/schemas/cursor-local-plugin.json", origin_ref: `${name}@${pick(MARKETS)}` })]);
  }
}

function treeOps() {
  const ops = [];
  for (const c of [".cursorrules", "AGENTS.md"]) if (chance(0.4)) ops.push(["file", c, pick(["# Instructions\n", "", "Use tabs.\n"])]);
  for (const dir of [".cursor/rules", ".cursor/rules"]) {
    for (let i = 0; i < int(4); i++) ops.push(["file", `${dir}/${pick(["style", "tests", "docs"])}${i}${pick([".mdc", ".md", ".txt", ".MDC"])}`, pick(RULE_DOCS)]);
  }
  if (chance(0.05)) ops.push(["dir", ".cursor/rules/dir.mdc"]);
  for (const root of [".agents/skills", ".cursor/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta", "gamma"]);
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: From ${root}\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  for (let i = 0; i < int(3); i++) ops.push(["file", `.cursor/agents/${pick(["a", "b"])}${i}${pick([".md", ".toml"])}`, pick(AGENT_TEXTS)]);
  if (chance(0.4)) ops.push(["file", HOOKS, pick(HOOK_DOCS)()]);
  if (chance(0.6)) ops.push(["file", MCP, pick(MCP_DOCS)()]);
  if (chance(0.05)) ops.push(["dir", MCP]);
  if (chance(0.5)) pluginOps(ops);
  return ops;
}

function resources(target) {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: pick([`i${i}`, "cursorrules", ""]), content: pick(["# Do this\n", "Second", ""]), source: pick(["", "AGENTS.md", "CLAUDE.md", ".cursorrules", ".cursor/rules/x.mdc"]), description: pick(["", "Desc"]), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    const metadata = chance(0.04) ? pick([null, "str", {}]) : chance(0.1) ? pick([
      { globs: "src/**", always_apply: false },
      { globs: { length: 1 }, always_apply: false },
      { globs: null, always_apply: true },
    ]) : pick([
      { globs: [], always_apply: true },
      { globs: ["src/**", "*.ts"], always_apply: false },
      { globs: ["a", null, 3, ["b", "c"]], always_apply: false },
      { globs: "", always_apply: true },
      { globs: { length: 0 } },
      { globs: 5, always_apply: "yes" },
    ]);
    add({ type: "rule", name: pick(["style", "tests", "../up", ""]), content: pick(["Use tabs.", ""]), description: pick(["", "Rule desc"]), metadata });
  }
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), description: pick(["", "Skill desc"]), source: pick([`.agents/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    add({ type: "agent", name: pick(["helper", "planner"]) + i, content: pick(["You help.", "---\nname: x\n---\nLive doc"]), description: pick(["", "Agent desc"]), metadata: pick([{}, { model: "fast", tools: ["Read"] }, { color: "blue", readonly: true }]) });
  }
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
        { event: "beforeShellExecution", script: "check" },
      ]),
    });
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str", { transport: "http", url: "https://n", auth: null }]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx", env_file: ".env" },
      { transport: "stdio", command: "", args: [], env: {} },
      { transport: "http", url: "https://h", headers: { A: "b" } },
      { transport: "http", url: "https://a", auth: { CLIENT_ID: "c", CLIENT_SECRET: "s", scopes: ["r"] } },
      { transport: "http", url: "https://a", auth: { scopes: [] } },
      { url: "https://u", command: "ignored" },
      { transport: "sse", url: "" },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "mine", "__proto__"]), content: "", source: pick([MCP, `~/${MCP}`, "", ".mcp.json"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["cursor"], ["claude-code"]]);
    add(r);
  }
  for (let i = 0; i < (chance(0.25) ? int(3) + 1 : 0); i++) {
    const metadata = chance(0.1) ? pick([null, "str"]) : pick([
      { source_kind: "marketplace", marketplace_name: "cursor-public", resolved_version: "1.0.0" },
      { source_kind: "local" },
      { source_kind: "catalog" },
      {},
    ]);
    const r = { type: "plugin", name: pick(NAMES), content: "", metadata };
    const origin = pick([undefined, null, "alpha@team", "noat", 5, ["@"], ["a@b"], []]);
    if (origin !== undefined) r.origin_ref = origin;
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}

const HELD = "Held: cursor would copy host plugin trees into ~/.cursor/plugins/local; held for a decision";
const safePin = (r) => { try { return isHostPluginPinResource(r); } catch { return false; } };

async function serializeCall(s, rs, options) {
  const warnings = [];
  const call = { fn: "serialize", args: [rs, HOME, options], ...(await capture(() => s.serialize(rs, HOME, { ...options, surfaceWarnings: warnings }))) };
  if (warnings.length) call.warnings = warnings;
  if (options.target === "global" && rs.some(safePin) && call.error !== "TypeError: origin.includes is not a function") {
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
const nextRand = chainRand(0xc4a5c);
for (let i = 0; i < 500; i++) {
  const tree = buildTree(treeOps());
  const s = new CursorSerializer();
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const target of ["project", "global"]) {
    const rs = resources(target);
    const options = { target, projectRoot: HOME };
    const mode = pick([undefined, undefined, "agents-skills", "always-on", "agent-requested"]);
    if (mode) options.skillCursorMode = mode;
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
// Question 2 in Cursor: stdio servers HarnessTap wrote, then moved to http. Some commands and
// args are edited by the user first: those stay; the untouched ones go.
const q2Rand = chainRand(0xc4a52);
const q2Pick = (xs) => xs[Math.floor(q2Rand() * xs.length)];
for (let i = 0; i < 150; i++) {
  const live = q2Pick(["", '{\n  // mine\n  "mcpServers": { "mine": { "command": "m", "args": ["--x"] } }\n}\n', JSON.stringify({ mcpServers: { one: { command: "user" } } })]);
  const tree = buildTree(live ? [["file", MCP, live]] : []);
  const s = new CursorSerializer();
  const names = ["one", "two", "three"].filter(() => q2Rand() < 0.7);
  const first = names.map((name, n) => ({ id: `q${n}`, type: "mcp_server", name, content: "", description: "", source: MCP, metadata: q2Pick([{ transport: "stdio", command: "npx", args: ["-y", name] }, { transport: "stdio", command: "uvx" }, { transport: "stdio", command: "npx", args: ["-y", name], env: { K: "v" } }]) }));
  const options = { target: "project", projectRoot: HOME };
  const call = await serializeCall(s, first, options);
  scenarios.push({ name: `q2-${i}`, tree, calls: [call] });
  const written = call.result?.find((f) => f.path === MCP);
  if (!written) continue;
  const doc = JSON.parse(written.content.replace(/^\s*\/\/.*$/gm, ""));
  let content = written.content;
  for (const name of names) {
    const r = q2Rand();
    const entry = doc.mcpServers?.[name];
    if (!entry) continue;
    if (r < 0.25 && entry.command) {
      const before = JSON.stringify(entry.command);
      const at = content.indexOf(`"${name}": {`);
      const idx = content.indexOf(`"command": ${before}`, at);
      if (at >= 0 && idx >= 0) content = `${content.slice(0, idx)}"command": ${JSON.stringify(`${entry.command}-mine`)}${content.slice(idx + `"command": ${before}`.length)}`;
    } else if (r < 0.5 && Array.isArray(entry.args)) {
      const at = content.indexOf(`"${name}": {`);
      const idx = content.indexOf(`"args": [`, at);
      if (at >= 0 && idx >= 0) content = `${content.slice(0, idx)}"args": ["--mine", ${content.slice(idx + `"args": [`.length)}`;
    }
  }
  const next = first.filter(() => q2Rand() < 0.9).map((r) => q2Rand() < 0.7 ? { ...r, metadata: { transport: "http", url: `https://${r.name}` } } : r);
  const records = { [MCP]: written.managedEntries ?? {} };
  const chainOptions = { ...options, managedEntryRecords: q2Rand() < 0.2 ? {} : records };
  const chainTree = buildTree([["file", MCP, content]]);
  scenarios.push({ name: `q2-${i}-chain`, tree: chainTree, calls: [await serializeCall(s, next, chainOptions)] });
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/cursor.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.held ? "HELD" : c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
