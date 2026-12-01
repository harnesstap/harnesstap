// Records src/platforms/deepseek-harness.ts for tests/deepseek_harness_fixtures.rs: scan,
// scanGlobal and serialize (project and global) over random trees the test rebuilds under the
// same ROOT, the home root being ROOT/home. Each call records the `DSH_HOME` it ran with
// (`env`, null when unset): unset, blank, inside the home, the home itself, and outside it.
// Each global serialize whose files were written is followed by a chained call over the tree
// with those files written in (sometimes edited by the user) and other resources, as the next
// apply sees it.
// A call is marked `held` when it scans a YAML file the port refuses (`.inf` or `.nan`
// spellings, a lone carriage return, or a shape listed below) or a package.json serde_json
// refuses, or merges into a cordis.patch.yml or settings.yaml that the port refuses, that reads
// an alias, or that the original fails to parse; the port must then return a `Held:` error. A call marked `mayHold` (a merge into
// a CRLF file the editor may refuse) must match or be held.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-deepseek-harness-fixtures.mjs
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { DeepSeekHarnessSerializer } from "../../../src/platforms/deepseek-harness.ts";
import { sanitizePresetId } from "../../../src/platforms/deepseek-harness-home.ts";
import { parse, parseDocument, visit } from "yaml";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const ROOT = "/tmp/ht-dsh-fixture";
const HOME = `${ROOT}/home`;

let seed = 0xd5e1;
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

const warn = console.warn;
async function capture(fn) {
  console.warn = () => {};
  try {
    const result = await fn();
    return { result: result === undefined ? null : JSON.parse(JSON.stringify(result)) };
  } catch (error) {
    return { error: `${error.name}: ${error.message}` };
  } finally {
    console.warn = warn;
  }
}

