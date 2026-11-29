// Records src/services/agent-bridge.ts for tests/agent_bridge_fixtures.rs: every export on
// generated Codex TOML and Markdown agents, library resources and import inputs. Results are
// kept in their JSON form (what the library stores). Run from the repo root under Node:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializer-services-rs/tests/make-agent-bridge-fixtures.mjs
import { writeFileSync } from "node:fs";
import * as bridge from "../../../src/services/agent-bridge.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

let seed = 0xa6e17;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
// A fresh copy each time: library JSON never shares an object between two fields (a shared one
// makes js-yaml write &ref anchors).
const pick = (xs) => structuredClone(xs[Math.floor(rand() * xs.length)]);
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

// TOML agents.
const TOML_VALUES = [
  '"Reviewer"', '""', "'literal'", '"""\nmulti\nline\n"""', "42", "-1.5", "true", "false", "1979-05-27T07:32:00Z",
  "1979-05-27", "07:32:00", "1979-05-27T07:32:00", '["a", "b"]', "[]", "{ x = 1 }", '"é😀"', "nan", "inf", "1e3",
];
const TOML_KEYS = ["name", "description", "model", "model_reasoning_effort", "sandbox_mode", "developer_instructions", "extra_key", "tools", "10", "2", "__proto__", "toString", "z"];
function tomlDoc() {
  const r = rand();
  if (r < 0.05) return pick(["", "not = [toml", "name = ", "= 1", "[a]\nname = \"x\"\n", "name = \"a\"\nname = \"b\"\n"]);
  const lines = [];
  if (chance(0.85)) lines.push(`name = ${pick(['"reviewer"', '"reviewer"', '"Agent X"', '""', "5", "true"])}`);
  const n = int(6);
  for (let i = 0; i < n; i++) {
    const k = pick(TOML_KEYS);
    if (k === "name" || lines.some((l) => l.startsWith(`${JSON.stringify(k)} =`) || l.startsWith(`${k} =`))) continue;
    const key = /^[A-Za-z_][\w-]*$/.test(k) ? k : JSON.stringify(k);
    lines.push(`${key} = ${pick(TOML_VALUES)}`);
  }
  if (chance(0.2)) lines.push(`[section]\nkey = ${pick(TOML_VALUES)}`);
  return `${lines.join("\n")}\n`;
}

// Markdown agents.
const MD_VALUES = [
  "Reviewer", "''", "", "~", "42", "true", "false", "yes", "2024-03-01", "2024-03-01T10:20:30Z", "[a, b]", "{x: 1}",
  "read-only", "workspace-write", "high", "\"quoted: colon\"", "!!binary aGk=", "é😀", "\n  - one\n  - two",
];
const MD_KEYS = ["name", "description", "model", "reasoning_effort", "effort", "sandbox_mode", "readonly", "is_background", "tools", "color", "10", "2", "__proto__", "toString", "constructor", "developer_instructions", "z"];
const BODIES = ["", "\n", "You review code.\n", "\n\n  Indented start.\n", "# Agent\n\nSteps.\n", "\u00a0nbsp start\n", "---\nname: inner\n---\ninner\n", "Body with --- inside\n"];
function mdDoc() {
  const r = rand();
  if (r < 0.06) return pick(["", "   \n\t", "---\nname: [bad\n---\nbody\n", "---\nname: x\nno close\n", "---\n~\n---\nbody\n", "---\nfoo\n---\nbody\n", "---\n- a\n- b\n---\nbody\n", "---\n---\n", "---json\n{\"name\": \"j\"}\n---\nbody\n", "--- not\nbody\n", "---\n42\n---\nbody\n", "---\n!!binary aGk=\n---\nbody\n", "---json\n5\n---\nbody\n", "---json\n\"ab\"\n---\nbody\n", "---json\nnull\n---\nbody\n"]);
  if (r < 0.2) return pick(BODIES.filter(Boolean)) + (chance(0.5) ? "More.\n" : "");
  const lines = [];
  const n = int(7);
  for (let i = 0; i < n; i++) {
    const k = pick(MD_KEYS);
    if (lines.some((l) => l.startsWith(`${JSON.stringify(k)}:`))) continue;
    lines.push(`${JSON.stringify(k)}: ${pick(MD_VALUES)}`);
  }
  return `---\n${lines.join("\n")}${lines.length ? "\n" : ""}---\n${pick(BODIES)}`;
}
const FILENAMES = ["reviewer.md", "reviewer.agent.md", "x.md.md", "a.agent.md.md", "noext", "", ".md", ".agent.md", "a.toml", "é.md"];

