// Records src/platforms/gemini-cli.ts for tests/gemini_fixtures.rs: scan, scanGlobal and
// serialize (project and global) against trees the test rebuilds at the same HOME.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-gemini-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { GeminiCliSerializer } from "../../../src/platforms/gemini-cli.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-gemini-serializer-fixture";

let seed = 0x6e3141;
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

const SETTINGS = [
  () => JSON.stringify({ theme: "dark", mcpServers: { keep: { command: "k" }, one: { command: "old" } } }, null, 2),
  () => '{\n  // a comment\n  "theme": "light",\n  "mcpServers": {\n    "keep": { "command": "k" }, // trailing\n  },\n}\n',
  () => "{ not json",
  () => "",
  () => "[]",
  () => JSON.stringify({ mcpServers: null, other: 1 }),
  () => JSON.stringify({ mcpServers: { "10": { url: "https://ten" }, two: { httpUrl: "https://two", headers: { A: "b" } }, bad: 5 } }),
  () => JSON.stringify({ mcpServers: "x" }),
];
const MANIFESTS = [
  () => JSON.stringify({ name: "ext", version: "1.0.0", contextFileName: "GEMINI.md" }),
  () => JSON.stringify({ name: "ext" }),
  () => JSON.stringify({ contextFileName: "missing.md" }),
  () => JSON.stringify({ contextFileName: 5 }),
  () => JSON.stringify({ contextFileName: "" }),
  () => JSON.stringify({ contextFileName: ["a"] }),
  () => "{ bad",
  () => "0",
  () => "null",
  () => '"text"',
  () => "[1]",
];
const COMMAND_FILES = [
  ["hello.md", "  Say hello.\n\n"],
  ["empty.md", ""],
  ["greet.toml", 'description = "Greets"\nprompt = "Greet {{args}}"\n'],
  ["noprompt.toml", 'description = "No prompt"\n'],
  ["oddtypes.toml", "description = 5\nprompt = true\n"],
  ["bad.toml", "prompt = \n"],
  ["date.toml", "description = 1979-05-27\nprompt = \"d\"\n"],
  ["notes.txt", "ignored"],
  [".md", "dot only"],
  ["x.md.toml", 'prompt = "double"\n'],
];

function treeOps() {
  const ops = [];
  if (chance(0.5)) ops.push(["file", "gemini-extension.json", pick(MANIFESTS)()]);
  if (chance(0.5)) ops.push(["file", "GEMINI.md", "# Gemini context\n"]);
  if (chance(0.5)) ops.push(["file", "AGENTS.md", pick(["# Agents\n", ""])]);
  for (const root of [".agents/skills", "skills", ".gemini/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta", "gamma"]) + i;
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: Does ${name}\n---\nBody ${name}\n`, "# No frontmatter\n", "---\nname: [bad\n---\n"])]);
      if (chance(0.3)) ops.push(["file", `${root}/${name}/references/guide.md`, "# Guide\n"]);
    }
  }
  if (chance(0.7)) for (const [f, c] of COMMAND_FILES) if (chance(0.5)) ops.push(["file", `commands/${f}`, c]);
  if (chance(0.1)) ops.push(["file", "commands", "not a folder"]);
  if (chance(0.6)) ops.push(["file", ".gemini/settings.json", pick(SETTINGS)()]);
  return ops;
}

function metadataMcp(i) {
  const m = pick([
    { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { TOKEN: "t" }, cwd: "/w" },
    { transport: "http", url: "https://h/mcp", headers: { Authorization: "Bearer x" } },
    { transport: "http", url: "https://h/sse", http_transport: "sse" },
    { transport: "stdio", command: "uvx", enabled_tools: ["a"], disabled_tools: ["b"] },
    { transport: "http", url: "https://h", connection_type: "sse", headers: {} },
  ]);
  const out = { ...m };
  if (chance(0.2)) out.harness_scope = pick([["gemini-cli"], ["claude-code"], []]);
  if (chance(0.02)) out.args = null;
  return out;
}

function resources(target) {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) {
    add({
      type: "instruction",
      name: `instr${i}`,
      content: pick(["# Instructions\n", "Second part.", ""]),
      metadata: chance(0.05) ? pick([null, "str"]) : pick([{}, { extension: { name: "ext", version: "2" } }, { contextFileName: "CTX.md" }, { extension: { contextFileName: "old.md", name: "e" }, contextFileName: null }, { extension: "ab" }, { extension: ["x"] }, { extension: { "2": "two", b: 1, "1": "one" } }]),
    });
  }
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha0", "beta1", "skill-x"]);
    add({
      type: "skill",
      name,
      content: pick([`---\nname: ${name}\n---\nSkill body\n`, "Plain skill body\n"]),
      description: pick(["", "Describes"]),
      source: pick([`.agents/skills/${name}/SKILL.md`, `skills/${name}/SKILL.md`, ""]),
      metadata: {},
    });
  }
  for (let i = 0; i < int(4); i++) {
    add({
      type: "command",
      name: pick(["hello", "greet", "x"]) + i,
      content: pick(["Say it.", "Multi\nline \"quoted\"", ""]),
      description: pick(["", "Describes it", "with \"quotes\""]),
      source: pick(["commands/hello.md", ".gemini/commands/x.toml", "elsewhere/a.md"]),
      metadata: chance(0.04) ? null : pick([{ format: "toml" }, { format: "md" }, {}]),
    });
  }
  for (let i = 0; i < int(4); i++) {
    add({
      type: "mcp_server",
      name: pick(["one", "two", "10", "2", "__proto__", "keep"]),
      content: "",
      source: pick([".gemini/settings.json", "~/.gemini/settings.json", ".mcp.json", ""]),
      metadata: metadataMcp(i),
    });
  }
  if (chance(0.3)) add({ type: "rule", name: "r", content: "rule", metadata: { globs: [] } });
  return out.sort(() => rand() - 0.5);
}

const scenarios = [];
const nextRand = chainRand(0x2c4a1);
for (let i = 0; i < 300; i++) {
  const tree = buildTree(treeOps());
  const s = new GeminiCliSerializer();
  const calls = [];
  const pendingChains = [];
  calls.push({ fn: "scan", args: [HOME], ...(await capture(() => s.scan(HOME))) });
  calls.push({ fn: "scanGlobal", args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) });
  for (const target of ["project", "global"]) {
    const rs = resources(target);
    const options = { target, projectRoot: HOME, ...(chance(0.2) ? { mergeLiveSkillMarkdown: false } : {}), ...(chance(0.2) ? { skillSourceRoot: HOME } : {}) };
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
writeFileSync(new URL("./fixtures/gemini-cli.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 70) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