function buildTree(ops) {
  rmSync(ROOT, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  return ops.filter((op) => {
    try {
      mkdirSync(dirname(`${ROOT}/${op[1]}`), { recursive: true });
      writeFileSync(`${ROOT}/${op[1]}`, op[2]);
      return true;
    } catch {
      return false;
    }
  });
}

// Shapes the port refuses that the spelling checks below do not catch.
const HELD_DOCS = new Set(["? [a, b]\n: c\n", "- ? {k: v}\n  : c\n"]);

/** `unsupported_source` and the lone carriage return of yaml-rs, with the shapes above. */
function portRefuses(text) {
  if (HELD_DOCS.has(text)) return true;
  if (/\r(?!\n)/.test(text)) return true;
  const opens = " \t\n\r:,[{-?'\"";
  const closes = " \t\n\r,]}#'\"";
  for (const spelling of [".inf", ".Inf", ".INF", ".nan", ".NaN", ".NAN"]) {
    let at = text.indexOf(spelling);
    while (at !== -1) {
      let before = at;
      if (before > 0 && "+-".includes(text[before - 1])) before -= 1;
      const after = at + spelling.length;
      if ((before === 0 || opens.includes(text[before - 1])) && (after >= text.length || closes.includes(text[after]))) return true;
      at = text.indexOf(spelling, at + 1);
    }
  }
  return false;
}

function readsAlias(text) {
  try {
    const doc = parseDocument(text);
    let found = false;
    visit(doc, { Alias() { found = true; return visit.BREAK; } });
    return found;
  } catch {
    return false;
  }
}

function parses(text) {
  try {
    parse(text);
    return true;
  } catch {
    return false;
  }
}

const CORDIS_DOCS = [
  "",
  "   \n",
  "# only a comment\n",
  "[]\n",
  "~\n",
  "a: 1\n",
  "scalar\n",
  "- insert:\n    - id: mine\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config:\n        serverName: mine\n        transport: stdio\n        command: npx\n",
  "# my patches\n- insert:\n    - id: harnesstap-mcp-old\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config: {serverName: old, transport: stdio, command: old}\n    - id: mine  # keep me\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config: {serverName: mine, transport: streamable-http, url: \"https://m\", headers: {A: b, N: 1}}\n- remove: some-id\n",
  "- insert:\n    - id: harnesstap-hooks-claude-code\n      name: \"@deepseek-ai/dsh-hooks-claude-code\"\n      config:\n        configPath: /old/hooks/harnesstap.json\n",
  "- insert: []\n- insert: notalist\n- 5\n- null\n- insert:\n    - 7\n    - {id: 5}\n    - {id: harnesstap-x}\n",
  "- insert:\n  - id: mine\n    name: other-plugin\n    config:\n      text: has spaces here\n      list: [a b, c]\n",
  "- insert:\n    - id: harnesstap-mcp-a\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config: {serverName: a, transport: stdio, args: [x, 1, y], env: {K: v, \"10\": n, __proto__: p}}\n",
  "- {insert: [{id: mine, name: \"@deepseek-ai/dsh-mcp-client\", config: {serverName: \"\"}}]}\n",
  "- insert:\n    - name: \"@deepseek-ai/dsh-mcp-client\"\n      config: {serverName: deep, transport: weird}\n  extra: {insert: [{name: \"@deepseek-ai/dsh-mcp-client\", config: {serverName: nested}}]}\n",
  "- &op\n  insert:\n    - id: mine\n      name: x\n- *op\n",
  "- insert:\n    - id: harnesstap-mcp-a\n      name: \"@deepseek-ai/dsh-mcp-client\"\n      config: {serverName: a, timeout: .inf}\n",
  "- { not: [closed\n",
  "a: 1\na: 2\n",
  "- a\n---\n- b\n",
  "- insert:\r\n    - id: mine\r\n      name: x\r\n",
  "- insert:\n    - id: mine\n      name: x\r- y\n",
  "- ? {k: v}\n  : c\n",
];

const SETTINGS_DOCS = [
  "",
  "  \n",
  "# settings\nagent-default-model:\n  provider: openai  # mine\n  model: gpt-4o\n  temperature: 0.2\npermission:\n  defaultPreset: read-only\n  extra: true\ntheme: dark\n",
  "agent-default-model: deepseek-chat\npermission: 5\n",
  "agent-default-model:\n  model: 5\npermission:\n  defaultPreset: 7\n",
  "agent-default-model:\n  provider: x\n",
  "[]\n",
  "~\n",
  "just text\n",
  "theme: has spaces\nlist:\n  - a b\n",
  "base: &b {provider: p, model: m}\nagent-default-model: *b\n",
  "a: .nan\n",
  "{ broken\n",
  "a: 1\na: 2\n",
  "agent-default-model:\r\n  model: crlf\r\n",
  "\"10\": ten\n__proto__: {x: 1}\nagent-default-model: {model: m, provider: null}\n",
];

const PRESETS = [
  ["preset.yml", "description: Reviews code\n"],
  ["preset.yml", "description: 5\n"],
  ["preset.yml", "- not a map\n"],
  ["preset.yml", "description: [unclosed\n"],
  ["preset.yml", ""],
  ["preset.yml", "description: .inf\n"],
  ["agent.cordis.yml", "- id: persona\n  name: \"@deepseek-ai/dsh-persona\"\n  config:\n    text: You review code.\n    complete: false\n"],
  ["agent.cordis.yml", "- id: other\n  name: x\n- name: \"@deepseek-ai/dsh-persona\"\n  config: {text: 5}\n- name: \"@deepseek-ai/dsh-persona\"\n  config: {text: second}\n"],
  ["agent.cordis.yml", "{ broken\n"],
  ["agent.cordis.yml", "a: map\n"],
  ["agent.cordis.yml", ""],
  ["agent.cordis.yml", "- name: \"@deepseek-ai/dsh-persona\"\n  config: {text: .NaN}\n"],
];

const PACKAGES = [
  (name) => JSON.stringify({ name, version: "1.0.0", description: `Plugin ${name}`, dsh: { bundle: { patch: "patch.yml" } } }),
  (name) => JSON.stringify({ name, dsh: { bundle: { patch: "p" } } }),
  (name) => JSON.stringify({ name, description: null, dsh: { bundle: { patch: "p" } } }),
  (name) => JSON.stringify({ name, description: 5, dsh: { bundle: { patch: "p" } } }),
  (name) => JSON.stringify({ name, description: { a: 1 }, dsh: { bundle: { patch: "p" } } }),
  (name) => JSON.stringify({ name, dsh: { bundle: { patch: 5 } } }),
  (name) => JSON.stringify({ name, dsh: "x" }),
  () => JSON.stringify({ name: "", dsh: { bundle: { patch: "p" } } }),
  () => JSON.stringify({ name: 5, dsh: { bundle: { patch: "p" } } }),
  () => JSON.stringify(["array"]),
  () => "null",
  () => "{ nope",
  () => "\ufeff{}",
  (name) => `{"name":"${name}","dsh":{"bundle":{"patch":"p"}},"description":"x","description":"last"}`,
];
const SERDE_REFUSED = [
  (name) => `{"name":"${name}","dsh":{"bundle":{"patch":"p"}},"description":"\\ud800"}`,
  (name) => `{"name":"${name}","dsh":{"bundle":{"patch":"p"}},"description":1e400}`,
];

const SKILL = (name, where) => pick([`---\nname: ${name}\ndescription: From ${where}\n---\nBody\n`, "# No fm\n"]);
const HOOKS_JSON = JSON.stringify({ hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "check.sh" }] }] } });

