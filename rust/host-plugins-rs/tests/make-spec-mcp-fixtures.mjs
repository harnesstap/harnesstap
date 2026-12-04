// Records src/services/agent-plugins/spec-mcp.ts (the writing half) for tests/spec_mcp_fixtures.rs:
// buildSpecMcpJson (with and without apm-pack's `carry`), formatSpecMcpJson, formatMcpExtrasToml,
// isSpecMcpDocument and hasForeignPlaceholder. Servers come two ways: through
// parseMcpServersDocument from random config documents (the apm-pack path), and as raw metadata
// objects (the resource path), some with types the port holds. The recorder marks the held
// builds by the port's rule and records the original's answer for all of them.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-spec-mcp-fixtures.mjs
import { writeFileSync } from "node:fs";
// Loaded first: spec-mcp.ts reaches manifest.ts through a cycle that needs this order.
import "../../../src/services/agent-plugins/files.ts";
import {
  buildSpecMcpJson,
  formatMcpExtrasToml,
  formatSpecMcpJson,
  hasForeignPlaceholder,
  isSpecMcpDocument,
} from "../../../src/services/agent-plugins/spec-mcp.ts";
import { parseMcpServersDocument } from "../../../src/services/mcp-config-bridge.ts";

let seed = 0x5bec3c9;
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
const CARRY = ["env_file", "auth", "enabled", "mode", "framing"];

const NAMES = ["one", "two", "docs", "10", "2", "0", "01", "B", "a", "é", "z-srv", "__proto__"];
const ENV_KEYS = ["PATH", "API_KEY", "my_token", "TOKENX", "SECRET", "x_secret", "Password", "db_PASSWORD", "KEY", "monkey", "PLUGIN_ROOT", "PLUGIN_DATA", "0", "10", "2", "é_KEY", "ſ_KEY", "_KEY", "A_KEY_B"];
const HEADER_KEYS = ["Authorization", "authorization", "X-Api-Key", "api-key", "Api-Key2", "Proxy-Authorization", "Accept", "X-Token", "x_token", "1"];
const VALUES = ["v", "", "${PLUGIN_ROOT}/bin", "${PLUGIN_DATA}", "${HOME}/x", "${API_TOKEN}", "$HOME", "${1BAD}", "${A", "${_ok}", "x${PLUGIN_ROOT}${OTHER}", "${}", "${PLUGIN_ROOTX}", "é${Ä}"];

function record(keys) {
  const r = {};
  for (let i = int(4); i > 0; i--) {
    const k = pick(keys);
    if (k === "__proto__") continue;
    r[k] = pick(VALUES);
  }
  return r;
}

function configEntry() {
  const e = {};
  if (chance(0.6)) e.command = pick(["npx", "uvx", "", "node"]);
  if (chance(0.4)) e.args = pick([["-y", "pkg"], [], ["--port", "8080"]]);
  if (chance(0.4)) e.url = pick(["https://mcp.example/x", "", "http://localhost:3000/sse"]);
  if (chance(0.4)) e.type = pick(["stdio", "sse", "http", "streamable-http", "SSE", "streamable_http", "ws"]);
  if (chance(0.2)) e.transport = pick(["stdio", "http", "sse"]);
  if (chance(0.5)) e.env = record(ENV_KEYS);
  if (chance(0.4)) e.headers = record(HEADER_KEYS);
  if (chance(0.2)) e.cwd = pick(["/w", "", "${PLUGIN_ROOT}"]);
  if (chance(0.15)) e.env_file = pick([".env", ""]);
  if (chance(0.1)) e.auth = pick([{ type: "oauth", client_id: "c" }, { type: "oauth" }]);
  if (chance(0.1)) e.enabled = chance(0.5);
  if (chance(0.1)) e.mode = pick(["required", "optional"]);
  if (chance(0.1)) e.framing = pick(["ndjson", "lsp"]);
  if (chance(0.1)) e.connection_type = pick(["sse", "SSE", "websocket", "http"]);
  if (chance(0.1)) e.http_transport = pick(["sse", "streamable-http", "other"]);
  return e;
}

function servers(make) {
  const out = [];
  for (let i = int(5); i > 0; i--) out.push([pick(NAMES.filter((n) => n !== "__proto__")), make()]);
  return Object.fromEntries(out);
}

