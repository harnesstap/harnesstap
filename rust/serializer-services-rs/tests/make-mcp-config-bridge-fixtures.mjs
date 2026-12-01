// Records src/services/mcp-config-bridge.ts and environment-var-substitution.ts for
// tests/mcp_config_bridge_fixtures.rs. Run from the repository root:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs \
//     rust/serializer-services-rs/tests/make-mcp-config-bridge-fixtures.mjs
// Each call records its arguments and its result (JSON) or error as `${name}: ${message}`.
import { writeFileSync } from "node:fs";
import * as bridge from "../../../src/services/mcp-config-bridge.ts";
import * as subst from "../../../src/services/environment-var-substitution.ts";
import { AP_MCP_SCHEMA_URL } from "../../../src/services/agent-plugins/schema-registry.ts";

let seed = 0x6dc0b1;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const chance = (p) => rand() < p;
const int = (n) => Math.floor(rand() * n);

const ODD = [null, 5, 0, true, false, "", "s", [], ["a"], {}, { k: "v" }, { length: 2 }, { length: 0 }, { length: "1" }];
const odd = () => pick(ODD);
const strs = () => Array.from({ length: int(4) }, () => pick(["a", "--flag", "${HOME}", "${MISSING}", 7, null, "x y"]));
const record = () => {
  const out = {};
  for (const k of ["A", "B", "10", "2", "__proto__", "TOKEN"]) {
    if (chance(0.4)) Object.defineProperty(out, k, { enumerable: true, writable: true, configurable: true, value: pick(["v", "${TOKEN}", "${A}${B}", 3, null, true, "$${X}", "${lower}", "${_U1}", "${1X}"]) });
  }
  return out;
};
const TEMPLATES = ["", "plain", "${A}", "${A}${B}", "pre${A}post", "${MISSING}", "${A", "$A", "${}", "${${A}}", "${a}", "${_}", "${A_1}", "${1A}", "$${A}}", "${A}${MISSING}${A}", "${ B }", "${TOKEN}/x/${HOME}"];

function serverEntry() {
  if (chance(0.06)) return odd();
  const e = {};
  const set = (k, v) => { if (chance(0.45)) e[k] = v(); };
  set("type", () => pick(["http", "HTTP", "remote", "sse", "streamable_http", "streamable-http", "streamableHttp", "StreamableHTTP", "stdio", "Stdio", "local", 5, null]));
  set("transport", () => pick(["http", "stdio", "sse", "ws", null, 1]));
  set("protocol", () => pick(["sse", "http", null]));
  set("command", () => (chance(0.3) ? [pick(["npx", 5, null]), "-y", 3, "pkg"] : pick(["npx", "node", 5, null, ""])));
  set("cmd", () => pick([["uvx", "tool"], "uvx", null, []]));
  set("args", () => (chance(0.85) ? strs() : odd()));
  for (const k of ["url", "uri", "serverUrl", "httpUrl"]) set(k, () => pick(["https://x/" + k, 5, null, ""]));
  for (const k of ["env", "envs", "environment", "headers"]) set(k, () => (chance(0.8) ? record() : odd()));
  set("auth", () => (chance(0.7) ? { CLIENT_ID: pick(["id", 5, "${A}"]), CLIENT_SECRET: pick(["s", null]), scopes: pick([["a", 1], [], "x", null]) } : odd()));
  set("cwd", () => pick(["/w", 5, null]));
  set("envFile", () => pick([".env", 3, null]));
  set("env_file", () => pick([".env2", null]));
  for (const k of ["enabled_tools", "includeTools", "disabled_tools", "excludeTools", "disabledTools"]) set(k, () => (chance(0.8) ? strs() : odd()));
  set("extra", () => "kept?");
  return e;
}

function serversDocument() {
  if (chance(0.05)) return odd();
  const doc = {};
  const servers = {};
  for (const name of ["one", "two", "10", "2", "__proto__", "z", "é", "Z"]) {
    if (chance(0.35)) Object.defineProperty(servers, name, { value: serverEntry(), enumerable: true, writable: true, configurable: true });
  }
  const key = pick(["mcpServers", "mcp_servers", "mcp", "context_servers"]);
  doc[key] = chance(0.9) ? servers : odd();
  if (chance(0.2)) doc.mcpServers = chance(0.5) ? null : servers;
  if (chance(0.3)) doc.$schema = pick([AP_MCP_SCHEMA_URL, "other"]);
  return doc;
}

