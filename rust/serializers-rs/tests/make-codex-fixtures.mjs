// Records src/platforms/codex.ts for tests/codex_fixtures.rs: scan, scanGlobal and
// serialize (project and global) over random trees the test rebuilds at the same HOME
// (project root and home root). Each serialize collects `surfaceWarnings` (a live config
// that does not parse is left alone with a warning), recorded as `warnings`.
// Each serialize that writes a shared config is followed by a chained one over its output
// (chain-serialize.mjs), with the record it returned.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-codex-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { CodexSerializer } from "../../../src/platforms/codex.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-codex-fixture";
const CONFIG = ".codex/config.toml";

let seed = 0xc0de71;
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
  () => '# my codex config\nmodel = "o3" # mine\napproval_policy = "never"\n\n[mcp_servers.mine]\ncommand = "m" # keep\nargs = ["--x"]\nstartup_timeout_sec = 9\n\n[mcp_servers.one]\ncommand = "old"\nargs = ["-y", "pkg"]\nenabled = false\n',
  () => '[permissions.dev.filesystem]\n"/tmp" = "write"\nglob_scan_max_depth = 3\n"~/secret" = "deny"\n\n[permissions.dev.filesystem.workspace]\nsrc = "read"\n"a:b" = "write"\n\n[permissions.dev.network.domains]\n"example.com" = "allow"\n"evil.io" = "deny"\nbad = 5\n',
  () => '[permissions]\nci = { filesystem = { "/w" = "read", deep = { inner = { x = "deny" } } }, network = { domains = "x" } }\nbad = 3\nweb = { network = 5 }\n',
  () => '[shell_environment_policy]\ninherit = "core"\nset = { PATH = "/bin", N = 1, MINE = "m" }\nexclude = ["AWS_*"]\n',
  () => 'model = ""\nmodel_provider = "openai"\n[mcp_servers]\nbad = 5\n"10" = { command = "ten", cwd = 7 }\nwhen = { url = 1979-05-27T07:32:00Z }\narr = [1]\n',
  () => 'model = "gpt-5"\nmodel_provider = 4\n[mcp_servers.web]\nurl = "https://w"\nhttp_headers = { A = "b", N = 2 }\ncwd = "/srv"\nenabled_tools = ["a"]\ndisabled_tools = ["b"]\n\n[mcp_servers.empty]\nurl = ""\nhttp_headers = { N = 2 }\nenv = { K = "v" }\n',
  () => '[mcp_servers]\none.command = "old"\nmine.command = "m"\ntwo = { url = "https://old", bearer_token_env_var = "TOK" }\n',
  () => 'model = "o4"\n[shell_environment_policy]\nset = "x"\n[permissions.dev]\nfilesystem = "x"\n',
  () => 'when = 2024-01-02\n[shell_environment_policy.set]\nD = 1979-05-27\n',
  () => "not = [toml",
  () => "",
  () => "   \n",
];
const HOOK_DOCS = [
  () => JSON.stringify({ hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "mine.sh" }] }], Stop: [{ hooks: [{ type: "command", command: "done" }] }] } }, null, 2),
  () => '{\n  // user hooks\n  "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": "hi" }] }] },\n  "other": 1\n}\n',
  () => JSON.stringify({ hooks: "x" }),
  () => "{ bad",
  () => JSON.stringify([1]),
];
const AGENT_TEXTS = ['name = "helper"\ndescription = "Helps"\nmodel = "o3"\ndeveloper_instructions = "You help."\n', "Plain agent body\n", "name = [bad\n", "", "---\nname: md\n---\nBody\n"];

function treeOps() {
  const ops = [];
  for (const c of ["AGENTS.md", ".codex/AGENTS.md", "Agents.md"]) if (chance(0.4)) ops.push(["file", c, pick(["# Instructions\n", "", "Use tabs.\n"])]);
  for (const root of [".agents/skills", ".codex/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta", "gamma"]);
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: From ${root}\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  for (let i = 0; i < int(3); i++) ops.push(["file", `.codex/agents/${pick(["a", "b"])}${i}${pick([".md", ".toml"])}`, pick(AGENT_TEXTS)]);
  for (let i = 0; i < int(3); i++) ops.push(["file", `.codex/prompts/${pick(["deploy", "review"])}${i}${pick([".md", ".txt", ".MD"])}`, pick(["Run it.\n", "", "---\ndescription: D\n---\nBody\n"])]);
  if (chance(0.1)) ops.push(["dir", ".codex/prompts/dir.md"]);
  if (chance(0.4)) ops.push(["file", ".codex/hooks.json", pick(HOOK_DOCS)()]);
  if (chance(0.6)) ops.push(["file", CONFIG, pick(CONFIG_DOCS)()]);
  if (chance(0.1)) ops.push(["dir", CONFIG]);
  return ops;
}

