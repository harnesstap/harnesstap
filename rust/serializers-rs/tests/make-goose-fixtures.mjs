// Records src/platforms/goose.ts for tests/goose_fixtures.rs: scan, scanGlobal and serialize
// (project and global) over random trees the test rebuilds at the same HOME (project root
// and home root). Each serialize collects `surfaceWarnings`, recorded as `warnings`.
// `scanPluginSource` is not ported: each scenario records what it returns for every plugin
// package in the tree (`plugins`), and the test reads packages through those records.
// A call is marked `held` when it reads a config.yaml or profiles.yaml the port refuses
// (`.inf` or `.nan` spellings, a lone carriage return, or a shape listed below), or merges
// into one that reads an alias, and the
// port must then return a `Held:` error. A call marked `mayHold` must match or be held.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-goose-fixtures.mjs
import { chainRand, chainedCall } from "./chain-serialize.mjs";
import { mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { GooseSerializer } from "../../../src/platforms/goose.ts";
import { scanPluginSource } from "../../../src/services/plugin-source-import.ts";
import { parse, parseDocument, visit } from "yaml";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
// `scanPluginSource` stamps `importedAt`; the recorded imports and Goose's own call must agree.
Date.prototype.toISOString = () => "2026-01-01T00:00:00.000Z";
const HOME = "/tmp/ht-goose-fixture";

let seed = 0x6005e;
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

// Shapes the port refuses that the spelling checks below do not catch.
const HELD_DOCS = new Set([
  "? [a, b]\n: c\nextensions: {}\n",
  "? {k: v}\n: c\n",
]);

/** `has_non_finite_number` and the lone carriage return of yaml-rs, with the shapes above. */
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

const FULL = `# Goose config
GOOSE_PROVIDER: openai
GOOSE_MODEL: gpt-4o  # the model
extensions:
  developer:
    type: builtin
    name: developer
    enabled: true
    timeout: 300
  keep:
    type: stdio
    name: keep
    cmd: npx
    args:
      - -y
      - keep-server
    envs:
      A: "1"
    env_keys:
      - A
    enabled: false
    timeout: 60
  web:
    type: sse
    uri: https://w
  one:
    type: streamable_http
    uri: https://o
    headers:
      Authorization: Bearer t
`;

const CONFIG_DOCS = [
  () => FULL,
  () => FULL.replace(/\n/g, "\r\n"),
  () => "extensions: {}\n",
  () => "extensions:\n  dev:\n    type: builtin\n    cmd: not-imported\n  plat:\n    type: platform\n    uri: https://not-imported\n  one:\n    type: stdio\n    cmd: imported\n",
  () => "extensions:\n  one:\n    cmd: python\n    args: [-m, srv]\n    env_keys: [X]\n",
  () => "# mine\nextensions:\n  two:   # keep this\n    type: custom\n    cmd: run\n  three:\n    type: custom\n    uri: https://three\n  four:\n    type: ~\n    cmd: four\n  five:\n    type: custom\n",
  () => "",
  () => "# only a comment\n",
  () => "~\n",
  () => "[]\n",
  () => "- a\n",
  () => "scalar\n",
  () => "{ not: [closed\n",
  () => "a: 1\na: 2\n",
  () => "a: 1\n---\nb: 2\n",
  () => "extensions: ab\n",
  () => "extensions: [x, {cmd: y}]\n",
  () => "extensions:\n  nul: null\n  num: 5\n  \"10\": {cmd: ten}\n  __proto__: {cmd: proto}\n  after: {cmd: late, envs: [1]}\n",
  () => "extensions: {two: {cmd: c, args: [a]}, one: {uri: https://flow}}\n",
  () => "base: &b\n  cmd: x\n  args: [b]\nextensions:\n  two: *b\n  keep: *b\n",
  () => "base: &b\n  cmd: x\n  args: &a [b]\nextensions:\n  two: *b\n  keep: *b\n  one:\n    cmd: y\n    args: *a\n",
  () => "extensions: &e\n  one: {cmd: a}\n  keep: {cmd: k}\nbackup: *e\n",
  () => "common: &env {A: '1'}\nextensions:\n  one:\n    type: stdio\n    cmd: npx\n    envs: *env\n  two:\n    cmd: t\n    envs: *env\n    env_keys: &k [A]\n  keep:\n    env_keys: *k\n",
  () => "# mine\nextensions:\n  one: &one\n    type: stdio\n    cmd: npx\n    args: [-y, pkg]  # pinned\n  copy: *one\n# trailing\n",
  () => "extensions:\n  two: &t {uri: https://x, cmd: c, args: &aa [1]}\n  other: {args: *aa}\n  three: *t\n",
  () => "list:\n  - &x {cmd: a, envs: {Z: z}}\n  - *x\nextensions:\n  one: *x\n  two: *x\n",
  () => "s: &s {k: 1}\nmany: [*s, *s, *s, *s, *s, *s, *s, *s, *s, *s]\nextensions:\n  one: {cmd: z}\n  keep: *s\n",
  () => "a: &a [*a]\nextensions: {}\n",
  () => "x: &x {q: 1}\nextensions:\n  one: {cmd: a, envs: {A: *x, B: [*x]}, args: [*x]}\n  two: {uri: https://t, cmd: b, args: [*x, [*x]]}\n  \"10\": [*x]\nkeep: *x\n",
  () => "l: &l [a, {b: 1}]\nextensions: *l\n",
  () => "l: &l [a, {b: 1}]\nextensions:\n  two: *l\n  one: *l\n  keep: *l\n",
  () => "c: &c [x, [y]]\nextensions:\n  two: {uri: https://x, cmd: c, args: *c}\n  one: {cmd: o, args: *c}\nkeep: *c\n",
  () => "tmpl: &tm\n  one: {cmd: a}\n  two:\n    cmd: b\n    args: [x]\nextensions: *tm\n",
  () => "GOOSE_MODE: auto\nextensions:\n  one:\n    type: stdio\n    cmd: |\n      multi\n      line\n    description: >\n      folded\n  keep:\n    cmd: k\n    envs: {B: '2'}\n    env_keys: null\n",
  () => "extensions:\n  one:\n    type: stdio\n    cmd: npx\n    args: [-y, pkg]\n    timeout: .inf\n",
  () => "x: -.Inf\nextensions: {}\n",
  () => "extensions:\n  one: {cmd: .nan}\n",
  () => "a: 1\rb: 2\n",
  () => "? [a, b]\n: c\nextensions: {}\n",
  () => "? {k: v}\n: c\n",
  () => "extensions:\n  one:\n    type: stdio\n    cmd: npx\n    args: [-y, pkg]\n    envs: {T: t}\n    env_keys: [T]\n    enabled: true\n    description: ''\n    timeout: 300\n    name: one\n",
  () => "extensions:\n  two:\n    name: two\n    type: streamable_http\n    uri: https://moved\n    cmd: npx\n    args:\n      - -y\n      - pkg\n",
];

const MANIFEST = (name) => JSON.stringify({ name, version: "1.0.0", description: `Plugin ${name}` });
const HOOKS_JSON = JSON.stringify({ hooks: { PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "check.sh" }] }] } });