function metadata() {
  const m = {};
  const set = (k, v) => { if (chance(0.5)) m[k] = v(); };
  set("transport", () => pick(["stdio", "http", "http", null]));
  set("command", () => (chance(0.9) ? pick(["npx", "${BIN}/x", ""]) : odd()));
  set("url", () => (chance(0.9) ? pick(["https://h/${TOKEN}", "", "https://x"]) : odd()));
  set("args", () => (chance(0.85) ? strs().map((a) => (typeof a === "string" ? a : "s")) : odd()));
  for (const k of ["env", "headers"]) set(k, () => (chance(0.85) ? Object.fromEntries(Object.entries(record()).map(([a, b]) => [a, chance(0.9) ? String(b) : b])) : odd()));
  set("http_transport", () => pick(["sse", "streamable-http"]));
  set("connection_type", () => pick(["sse", "http", "stdio"]));
  set("cwd", () => "/w");
  set("env_file", () => pick([".env", null]));
  set("auth", () => (chance(0.8) ? { ...(chance(0.7) ? { CLIENT_ID: pick(["id", "${A}"]) } : {}), ...(chance(0.5) ? { CLIENT_SECRET: "${SECRET}" } : {}), ...(chance(0.6) ? { scopes: pick([["a"], [], "s", { length: 1 }, { length: 0 }]) } : {}) } : odd()));
  set("enabled_tools", () => ["t1"]);
  set("disabled_tools", () => pick([["t2"], []]));
  set("enabled", () => true);
  if (chance(0.1)) m.__proto__x = 1;
  return m;
}

const VARS = [{}, { A: "a", B: "b" }, { A: "", TOKEN: "tok", HOME: "/h", BIN: "/bin" }, { A: "1", SECRET: "s3", TOKEN: "$&" }];

const calls = [];
const push = (fn, args, run) => {
  try {
    calls.push({ fn, args, result: JSON.parse(JSON.stringify(run() ?? null)) });
  } catch (error) {
    calls.push({ fn, args, error: `${error.name}: ${error.message}` });
  }
};

for (const t of TEMPLATES) {
  for (const vars of VARS) push("substituteEnvironmentVars", [t, vars], () => subst.substituteEnvironmentVars(t, vars));
  push("collectEnvironmentVarPlaceholders", [t], () => subst.collectEnvironmentVarPlaceholders(t));
}
for (let i = 0; i < 1500; i++) {
  const e = serverEntry();
  push("parseMcpServerEntry", [e], () => bridge.parseMcpServerEntry(e));
  if (e && typeof e === "object" && !Array.isArray(e)) {
    push("inferMcpTransport", [e], () => bridge.inferMcpTransport(e));
    push("parseMcpToolFilters", [e], () => bridge.parseMcpToolFilters(e));
  }
}
for (let i = 0; i < 800; i++) {
  const doc = serversDocument();
  push("parseMcpServersDocument", [doc], () => bridge.parseMcpServersDocument(doc));
  const other = chance(0.5) ? doc : serversDocument();
  const [l, r] = [JSON.stringify(doc), chance(0.2) ? pick(["{bad", "[]", JSON.stringify(other, null, 2)]) : JSON.stringify(other)];
  push("mcpConfigContentsEquivalent", [l, r], () => bridge.mcpConfigContentsEquivalent(l, r));
}
for (let i = 0; i < 1500; i++) {
  const m = metadata();
  const other = chance(0.5) ? { ...m } : metadata();
  if (chance(0.3)) other.mode = "x";
  push("mcpServerMetadataEquivalent", [m, other], () => bridge.mcpServerMetadataEquivalent(m, other));
  push("emitCursorMcpServerEntry", [m], () => bridge.emitCursorMcpServerEntry(m));
  push("emitGeminiMcpServerEntry", [m], () => bridge.emitGeminiMcpServerEntry(m));
  const opts = pick([{}, { typeField: true }, { disabledToolsKey: "disabledTools" }, { typeField: true, disabledToolsKey: "disabledTools" }]);
  push("emitPlainMcpServerEntry", [m, opts], () => bridge.emitPlainMcpServerEntry(m, opts));
  const vars = pick(VARS);
  push("substituteMcpServerMetadata", [m, vars], () => bridge.substituteMcpServerMetadata(m, vars));
}
for (let i = 0; i < 200; i++) {
  const resources = Array.from({ length: int(4) }, (_, j) => {
    const r = { id: `r${j}`, type: pick(["mcp_server", "mcp_server", "skill"]), name: `n${j}` };
    if (chance(0.92)) r.metadata = chance(0.9) ? metadata() : null;
    r.tail = j;
    return r;
  });
  const vars = pick(VARS);
  push("substituteResourcesForApply", [resources, vars], () => subst.substituteResourcesForApply(resources, vars));
  if (resources[0]) push("substituteResourceMetadata", [resources[0], vars], () => subst.substituteResourceMetadata(resources[0], vars));
}

writeFileSync(new URL("./fixtures/mcp-config-bridge.json", import.meta.url), `${JSON.stringify({ total: calls.length, calls })}\n`);
const stats = {};
for (const c of calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 60) : "ok"}`; stats[k] = (stats[k] ?? 0) + 1; }
console.log(calls.length, stats);
