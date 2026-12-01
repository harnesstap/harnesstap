// Records src/services/managed-entries.ts for tests/managed_entries_fixtures.rs: entryHash,
// mergeManagedList, mergeManagedLists, liveJsonSection, liveTomlSection and
// dropStaleServerFields on generated values, lists, records and JSON/TOML documents.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializer-services-rs/tests/make-managed-entries-fixtures.mjs
import { mkdirSync, writeFileSync } from "node:fs";
import { parse as parseToml } from "smol-toml";
import * as m from "../../../src/services/managed-entries.ts";

let seed = 0x5e1a3;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;
const UNDEF = "\u0000undefined";
// JSON.stringify with undefined kept visible (as the Rust side's stand-in).
const show = (v) => JSON.stringify(v, (_k, x) => (x === undefined ? UNDEF : x));
const run = (fn) => {
  try {
    return { ok: show(fn()) };
  } catch (e) {
    return { err: `${e.name}: ${e.message}` };
  }
};

const KEYS = ["a", "b", "z", "10", "2", "é", "Z", "_", "matcher", "hooks", "type", "command", "\u{1F600}", "\uE000"];
const DATE = parseToml("d = 1979-05-27T07:32:00Z").d;
function value(depth = 0) {
  const r = rand();
  if (depth > 2 || r < 0.35) {
    return pick(["Bash(git:*)", "Read(*)", "x", "", "é", 0, 1, -0, 1.5, 1e21, 2 ** 53, true, false, null, "a\"b", "\n"]);
  }
  if (r < 0.65) return Array.from({ length: int(4) }, () => value(depth + 1));
  const o = {};
  for (let i = int(4); i > 0; i--) o[pick(KEYS)] = value(depth + 1);
  return o;
}
const POOL = [
  "Bash(git:*)", "Read(*)", "Write(x)", "mine", "ours", "old",
  { matcher: "Bash", hooks: [{ type: "command", command: "a.sh" }] },
  { hooks: [{ command: "b.sh", type: "command" }], matcher: "Bash" },
  { hooks: [{ type: "command", command: "c.sh", timeout: 30 }] },
  { command: "d.sh", type: "command" }, [1, 2], 3, null, true,
];
const list = () => Array.from({ length: int(6) }, () => pick(POOL));
const hashesOf = (xs) => xs.map((x) => (chance(0.85) ? m.entryHash(x) : pick(["junk", "", "0000000000000000"])));
const previous = () => (chance(0.2) ? undefined : hashesOf(Array.from({ length: int(5) }, () => pick(POOL))));
const liveList = () => pick([list(), list(), list(), undefined, null, "x", { a: 1 }, 3]);

const cases = [];
for (let i = 0; i < 300; i++) {
  const v = value();
  cases.push({ fn: "entryHash", value: v, ...run(() => m.entryHash(v)) });
}
for (let i = 0; i < 1500; i++) {
  const live = liveList();
  const managed = list();
  const prev = chance(0.5) && Array.isArray(live) ? hashesOf(live.filter(() => chance(0.7))) : previous();
  cases.push({ fn: "mergeManagedList", live, managed, previous: prev, ...run(() => m.mergeManagedList(live, managed, prev)) });
}
const NAMES = ["allow", "deny", "ask", "Stop", "PreToolUse", "10", "2", "é"];
for (let i = 0; i < 1500; i++) {
  const prefix = pick(["permissions", "permission", "hooks"]);
  const live = pick([undefined, null, [], "x", {}, Object.fromEntries(NAMES.filter(() => chance(0.5)).map((n) => [n, liveList()]))]);
  const managed = Object.fromEntries(NAMES.filter(() => chance(0.35)).map((n) => [n, list()]));
  let record;
  if (!chance(0.2)) {
    record = {};
    for (const n of NAMES) {
      if (!chance(0.5)) continue;
      const liveN = live && typeof live === "object" && Array.isArray(live[n]) ? live[n] : undefined;
      record[`${pick([prefix, prefix, prefix, "other", `${prefix}x`])}.${n}`] = liveN && chance(0.6) ? hashesOf(liveN.filter(() => chance(0.8))) : previous() ?? [];
    }
    if (chance(0.1)) record[prefix] = ["h"];
  }
  const whenEmpty = pick([undefined, []]);
  cases.push({ fn: "mergeManagedLists", live, managed, record, prefix, whenEmpty: whenEmpty ? "list" : "undefined", ...run(() => m.mergeManagedLists(live, managed, record, prefix, whenEmpty)) });
}
const DOCS = [undefined, null, "", "{", "[]", "{}", "a = 1", "[permission]\nallow = [\"x\"]\n", '{"hooks": {"Stop": [1]}, "permissions": {"allow": ["a"]}}', "// c\n{\"permissions\": 3}"];
for (const raw of DOCS) for (const key of ["permission", "permissions", "hooks", "x", "nope"]) {
  cases.push({ fn: "liveJsonSection", raw, key, ...run(() => m.liveJsonSection(raw, key)) });
  cases.push({ fn: "liveTomlSection", raw, key, ...run(() => m.liveTomlSection(raw, key)) });
}