function treeOps() {
  const ops = [];
  if (chance(0.5)) ops.push(["file", "AGENTS.md", pick(["# Instructions\n", "", "Use tabs.\n"])]);
  if (chance(0.5)) ops.push(["file", ".goosehints", pick(["Root hints\n", ""])]);
  for (const dir of ["sub", "sub/deep", "node_modules/pkg", ".hidden", "target", "a-b/c"]) {
    if (chance(0.25)) ops.push(["file", `${dir}/.goosehints`, `Hints in ${dir}\n`]);
  }
  if (chance(0.05)) ops.push(["file", ".goosehints/.goosehints", "Hints in a folder named .goosehints\n"]);
  if (chance(0.3)) ops.push(["file", ".config/goose/.goosehints", pick(["Home hints\n", ""])]);
  for (const root of [".agents/skills", ".goose/skills"]) {
    for (let i = 0; i < int(3); i++) {
      const name = pick(["alpha", "beta"]);
      ops.push(["file", `${root}/${name}/SKILL.md`, pick([`---\nname: ${name}\ndescription: From ${root}\n---\nBody\n`, "# No fm\n"])]);
    }
  }
  for (let i = 0; i < int(4); i++) {
    const name = pick(["build", "test", "deploy"]);
    ops.push(["file", `recipes/${name}.${pick(["yaml", "yml", "txt", "yaml.bak"])}`, pick([`  title: ${name}\nprompt: Run ${name}\n`, "", "   \n"])]);
  }
  for (let i = 0; i < int(3); i++) {
    const name = pick(["lint-kit", "tools", ".dot", "broken", "hooks-only"]);
    const dir = `.agents/plugins/${name}`;
    if (name === "broken") ops.push(["file", `${dir}/plugin.json`, "{ nope"]);
    else if (name === "hooks-only") ops.push(["file", `${dir}/hooks/hooks.json`, pick([HOOKS_JSON, "{}", "not json"])]);
    else {
      ops.push(["file", `${dir}/${pick(["plugin.json", ".claude-plugin/plugin.json"])}`, MANIFEST(name)]);
      if (chance(0.6)) ops.push(["file", `${dir}/skills/s-${name}/SKILL.md`, `---\nname: s-${name}\ndescription: d\n---\nSkill\n`]);
      if (chance(0.5)) ops.push(["file", `${dir}/hooks/hooks.json`, HOOKS_JSON]);
      if (chance(0.3)) ops.push(["file", `${dir}/commands/c.md`, "Run\n"]);
    }
  }
  if (chance(0.1)) ops.push(["file", ".agents/plugins/loose.txt", "not a plugin"]);
  for (const m of [".config/goose/config.yaml", ".config/goose/profiles.yaml"]) if (chance(0.6)) ops.push(["file", m, pick(CONFIG_DOCS)()]);
  return ops;
}