const FS = "filesystem:";
const NET = "network:";
function resources(target) {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) add({ type: "instruction", name: `i${i}`, content: pick(["# Do this\n", "Second", ""]), source: pick(["", "AGENTS.md", "CLAUDE.md", "~/.codex/AGENTS.md"]), metadata: {} });
  for (let i = 0; i < int(3); i++) add({ type: "rule", name: pick(["style", "tests", ""]), content: pick(["Use tabs.", ""]), metadata: {} });
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), source: pick([`.agents/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    add({ type: "agent", name: pick(["helper", "planner"]) + i, content: pick(["You help.", 'name = "x"\ndeveloper_instructions = "Live"']), description: pick(["", "Agent desc"]), metadata: pick([{}, { model: "o3", tools: ["Read"] }, { color: "blue" }]) });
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
      ]),
    });
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.05) ? pick([null, "str"]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx", cwd: "/w", enabled_tools: ["a"], disabled_tools: ["b"] },
      { transport: "stdio", command: "", args: [], env: {}, cwd: "" },
      { transport: "stdio", command: "c", args: "ab", env: "x" },
      { transport: "stdio", command: "c", args: { length: 2 }, env: ["e"] },
      { transport: "stdio", command: "c", args: { length: 0 }, enabled_tools: [] },
      { transport: "http", url: "https://h", headers: { A: "b" } },
      { transport: "http", headers: {} },
      { transport: "http", url: "https://a", headers: [], disabled_tools: "x" },
      { url: "https://u", command: "ignored" },
      { transport: "sse", url: "" },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "mine", "__proto__"]), content: "", source: pick([CONFIG, `~/${CONFIG}`, "", ".mcp.json"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["codex"], ["claude-code"]]);
    add(r);
  }
  for (let i = 0; i < int(4); i++) {
    const metadata = chance(0.06) ? pick([null, {}, { pattern: 5 }]) : {
      action: pick(["allow", "deny"]),
      pattern: pick([
        `${FS}dev:write:/tmp`, `${FS}dev:read:workspace:src`, `${FS}ci:deny:a:b:c`, `${FS}dev:deny:~/secret`,
        `${NET}dev:allow:example.com`, `${NET}ci:deny:evil.io`, `${NET}dev:allow:a:b`,
        "Bash(ls)", `${FS}nocolon`, `${FS}dev:only`, `${NET}`, `${FS}dev::`,
      ]),
    };
    add({ type: "permission", name: `p${i}`, content: "", metadata });
  }
  for (let i = 0; i < int(3); i++) {
    const metadata = chance(0.05) ? null : pick([{ key: "PATH", value: "/usr/bin" }, { key: "MINE", value: "x" }, { key: "N", value: 2 }, { value: "nokey" }, { key: 7, value: "seven" }, { key: "__proto__", value: "p" }]);
    add({ type: "env_var", name: `e${i}`, content: "", metadata });
  }
  for (let i = 0; i < int(2); i++) add({ type: "model_config", name: "default", content: "", metadata: chance(0.05) ? null : pick([{ model: "o3" }, { model: "gpt-5", provider: "openai" }, { model: "", provider: "" }, { provider: "x" }]) });
  return out.sort(() => rand() - 0.5);
}


const scenarios = [];
const nextRand = chainRand(0xc0dec);
for (let i = 0; i < 500; i++) {
  const tree = buildTree(treeOps());
  const s = new CodexSerializer();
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
// Question 2 in Codex: stdio servers HarnessTap wrote, then moved to http. Half the commands
// and args are edited by the user first: those stay; the untouched ones go.
const q2Rand = chainRand(0xc0de2);
const q2Pick = (xs) => xs[Math.floor(q2Rand() * xs.length)];
for (let i = 0; i < 150; i++) {
  const live = q2Pick(["", 'model = "o3"\n[mcp_servers.mine]\ncommand = "m"\nargs = ["--x"]\n', '[mcp_servers.one]\ncommand = "user"\n']);
  const tree = buildTree(live ? [["file", CONFIG, live]] : []);
  const s = new CodexSerializer();
  const names = ["one", "two", "three"].filter(() => q2Rand() < 0.7);
  const first = names.map((name, n) => ({ id: `q${n}`, type: "mcp_server", name, content: "", description: "", source: CONFIG, metadata: q2Pick([{ transport: "stdio", command: "npx", args: ["-y", name] }, { transport: "stdio", command: "uvx" }, { transport: "stdio", command: "npx", args: ["-y", name], env: { K: "v" } }]) }));
  const options = { target: "project", projectRoot: HOME };
  const call = { fn: "serialize", args: [first, HOME, options], ...(await capture(() => s.serialize(first, HOME, { ...options, surfaceWarnings: [] }))) };
  scenarios.push({ name: `q2-${i}`, tree, calls: [call] });
  const written = call.result?.find((f) => f.path === CONFIG);
  if (!written) continue;
  let content = written.content;
  for (const name of names) {
    const r = q2Rand();
    if (r < 0.25) content = content.replace(new RegExp(`(\\[mcp_servers\\.${name}\\]\\ncommand = ")(\\w+)`), "$1$2-mine");
    else if (r < 0.5) content = content.replace(new RegExp(`(\\[mcp_servers\\.${name}\\]\\ncommand = "\\w+"\\nargs = \\[)`), '$1"--mine", ');
  }
  const next = first.filter(() => q2Rand() < 0.9).map((r) => q2Rand() < 0.7 ? { ...r, metadata: { transport: "http", url: `https://${r.name}` } } : r);
  const records = { [CONFIG]: written.managedEntries ?? {} };
  const chainOptions = { ...options, managedEntryRecords: q2Rand() < 0.2 ? {} : records };
  const chainTree = buildTree([["file", CONFIG, content]]);
  const warnings = [];
  const chained = { fn: "serialize", args: [next, HOME, chainOptions], ...(await capture(() => s.serialize(next, HOME, { ...chainOptions, surfaceWarnings: warnings }))) };
  if (warnings.length) chained.warnings = warnings;
  scenarios.push({ name: `q2-${i}-chain`, tree: chainTree, calls: [chained] });
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/codex.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