function rawMeta() {
  const m = configEntry();
  delete m.type;
  m.transport = chance(0.05) ? pick([undefined, 5, null]) : pick(["stdio", "http", "http", "sse"]);
  if (m.transport === undefined) delete m.transport;
  if (chance(0.04)) m.args = pick(["-y", null, 3]);
  if (chance(0.04)) m.env = pick([null, "A=1", ["x"], { K: 5 }]);
  if (chance(0.04)) m.headers = pick([null, { A: true }]);
  if (chance(0.03)) m.command = pick([5, null, ["npx"]]);
  if (chance(0.03)) m.url = pick([null, 7]);
  if (chance(0.03)) m.connection_type = pick([null, 1]);
  if (chance(0.03)) m.cwd = pick([null, false]);
  if (chance(0.02)) m.env_file = null;
  return m;
}

const STRING_FIELDS = ["transport", "command", "url", "cwd", "connection_type", "http_transport"];
const isObj = (v) => typeof v === "object" && v !== null && !Array.isArray(v);
const recordOk = (v) => v === undefined || (isObj(v) && Object.entries(v).every(([k, x]) => typeof x === "string" && k !== "__proto__"));
/** The port's hold rule (see the spec_mcp.rs module doc). */
function heldBy(servers) {
  for (const name of Object.keys(servers)) {
    const m = servers[name];
    if (m === null) continue;
    if (name === "__proto__" || !isObj(m)) return true;
    if (typeof m.transport !== "string") return true;
    if (STRING_FIELDS.some((f) => m[f] !== undefined && typeof m[f] !== "string")) return true;
    if (m.args !== undefined && !Array.isArray(m.args)) return true;
    if (!recordOk(m.env) || !recordOk(m.headers)) return true;
  }
  return false;
}

function run(servers, carry) {
  const out = { servers, carry: carry ? CARRY : [] };
  if (heldBy(servers)) out.held = true;
  try {
    const built = buildSpecMcpJson(servers, carry ? { carry: CARRY } : undefined);
    out.build = JSON.parse(JSON.stringify(built));
    out.json = formatSpecMcpJson(built.document);
    if (Object.keys(built.extras).length > 0) {
      try {
        out.toml = { ok: formatMcpExtrasToml(built.extras) };
      } catch (error) {
        out.toml = { err: `${error.name}: ${error.message}` };
      }
    }
  } catch (error) {
    out.err = `${error.name}: ${error.message}`;
  }
  return out;
}

const builds = [];
for (let i = 0; i < 2500; i++) {
  const doc = pick([
    () => ({ mcpServers: servers(configEntry) }),
    () => ({ servers: servers(configEntry) }),
    () => servers(configEntry),
    () => ({ $schema: "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json", mcpServers: servers(configEntry) }),
  ])();
  builds.push({ from: "document", document: doc, ...run(parseMcpServersDocument(doc), chance(0.6)) });
}
for (let i = 0; i < 2500; i++) {
  const s = servers(rawMeta);
  if (chance(0.03)) s.nil = null;
  if (chance(0.02)) Object.defineProperty(s, "__proto__", { value: { transport: "stdio", command: "x" }, enumerable: true, configurable: true, writable: true });
  builds.push({ from: "metadata", ...run(s, chance(0.5)) });
}

// Fixed cases, no random draws (the stream above stays as recorded): an explicit
// streamable-http transport with an SSE connection type, and an own `__proto__` env key.
builds.push({ from: "metadata", ...run({ s: { transport: "http", url: "https://mcp.example/x", http_transport: "streamable-http", connection_type: "sse" } }, false) });
builds.push({ from: "metadata", ...run({ s: JSON.parse('{"transport":"stdio","command":"x","env":{"__proto__":"v"}}') }, false) });

const texts = [...VALUES];
const ALPHA = ["$", "{", "}", "A", "_", "1", "PLUGIN_ROOT", "PLUGIN_DATA", "x", "é", "😀", " "];
for (let i = 0; i < 3000; i++) texts.push(Array.from({ length: int(10) }, () => pick(ALPHA)).join(""));
const placeholders = texts.map((t) => [t, hasForeignPlaceholder(t)]);

const docs = [
  { $schema: "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json" },
  { $schema: "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json", mcpServers: {} },
  { $schema: "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json" },
  { $schema: 5 }, {}, [], null, "x", 3, [{ $schema: "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json" }],
];
const specDocs = docs.map((d) => [d, isSpecMcpDocument(d)]);

writeFileSync(new URL("./fixtures/spec-mcp.json", import.meta.url), `${JSON.stringify({ builds, placeholders, specDocs })}\n`);
const held = builds.filter((b) => b.held).length;
console.log(`${builds.length} builds (${held} held, ${builds.filter((b) => b.err).length} errors, ${builds.filter((b) => b.toml).length} toml, ${builds.filter((b) => b.toml?.err).length} toml errors), ${placeholders.length} texts`);
