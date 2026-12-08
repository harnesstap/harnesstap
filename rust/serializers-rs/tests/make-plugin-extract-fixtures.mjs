// Records extractHostPluginMaterial (src/services/host-plugin-material.ts) and
// pluginTranslationSourceFromPin (src/services/plugin-translation-source.ts) for
// tests/plugin_extract_fixtures.rs: generated homes holding Claude Code cache and Cursor plugin
// trees (skills with and without SKILL.md, commands, agents, MCP files), pins of every kind and
// occupied identities. Each case rebuilds the home at ROOT; the library is empty.
// `new Date()` is pinned (the scans' importedAt).
// Record on Linux, under Node, as a user who is not root (readdirSync must sort as libuv does):
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-plugin-extract-fixtures.mjs
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

const NOW = Date.UTC(2026, 0, 2, 3, 4, 5, 678);
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(NOW);
    else super(...args);
  }
  static now() {
    return NOW;
  }
};

const ROOT = "/tmp/ht-plugin-extract-fixture";
const HOME = `${ROOT}/home`;
const HT = `${ROOT}/ht`;
process.env.HARNESSTAP_HOME = HT;
rmSync(ROOT, { recursive: true, force: true });
mkdirSync(HT, { recursive: true });
const { getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { extractHostPluginMaterial } = await import("../../../src/services/host-plugin-material.ts");
const { pluginTranslationSourceFromPin } = await import("../../../src/services/plugin-translation-source.ts");
initializeSchema(getDb());

let seed = 0xe7a3c1;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

const PLUGINS = ["p", "q", "superpowers"];
const MARKETS = ["mp", "obra", "local"];
const SKILLS = ["review", "plan", "debug", "Ünï"];

function pluginTree(entries, dir, name) {
  entries.push({ path: `${dir}/.claude-plugin/plugin.json`, text: JSON.stringify({ name, version: "1.0.0" }) });
  for (let k = int(4); k > 0; k--) {
    const s = pick(SKILLS);
    if (chance(0.85)) entries.push({ path: `${dir}/skills/${s}/SKILL.md`, text: `---\nname: ${s}\ndescription: d ${s}\n---\nBody ${name}\n` });
    else entries.push({ path: `${dir}/skills/${s}/notes.md`, text: "x" });
  }
  if (chance(0.5)) entries.push({ path: `${dir}/commands/${pick(["c", "review"])}.md`, text: `---\ndescription: c\n---\nRun ${name}\n` });
  if (chance(0.4)) entries.push({ path: `${dir}/agents/${pick(["a", "plan"])}.md`, text: `---\nname: a\ndescription: agent\n---\nAgent ${name}\n` });
  if (chance(0.2)) entries.push({ path: `${dir}/.mcp.json`, text: JSON.stringify({ mcpServers: { [pick(["s", "t"])]: { command: "node", args: ["x.js"] } } }) });
}

function home() {
  const entries = [];
  for (let k = 1 + int(3); k > 0; k--) {
    const name = pick(PLUGINS);
    const r = rand();
    if (r < 0.6) pluginTree(entries, `${HOME}/.claude/plugins/cache/${pick(MARKETS)}/${name}/${pick(["1.0.0", "2.0.0"])}`, name);
    else if (r < 0.85) pluginTree(entries, `${HOME}/.cursor/plugins/${name}`, name);
    else entries.push({ path: `${HOME}/.claude/plugins/cache/${pick(MARKETS)}/${name}/1.0.0/README.md`, text: "no plugin" });
  }
  return entries;
}

function pin() {
  const name = chance(0.03) ? 5 : pick(PLUGINS);
  const r = { type: chance(0.9) ? "plugin" : "skill", name };
  const meta = {};
  if (chance(0.7)) meta.source_kind = pick(["marketplace", "marketplace", "local", "catalog", "git"]);
  if (chance(0.4)) meta.marketplace_name = chance(0.03) ? 1 : pick(["mp", " obra ", "", null]);
  if (chance(0.4)) meta.resolved_version = chance(0.03) ? 2 : pick([" 1.0.0 ", "", "2.0.0"]);
  if (chance(0.9)) r.metadata = chance(0.05) ? null : meta;
  const o = rand();
  if (o < 0.5) r.origin_ref = `${name}@${pick(MARKETS)}`;
  else if (o < 0.6) r.origin_ref = `${name}`;
  else if (o < 0.7) r.origin_ref = pick(["", " ", null, `@${pick(MARKETS)}`, ` ${name}@mp `]);
  else if (o < 0.72) r.origin_ref = pick([3, ["@"]]);
  return r;
}

const OCCUPIED = ["skill:review:", "skill:plan:ns", "command:c:", "agent:a:", "mcp_server:s:", "skill::", "rule:x:"];
const write = (entries) => {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  for (const e of entries) {
    mkdirSync(dirname(e.path), { recursive: true });
    writeFileSync(e.path, e.text);
  }
};
const result = (fn) => {
  try {
    return { ok: fn() };
  } catch (e) {
    return { err: `${e.name}: ${e.message}` };
  }
};

const sources = [];
for (let i = 0; i < 400; i++) {
  const p = pin();
  sources.push({ pin: p, out: result(() => pluginTranslationSourceFromPin(p) ?? null) });
}
const cases = [];
for (let i = 0; i < 300; i++) {
  const entries = home();
  write(entries);
  const pins = Array.from({ length: int(5) }, pin);
  const occupied = OCCUPIED.filter(() => chance(0.3));
  let out;
  try {
    const x = await extractHostPluginMaterial(pins, HOME, new Set(occupied));
    out = { ok: { skills: x.skills, resources: x.resources, resourcePlugins: [...x.resourcePlugins] } };
  } catch (e) {
    out = { err: `${e.name}: ${e.message}` };
  }
  cases.push({ entries, pins, occupied, out });
}
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/plugin-extract.json", import.meta.url), `${JSON.stringify({ root: ROOT, now: new Date().toISOString(), sources, cases })}\n`);
console.log(`${sources.length} sources, ${cases.length} extracts`);