/** What `scanPluginSource` returns for each plugin package Goose would read in the tree. */
async function pluginRecords() {
  const out = {};
  const dir = join(HOME, ".agents", "plugins");
  let entries = [];
  try {
    entries = readdirSync(dir);
  } catch {
    return out;
  }
  for (const entry of entries) {
    const root = join(dir, entry);
    try {
      if (!statSync(root).isDirectory()) continue;
    } catch {
      continue;
    }
    try {
      out[root] = { imports: JSON.parse(JSON.stringify(await scanPluginSource(root))) };
    } catch {
      out[root] = { thrown: true };
    }
  }
  return out;
}

function resources() {
  const out = [];
  let n = 0;
  const add = (r) => out.push({ id: `r${n++}`, description: "", source: "", ...r });
  for (let i = 0; i < int(4); i++) {
    add({ type: "instruction", name: pick(["agents-instructions", "goosehints", "goosehints:sub", "other", "goose-instructions:x"]), content: pick(["# Do this\n", "Second", ""]), source: pick(["", "AGENTS.md", ".goosehints", "sub/.goosehints", "notes/x.md", "CLAUDE.md"]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    const name = pick(["alpha", "skill-x"]);
    add({ type: "skill", name, content: pick([`---\nname: ${name}\n---\nSkill\n`, "Plain\n"]), source: pick([`.agents/skills/${name}/SKILL.md`, ""]), metadata: {} });
  }
  for (let i = 0; i < int(3); i++) {
    add({ type: "command", name: pick(["build", "test"]) + i, content: pick(["prompt: Run it\n", "title: t\n"]), source: pick(["", "recipes/build.yml", "recipes/test.yaml", "build.yml", "x"]), metadata: { recipe: true } });
    if (chance(0.05)) delete out[out.length - 1].source;
  }
  if (chance(0.4)) for (let i = 0; i < 1 + int(3); i++) add({ type: "hook", name: pick(["lint", "stop"]) + i, content: "", metadata: pick([{ event: "PreToolUse", script: "lint.sh", matcher: "Bash" }, { event: "Stop", script: "stop.sh", timeout: 9 }, { event: "SessionEnd", script: "end.sh", requires_plugin_root: true }]) });
  for (let i = 0; i < int(5); i++) {
    const metadata = chance(0.05) ? pick([null, "str", 0]) : pick([
      { transport: "stdio", command: "npx", args: ["-y", "pkg"], env: { T: "t" } },
      { transport: "stdio", command: "uvx" },
      { transport: "stdio", command: "", args: ["only"] },
      { transport: "stdio", command: null, args: null, env: null },
      { transport: "stdio", env: "ab" },
      { transport: "stdio", env: ["x", "y"] },
      { transport: "stdio", env: 5 },
      { transport: "http", url: "https://s" },
      { transport: "http" },
      { transport: "http", url: null },
      { transport: "sse", url: "https://sse" },
      { url: "https://u", env: { X: "x" } },
      { transport: "stdio", command: ["a", "b"], args: "s" },
      { transport: "stdio", command: "n", args: [["n"], { q: 1 }], env: { A: { q: 1 }, B: [1] } },
    ]);
    const r = { type: "mcp_server", name: pick(["one", "two", "10", "__proto__", "keep", "developer"]), content: "", source: pick(["~/.config/goose/config.yaml", ".config/goose/config.yaml", "", ".mcp.json"]), metadata };
    if (metadata && typeof metadata === "object" && chance(0.15)) metadata.harness_scope = pick([["goose"], ["claude-code"]]);
    add(r);
  }
  return out.sort(() => rand() - 0.5);
}

const YAML_EDITS = [
  [/cmd: npx/, "cmd: npx-mine"],
  [/- -y/, "- -y\n      - --mine"],
  [/extensions:/, "# my note\nextensions:"],
];

function configText(tree, path) {
  const op = tree.find((o) => o[1] === path);
  return op ? op[2] : undefined;
}

function scanHeld(tree) {
  return [".config/goose/config.yaml", ".config/goose/profiles.yaml"].some((p) => {
    const text = configText(tree, p);
    return text !== undefined && (portRefuses(text) || circularAlias(text));
  });
}

/** A document whose value is circular (an alias inside the node it names). */
function circularAlias(text) {
  try {
    const value = parse(text);
    JSON.stringify(value);
    return false;
  } catch (e) {
    return /circular/i.test(String(e?.message));
  }
}

/** A mapping document that reads an alias. */
function mergesAlias(text) {
  try {
    const doc = parseDocument(text);
    if (doc.errors.length > 0) return false;
    const value = doc.toJS();
    if (!value || typeof value !== "object" || Array.isArray(value)) return false;
    let found = false;
    visit(doc, { Alias() { found = true; return visit.BREAK; } });
    return found;
  } catch {
    return false;
  }
}

async function serializeCall(s, tree, rs, options) {
  const warnings = [];
  const call = { fn: "serialize", args: [rs, HOME, options], ...(await capture(() => s.serialize(rs, HOME, { ...options, surfaceWarnings: warnings }))) };
  if (warnings.length) call.warnings = warnings;
  const configPath = ".config/goose/config.yaml";
  const text = configText(tree, configPath);
  const touched = (call.result ?? []).some((f) => f.path === configPath) || warnings.some((w) => w.path === configPath);
  if (text && portRefuses(text) && touched) call.held = true;
  // A circular value: the port refuses to read it, and the original only reads it to merge servers.
  if (text && circularAlias(text) && (touched || /circular/.test(call.error ?? ""))) call.held = true;
  if (!call.held && text && touched && mergesAlias(text)) call.aliased = true;
  // The port may also hold a CRLF file its editor refuses.
  if (!call.held && text && touched && text.includes("\r\n")) call.mayHold = true;
  // An http server with no url merged into a live entry: the original's entry holds
  // `uri: undefined` (counted for the test's floor).
  const urlless = rs.some((r) => r.type === "mcp_server" && r.metadata?.transport === "http" && r.metadata.url == null);
  if (!call.held && text && touched && urlless) call.urlless = true;
  return call;
}

const scenarios = [];
const nextRand = chainRand(0x6005e1);
for (let i = 0; i < 500; i++) {
  const tree = buildTree(treeOps());
  const plugins = await pluginRecords();
  const s = new GooseSerializer();
  const calls = [];
  const pendingChains = [];
  for (const fn of ["scan", "scanGlobal"]) {
    const call = { fn, args: [HOME], ...(await capture(() => s[fn](HOME))) };
    if (scanHeld(tree)) call.held = true;
    calls.push(call);
  }
  for (const target of ["project", "global"]) {
    for (let k = 0; k < 2; k++) {
      const rs = resources();
      const options = { target, projectRoot: HOME };
      const call = await serializeCall(s, tree, rs, options);
      calls.push(call);
      if (call.result && !call.held) {
        const next = chainedCall(tree, call.result, rs, options, nextRand);
        if (next) {
          next.ops = next.ops.map((op) => {
            if (op[1] !== ".config/goose/config.yaml" || !chance(0.4)) return op;
            const [from, to] = pick(YAML_EDITS);
            return [op[0], op[1], op[2].replace(from, to)];
          });
          pendingChains.push({ target, ...next });
        }
      }
    }
  }
  scenarios.push({ name: `tree-${i}`, tree, plugins, calls });
  for (const [n, next] of pendingChains.entries()) {
    const chainTree = buildTree(next.ops);
    const chainPlugins = await pluginRecords();
    const call = await serializeCall(s, chainTree, next.resources, next.options);
    scenarios.push({ name: `tree-${i}-chain-${next.target}-${n}`, tree: chainTree, plugins: chainPlugins, calls: [call] });
  }
}
// Every file with aliases against each server name and shape: one merge with no record, and
// for a stdio server a second merge that moves it to http with the first merge's record, so
// the original deletes the live `cmd` and `args`.
const ALIAS_METADATA = [
  { transport: "stdio", command: "n", args: [["n"], { q: 1 }], env: { A: { q: 1 }, B: [1] } },
  { transport: "stdio", command: "npx", args: ["-y", "pkg"] },
  { transport: "http", url: "https://s" },
  { transport: "http" },
];
const aliasDocs = CONFIG_DOCS.map((doc) => doc()).filter((t) => t.includes("&") && !circularAlias(t));
for (const [d, doc] of aliasDocs.entries()) {
  for (const name of ["one", "two", "10", "keep"]) {
    for (const [m, metadata] of ALIAS_METADATA.entries()) {
      const s = new GooseSerializer();
      const configPath = ".config/goose/config.yaml";
      const options = { target: "project", projectRoot: HOME };
      const tree = buildTree([["file", configPath, doc]]);
      const rs = [{ type: "mcp_server", name, content: "", source: configPath, metadata: structuredClone(metadata) }];
      const call = await serializeCall(s, tree, rs, options);
      scenarios.push({ name: `alias-${d}-${name}-${m}`, tree, plugins: await pluginRecords(), calls: [call] });
      const written = (call.result ?? []).find((f) => f.path === configPath);
      if (metadata.transport !== "stdio" || !written) continue;
      const chainTree = buildTree([["file", configPath, written.content]]);
      const http = [{ type: "mcp_server", name, content: "", source: configPath, metadata: { transport: "http", url: "https://moved" } }];
      const record = { [configPath]: written.managedEntries };
      const moved = await serializeCall(s, chainTree, http, { ...options, managedEntryRecords: record });
      scenarios.push({ name: `alias-${d}-${name}-${m}-moved`, tree: chainTree, plugins: await pluginRecords(), calls: [moved] });
    }
  }
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/goose.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const stats = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.held ? "HELD" : c.mayHold ? "may hold" : c.error ? c.error.slice(0, 70) : c.warnings ? "warned" : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(scenarios.length, total, stats);