// dropStaleServerFields over generated MCP files.
const SERVER_NAMES = ["one", "two", "my server", "10", "a.b", "q\"x"];
const COMMANDS = ["npx", "uvx", "node", "my-npx"];
const ARGS = [["srv"], ["-y", "pkg"], [], ["a b"]];
function liveServer() {
  const s = {};
  if (chance(0.8)) s.command = pick(COMMANDS);
  if (chance(0.7)) s.args = pick(ARGS);
  if (chance(0.3)) s.url = "https://old.example";
  if (chance(0.3)) s.startup_timeout_sec = 9;
  if (chance(0.2)) s.env = { K: "v" };
  return s;
}
function overlayServer() {
  if (chance(0.5)) return { url: "https://mcp.example", ...(chance(0.3) ? { args: pick(ARGS) } : {}) };
  return { command: pick(COMMANDS), ...(chance(0.6) ? { args: pick(ARGS) } : {}) };
}
const tomlKey = (k) => (/^[A-Za-z0-9_-]+$/.test(k) ? k : JSON.stringify(k));
const tomlValue = (v) => (Array.isArray(v) ? `[${v.map((x) => JSON.stringify(x)).join(", ")}]` : typeof v === "object" ? `{ ${Object.entries(v).map(([k, x]) => `${tomlKey(k)} = ${JSON.stringify(x)}`).join(", ")} }` : JSON.stringify(v));
function tomlDoc(servers, key) {
  const parts = [chance(0.5) ? "# mine\nmodel = \"x\"\n" : ""];
  for (const [name, s] of Object.entries(servers)) {
    const layout = int(10);
    if (layout === 0) {
      parts.push(`[${key}]\n${tomlKey(name)} = ${tomlValue(s)}\n`);
      continue;
    }
    const header = layout === 1 ? `[${key}."${name.replace(/["\\]/g, "\\$&")}"]` : layout === 2 ? `[ ${key} . ${tomlKey(name)} ]` : `[${key}.${tomlKey(name)}]`;
    const lines = Object.entries(s).map(([k, v]) =>
      k === "args" && layout === 3 && Array.isArray(v) ? `args = [\n${v.map((x) => `  ${JSON.stringify(x)},`).join("\n")}\n]` : `${layout === 4 ? `"${k}"` : k} = ${tomlValue(v)}`);
    if (layout === 5) lines.push("# trailing comment");
    parts.push(`${header}\n${lines.join("\n")}\n`);
  }
  const text = parts.join("\n");
  return chance(0.1) ? text.replace(/\n/g, "\r\n") : text;
}
function jsonDoc(servers, key) {
  const text = JSON.stringify({ ...(chance(0.5) ? { other: 1 } : {}), [key]: servers }, null, pick([2, 4, "\t"]));
  return chance(0.3) ? `// mine\n${text}` : text;
}
for (let i = 0; i < 2500; i++) {
  const format = pick(["json", "toml"]);
  const key = format === "toml" ? "mcp_servers" : pick(["mcpServers", "mcp", "servers"]);
  const names = SERVER_NAMES.filter(() => chance(0.5));
  const live = Object.fromEntries(names.map((n) => [n, liveServer()]));
  let existing = format === "toml" ? tomlDoc(live, key) : jsonDoc(live, key);
  if (chance(0.05)) existing = pick([undefined, null, "{", "[x", "{\"mcpServers\": 3}", "mcp_servers = 3"]);
  const overlay = Object.fromEntries(SERVER_NAMES.filter((n) => names.includes(n) ? chance(0.8) : chance(0.2)).map((n) => [n, overlayServer()]));
  let record;
  if (!chance(0.15)) {
    record = {};
    for (const [n, s] of Object.entries(live)) {
      for (const f of ["command", "args"]) {
        if (s[f] !== undefined && chance(0.7)) record[`${key}.${n}.${f}`] = chance(0.85) ? [m.entryHash(s[f])] : [m.entryHash(pick(COMMANDS))];
      }
    }
  }
  const fields = pick([["command", "args"], ["command"]]);
  cases.push({ fn: "dropStaleServerFields", existing, format, key, overlay, record, fields, ...run(() => m.dropStaleServerFields(existing, format, key, overlay, record, fields)) });
}

// A TOML date is a Date, which has no own keys: it hashes as {}.
if (m.entryHash(DATE) !== m.entryHash({})) throw new Error("a TOML date no longer hashes as {}");

mkdirSync(new URL("./fixtures/", import.meta.url), { recursive: true });
writeFileSync(new URL("./fixtures/managed-entries.json", import.meta.url), JSON.stringify(cases));
console.log(`${cases.length} cases`);