/** Tree ops under ROOT for a `.dsh` home at `dsh` (relative to ROOT); `refused` collects files the port refuses to read. */
function treeOps(dsh) {
  const ops = [];
  const refused = [];
  for (const f of ["AGENTS.md", "CLAUDE.md", "AGENTS.local.md", "CLAUDE.local.md"]) {
    if (chance(0.4)) ops.push(["file", `home/${f}`, pick(["# Instructions\n", "  # Instructions  \n", "", "   \n", "Other\n"])]);
  }
  for (const root of [".dsh/skills", ".agents/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta"]);
      ops.push(["file", `home/${root}/${name}/SKILL.md`, SKILL(name, root)]);
    }
  }
  for (const f of ["a.json", "b.json", "c.txt", "bad.json"]) {
    if (chance(0.3)) ops.push(["file", `home/.dsh/hooks/${f}`, f === "bad.json" ? "{ nope" : HOOKS_JSON]);
  }
  if (chance(0.6)) ops.push(["file", `${dsh}/AGENTS.md`, pick(["# Home rules\n", "", "  \n"])]);
  for (let i = 0; i < int(3); i++) {
    const name = pick(["gamma", "delta"]);
    ops.push(["file", `${dsh}/skills/${name}/SKILL.md`, SKILL(name, "home")]);
  }
  if (chance(0.3)) ops.push(["file", `${dsh}/hooks/${pick(["h.json", "h.txt"])}`, HOOKS_JSON]);
  if (chance(0.6)) {
    const text = pick(CORDIS_DOCS);
    ops.push(["file", `${dsh}/cordis.patch.yml`, text]);
    if (text && portRefuses(text)) refused.push("cordis");
  }
  if (chance(0.6)) {
    const text = pick(SETTINGS_DOCS);
    ops.push(["file", `${dsh}/settings.yaml`, text]);
    if (text && portRefuses(text)) refused.push("settings");
  }
  for (let i = 0; i < int(3); i++) {
    const id = pick(["reviewer", "writer", "My Agent"]);
    for (const [file, text] of [pick(PRESETS), pick(PRESETS)]) {
      ops.push(["file", `${dsh}/.agent-presets/${id}/${file}`, text]);
      if (text && portRefuses(text)) refused.push("preset");
    }
  }
  if (chance(0.1)) ops.push(["file", `${dsh}/.agent-presets/loose.yml`, "description: not a dir\n"]);
  for (let i = 0; i < int(4); i++) {
    const name = pick(["dsh-kit", "@scope/tools", "@scope/.hidden", ".cache", "plain"]);
    const make = chance(0.04) ? pick(SERDE_REFUSED) : pick(PACKAGES);
    if (SERDE_REFUSED.includes(make) && !name.includes("/.") && !name.startsWith(".")) refused.push("package");
    ops.push(["file", `${dsh}/profiles/web/node_modules/${name}/package.json`, make(name)]);
  }
  if (chance(0.05)) ops.push(["file", `${dsh}/profiles/web/node_modules/@scope/file.txt`, "x"]);
  return { ops, refused };
}