// Library agents (JSON metadata).
const META_VALUES = ["gpt-5", "", null, 5, 0, true, false, "read-only", "high", ["a"], { k: 1 }];
function extra() {
  const r = rand();
  if (r < 0.1) return pick(["ab", "", ["x", null], null, 5, true, {}]);
  const out = {};
  const n = int(5);
  for (let i = 0; i < n; i++) {
    const k = pick(["tools", "name", "description", "developer_instructions", "model", "readonly", "toString", "constructor", "hasOwnProperty", "10", "2", "color", "nested", "z"]);
    out[k] = pick(["x", "", null, 3, false, ["a", "b"], ["a", null], { deep: { er: 1 } }, "1979-05-27T07:32:00Z", { y: null }, []]);
  }
  return out;
}
function metadata() {
  if (chance(0.05)) return pick([null, "str", ["a"], 5]);
  const m = {};
  for (const k of ["model", "reasoning_effort", "sandbox_mode", "readonly", "is_background", "wire_format"]) {
    if (!chance(0.45)) continue;
    m[k] = k === "wire_format" ? pick(["codex-toml", "markdown-frontmatter", "markdown-body", "other", 5, null]) : pick(META_VALUES);
  }
  if (chance(0.5)) m.extra = extra();
  if (chance(0.05)) return JSON.parse(`{"__proto__": {"a": 1}, "model": "m"}`);
  return m;
}
const INSTRUCTIONS = ["You review code.\n", "", "  leading space\n", "---\nname: in\n---\nbody\n", "Line\r\nCRLF\r\n", "é😀\n", "\n\nTwo lines.\n"];
function agent() {
  return {
    name: pick(["reviewer", "Agent X", "", "a/b", "10"]),
    description: pick(["Reviews code", "", "Multi\nline", "quoted: colon"]),
    instructions: pick(INSTRUCTIONS),
    metadata: metadata(),
  };
}
function resource() {
  const r = rand();
  let content;
  if (r < 0.25) content = tomlDoc();
  else if (r < 0.5) content = mdDoc();
  else content = pick(INSTRUCTIONS);
  return { name: pick(["reviewer", "Agent X", ""]), description: pick(["Reviews", ""]), content, metadata: metadata() };
}
function input() {
  const r = rand();
  const content = r < 0.35 ? tomlDoc() : r < 0.75 ? mdDoc() : pick(INSTRUCTIONS);
  const out = { name: pick(["fallback", "", "x"]), content, source: pick(["agents/reviewer.toml", "agents/reviewer.md", "x.agent.md", "dir/", "", "plain", "a/b/c.md", "reviewer.toml.md"]) };
  if (chance(0.6)) out.description = pick(["Given", ""]);
  if (chance(0.6)) out.metadata = chance(0.3) ? pick([null, { wire_format: "codex-toml" }, { wire_format: "markdown-body" }, { wire_format: 5 }, { wire_format: true }, { wire_format: null }, { wire_format: ["m"] }, "str"]) : metadata();
  return out;
}

// A smol-toml TomlDate is kept as config-edit-rs represents it: an object holding only
// TOML_DATE_KEY with its toISOString(). Objects are copied by their own keys: a `__proto__`
// key that pickExtra assigned made a date or a Buffer the prototype of `extra`, whose
// inherited toJSON then throws in JSON.stringify (the port drops the key, as `extra`'s own keys
// do).
const TOML_DATE_KEY = "\u0000toml-date";
const isRealDate = (v) => Object.prototype.toString.call(v) === "[object Date]";
function tomlDates(v) {
  if (isRealDate(v)) return v.constructor?.name === "TomlDate" ? { [TOML_DATE_KEY]: v.toISOString() } : v;
  if (ArrayBuffer.isView(v)) return v;
  if (Array.isArray(v)) return v.map(tomlDates);
  if (v && typeof v === "object") {
    const o = {};
    for (const k of Object.keys(v)) Object.defineProperty(o, k, { value: tomlDates(v[k]), enumerable: true, writable: true, configurable: true });
    return o;
  }
  return v;
}
const json = (v) => (v === undefined ? { undefined: true } : JSON.parse(JSON.stringify(tomlDates(v))));
const cases = [];
function run(fn, args) {
  let out;
  try {
    out = { result: json(fn(...args)) };
  } catch (error) {
    out = { error: { name: error.name, message: error.message } };
  }
  return out;
}
function add(name, args, fn) {
  cases.push({ fn: name, args: json(args), ...run(fn, args) });
}

for (let i = 0; i < 700; i++) add("parseCodex", [tomlDoc()], bridge.parseCodexAgentToml);
for (let i = 0; i < 900; i++) add("parseMarkdown", [mdDoc(), pick(FILENAMES)], bridge.parseMarkdownAgent);
for (let i = 0; i < 600; i++) add("emitCodex", [agent()], bridge.emitCodexAgentToml);
for (let i = 0; i < 900; i++) add("emitMarkdown", [agent(), pick(["claude", "cursor", "generic"])], bridge.emitMarkdownAgent);
for (let i = 0; i < 900; i++) add("serialized", [resource(), pick(["claude", "cursor", "generic", "codex-toml"])], bridge.serializedAgentDocument);
for (let i = 0; i < 1000; i++) add("normalize", [input()], bridge.normalizeAgentInput);
// Cursor's `readonly ?? sandbox_mode === "read-only"`.
for (const readonly of [null, undefined, false, true, 0, "x"]) {
  for (const sandbox_mode of ["read-only", "workspace-write", undefined]) {
    const metadata = { sandbox_mode };
    if (readonly !== undefined) metadata.readonly = readonly;
    add("emitMarkdown", [{ name: "r", description: "", instructions: "Body.\n", metadata }, "cursor"], bridge.emitMarkdownAgent);
  }
}
// Round trips: what a parser returns, written back.
for (let i = 0; i < 300; i++) {
  // TOML nan and inf read as null in config-edit-rs (a known difference), so not here.
  const doc = tomlDoc();
  const parsed = /nan|inf/.test(doc) ? undefined : bridge.parseCodexAgentToml(doc);
  if (parsed) add("emitCodex", [parsed], bridge.emitCodexAgentToml);
  const md = run(bridge.parseMarkdownAgent, [mdDoc(), "r.md"]).result;
  if (md && !md.undefined) add("emitMarkdown", [md, pick(["claude", "cursor", "generic"])], bridge.emitMarkdownAgent);
}

writeFileSync(new URL("./fixtures/agent-bridge.json", import.meta.url), `${JSON.stringify(cases, null, 1)}\n`);
const by = {};
for (const c of cases) {
  const k = `${c.fn}:${c.error ? `error ${c.error.name}` : c.result?.undefined ? "undefined" : "ok"}`;
  by[k] = (by[k] ?? 0) + 1;
}
console.log(cases.length, JSON.stringify(by));