function resources() {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(3); i++) {
    add({ type: "instruction", name: pick(["deepseek-harness-instructions", "CLAUDE-instructions"]), content: pick(["# Do this\n", "Second", "", null, 5]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), source: pick([`.dsh/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  if (chance(0.4)) for (let i = 0; i < 1 + int(3); i++) add({ type: "hook", name: pick(["lint", "stop"]) + i, content: "", metadata: pick([{ event: "PreToolUse", script: "lint.sh", matcher: "Bash" }, { event: "Stop", script: "stop.sh", timeout: 9 }, { event: "SessionEnd", script: "end.sh", requires_plugin_root: true }]) });
  for (let i = 0; i < int(5); i++) {
    const metadata = chance(0.04) ? pick([null, "str", 0, undefined]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx" },
      { transport: "stdio", command: "", args: [] , env: {} },
      { transport: "stdio", command: null, args: null, env: null },
      { transport: "stdio", env: "ab", args: "s" },
      { transport: "stdio", args: { length: 2 } },
      { transport: "stdio", args: { length: [3] } },
      { transport: "stdio", args: { length: 0 } },
      { transport: "http", url: "https://s", headers: { Authorization: "Bearer t" } },
      { transport: "http", headers: {} },
      { transport: "http", url: null },
      { transport: "sse", url: "https://sse" },
      { url: "https://u", env: { X: "x" } },
      { transport: "stdio", command: "run with spaces", args: ["a b", "c"] },
    ]);
    const name = pick(["one", "two", "10", "has space", "x".repeat(33), "ok_name-1", "__proto__", 7]);
    const r = { type: "mcp_server", name, content: "", source: pick(["~/.dsh/cordis.patch.yml", ".mcp.json", ""]), metadata };
    if (metadata === undefined) delete r.metadata;
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["deepseek-harness"], ["claude-code"]]);
    add(r);
  }
  if (chance(0.4)) {
    const metadata = pick([{ model: "deepseek-chat" }, { model: "m", provider: "openai" }, { model: "m", provider: null }, { provider: "p" }, {}, null, { model: "has space" }]);
    const r = { type: "model_config", name: "default", content: "", metadata };
    if (chance(0.03)) delete r.metadata;
    add(r);
  }
  for (let i = 0; i < int(3); i++) {
    const metadata = chance(0.05) ? null : { action: "allow", pattern: pick(["workspace-write", "danger-full-access", "read-only", 5]) };
    add({ type: "permission", name: `p${i}`, content: "", metadata });
  }
  for (let i = 0; i < int(3); i++) {
    const name = chance(0.04) ? pick([5, null]) : pick(["Reviewer", "reviewer", "My Agent!", "", "!!!", "ÉCRIVAIN", "a--b"]);
    const r = { type: "agent", name, content: pick(["You review.", "multi\nline persona", ""]), metadata: {} };
    const description = chance(0.04) ? pick([{ a: 1 }, ["x"], [], {}, { k: ["w ".repeat(45)] }, [{ a: "b" }, "c"]]) : pick(["Reviews code", "", undefined, null, 0]);
    if (description === undefined) delete r.description;
    else r.description = description;
    if (chance(0.05)) delete r.content;
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}

const ENVS = [
  [null, ".dsh"],
  [null, ".dsh"],
  [null, ".dsh"],
  ["", ".dsh"],
  ["   ", ".dsh"],
  [`${HOME}/custom`, "custom"],
  [` ${HOME}/custom `, "custom"],
  [HOME, ""],
  [`${ROOT}/outside`, "../outside"],
  [`${HOME}/..dsh`, "..dsh"],
];

function setEnv(env) {
  if (env === null) delete process.env.DSH_HOME;
  else process.env.DSH_HOME = env;
}

/** The text a path holds once the tree is built (a later op overwrites an earlier one). */
function textAt(tree, relToRoot) {
  const op = tree.findLast((o) => o[1] === relToRoot);
  return op ? op[2] : undefined;
}

/** Whether the port holds a scanGlobal over `tree` with its `.dsh` home at `dsh`. */
function scanGlobalHeld(tree, dsh) {
  const files = new Map(tree.map((op) => [op[1], op[2]]));
  for (const [path, text] of files) {
    if (!path.startsWith(`${dsh}/`)) continue;
    const rest = path.slice(dsh.length + 1);
    const yaml = rest === "cordis.patch.yml" || rest === "settings.yaml" || /^\.agent-presets\/[^/]+\/(preset|agent\.cordis)\.yml$/.test(rest);
    if (yaml && text && portRefuses(text)) return true;
    const pkg = /^profiles\/web\/node_modules\/((@[^/.][^/]*\/[^/.][^/]*)|([^/.@][^/]*))\/package\.json$/.test(rest);
    if (pkg && SERDE_REFUSED.some((make) => text === make(text.match(/"name":"([^"]*)"/)?.[1] ?? ""))) return true;
  }
  return false;
}

function serializeGlobalFlags(tree, dsh, rs, call) {
  const blank = (t) => t === undefined || t.trim().length === 0;
  const bad = (t) => !blank(t) && (portRefuses(t) || readsAlias(t) || !parses(t));
  const cordis = textAt(tree, `${dsh}/cordis.patch.yml`.replace(/^home\/\.\.\//, ""));
  const settings = textAt(tree, `${dsh}/settings.yaml`.replace(/^home\/\.\.\//, ""));
  const err = call.error ?? "";
  const flags = {};
  const reachedCordis = !/reading 'transport'/.test(err);
  if (reachedCordis && bad(cordis)) flags.held = true;
  const overlay = rs.some((r) => r.type === "model_config") || rs.some((r) => r.type === "permission" && ["workspace-write", "danger-full-access"].includes(r.metadata?.pattern));
  const reachedSettings = overlay && !flags.held && !/reading '(transport|pattern|model)'|cordis\.patch/.test(err);
  if (reachedSettings && bad(settings)) flags.held = true;
  const agents = new Map();
  for (const r of rs) if (r.type === "agent" && typeof r.name === "string") agents.set(sanitizePresetId(r.name), r);
  // A collection description is the preset's name too, written with an anchor (counted).
  if (!flags.held && call.result && [...agents.values()].some((r) => r.description && typeof r.description === "object")) flags.sharedDescription = true;
  // A default model with no model name merged into a live mapping: the port holds where its
  // editor and the original's may differ.
  const model = rs.find((r) => r.type === "model_config");
  let liveModel = false;
  try {
    const parsed = parse(settings ?? "");
    liveModel = parsed && typeof parsed === "object" && parsed["agent-default-model"] && typeof parsed["agent-default-model"] === "object" && !Array.isArray(parsed["agent-default-model"]);
  } catch {}
  if (!flags.held && reachedSettings && liveModel && model?.metadata && typeof model.metadata === "object" && model.metadata.model === undefined) flags.mayHold = true;
  if (!flags.held && ((reachedCordis && cordis?.includes("\r\n")) || (reachedSettings && settings?.includes("\r\n")))) flags.mayHold = true;
  return flags;
}

const USER_EDITS = [
  [/- insert:/, "# my note\n- insert:"],
  [/provider: deepseek/, "provider: deepseek  # keep"],
  [/^/, "- remove: user-op\n"],
  [/defaultPreset: /, "theme: dark\n  defaultPreset: "],
];

const scenarios = [];
for (let i = 0; i < 600; i++) {
  const [env, dshRel] = pick(ENVS);
  const dsh = dshRel === "" ? "home" : dshRel.startsWith("../") ? dshRel.slice(3) : `home/${dshRel}`;
  const { ops } = treeOps(dsh);
  const tree = buildTree(ops);
  setEnv(env);
  const s = new DeepSeekHarnessSerializer();
  const calls = [];
  const scan = { fn: "scan", env, args: [HOME], ...(await capture(() => s.scan(HOME))) };
  calls.push(scan);
  const global = { fn: "scanGlobal", env, args: [HOME], ...(await capture(() => s.scanGlobal(HOME))) };
  if (scanGlobalHeld(tree, dsh)) global.held = true;
  calls.push(global);
  const chains = [];
  for (const target of ["project", "global"]) {
    for (let k = 0; k < 2; k++) {
      const rs = resources();
      const options = { target, projectRoot: HOME };
      const call = { fn: "serialize", env, args: [rs, HOME, options], ...(await capture(() => s.serialize(rs, HOME, options))) };
      if (target === "global") Object.assign(call, serializeGlobalFlags(tree, dsh, rs, call));
      calls.push(call);
      if (target === "global" && call.result && !call.held && !call.mayHold) chains.push(call.result);
    }
  }
  scenarios.push({ name: `tree-${i}`, tree, calls });
  for (const [n, files] of chains.entries()) {
    const written = files.map((f) => {
      let content = f.content;
      if (chance(0.4) && /\.ya?ml$/.test(f.path)) {
        const [from, to] = pick(USER_EDITS);
        content = content.replace(from, to);
      }
      return ["file", relative(ROOT, join(HOME, f.path)), content];
    });
    const chainTree = buildTree([...tree.filter((op) => !written.some((w) => w[1] === op[1])), ...written]);
    setEnv(env);
    const rs = resources();
    const options = { target: "global", projectRoot: HOME };
    const call = { fn: "serialize", env, args: [rs, HOME, options], ...(await capture(() => s.serialize(rs, HOME, options))) };
    Object.assign(call, serializeGlobalFlags(chainTree, dsh, rs, call));
    scenarios.push({ name: `tree-${i}-chain-${n}`, tree: chainTree, calls: [call] });
  }
}
delete process.env.DSH_HOME;
// A held call's outcome is not compared (and may hold a lone surrogate JSON cannot carry).
for (const s of scenarios) for (const c of s.calls) if (c.held) { delete c.result; delete c.error; }
rmSync(ROOT, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/deepseek-harness.json", import.meta.url), `${JSON.stringify({ root: ROOT, home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.held ? "HELD" : c.mayHold ? "may hold" : c.error ? c.error.slice(0, 70) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
