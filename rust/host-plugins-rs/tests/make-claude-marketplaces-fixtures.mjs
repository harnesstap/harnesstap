// Records `emitClaudeMarketplaceRegistrations(files, homeRoot, byMarketplace, surfaceWarnings)`
// of src/services/claude-marketplace-registration.ts for tests/claude_marketplaces_fixtures.rs:
// Claude's known_marketplaces.json on disk (missing, a folder, unreadable, broken, not an object,
// lone surrogates, user entries of every kind, HarnessTap's entries as written or changed since:
// another folder or source, extra keys, auto-update on, `lastUpdated` missing or blank), a
// pending known_marketplaces.json among the files, the marketplace folder's manifest (HarnessTap's,
// a clone's, broken), HarnessTap's record of the plugin trees it made, and marketplaces registered
// in HarnessTap's settings with remote, local or no URLs (and well known ones), for marketplaces
// named in every way including Object.prototype names. `Date` is fixed, so a new `lastUpdated` is
// 2026-01-01T00:00:00.000Z. Errors are recorded as `${name}: ${message}`.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-claude-marketplaces-fixtures.mjs
import { chmodSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const FIXED = Date.parse("2026-01-01T00:00:00.000Z");
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(FIXED);
    else super(...args);
  }
  static now() {
    return FIXED;
  }
};

const ROOT = "/tmp/ht-claude-marketplaces";
rmSync(ROOT, { recursive: true, force: true });
const { emitClaudeMarketplaceRegistrations } = await import("../../../src/services/claude-marketplace-registration.ts");

let seed = 0xc1a0;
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

const MPS = ["mp", "mp", "other", "zed", "Émile", "local", "ecc", "cursor-public", "constructor", "__proto__", "10", "a b"];
const URLS = ["https://github.com/o/r.git", "git@github.com:o/r", "https://gitlab.com/o/r.git", " https://github.com/o/r/ ", "/abs/m", "./m", ""];
const SOURCES = [{ source: "github", repo: "o/r" }, { source: "git", url: "https://gitlab.com/o/r.git" }, { source: "github", repo: "x/y" }, "o/r", null, { source: "github", repo: "o/r", extra: 1 }];

function entry(home, mp) {
  const r = int(8);
  if (r === 0) return pick([null, 5, "x", [], true]);
  const e = {};
  if (r === 1) e.installLocation = join(home, ".claude/plugins/marketplaces", `${mp}-clone`);
  else if (r === 2) e.installLocation = pick([5, null, `${join(home, ".claude/plugins/marketplaces", mp)}/`]);
  else e.installLocation = join(home, ".claude/plugins/marketplaces", mp);
  if (chance(0.9)) e.source = pick(SOURCES);
  if (chance(0.85)) e.lastUpdated = pick(["2025-05-05T00:00:00.000Z", "2025-05-05T00:00:00.000Z", "", 5, null]);
  const au = int(6);
  if (au === 1) e.autoUpdate = true;
  else if (au === 2) e.autoUpdate = null;
  else if (au >= 3) e.autoUpdate = false;
  if (chance(0.1)) e.pluginCount = 3;
  return e;
}

function knownText(home) {
  const r = int(12);
  if (r === 0) return pick(["", "{", "[]", "null", "5", '"x"', '{"mp":"\\ud800"}', '{"a":1e400}']);
  const known = {};
  for (let k = int(4); k > 0; k--) known[pick(MPS.filter((m) => m !== "__proto__"))] = entry(home, pick(MPS));
  for (let k = int(3); k > 0; k--) {
    const mp = pick(MPS.filter((m) => m !== "__proto__"));
    known[mp] = entry(home, mp);
  }
  if (chance(0.1)) known["5"] = { user: 1.5e300, n: 10000000000000000000000 };
  return JSON.stringify(known, null, pick([2, 4, 0]));
}

const cases = [];
// The last 300 register marketplaces at GitHub URLs on the edge of the original's pattern
// (whitespace, empty or extra path parts, a `.git`-only repo, other hosts).
const EDGE_URLS = ["https://github.com/o r/x", "https://github.com/o/r\tx", "https://github.com/o/r\u00a0x", "https://github.com/o/\u3000", "https://github.com/\u2028/r", "https://github.com//r", "https://github.com/o/", "https://github.com/o/r/x", "https://github.com/o/.git", "https://github.com/o/.git/", "https://github.com/o/r.git/", "git@github.com:o/r.git", "http://github.com/o/r", "https://github.comx/o/r", "github.com/o/r", "https://github.com/o", "https://github.com/o/r//", "https://github.com/o/r.git.git", "https://github.com/o/r", "git@github.com/o/r"];
for (let i = 0; i < 2300; i++) {
  if (i === 2000) URLS.splice(0, URLS.length, ...EDGE_URLS);
  const home = `${ROOT}/h${i}`;
  const ht = `${home}/.harnesstap`;
  delete process.env.HARNESSTAP_HOME;
  const entries = [];
  const put = (path, text, mode = 0o644) => entries.push({ path, kind: "file", text, mode });
  const knownPath = join(home, ".claude/plugins/known_marketplaces.json");
  const kr = int(14);
  if (kr === 0) entries.push({ path: knownPath, kind: "dir" });
  else if (kr === 1) put(knownPath, knownText(home), 0o000);
  else if (kr < 11) put(knownPath, knownText(home));
  const names = [];
  for (let k = 1 + int(3); k > 0; k--) names.push(pick(MPS));
  const marketplaces = [];
  for (const mp of new Set(names)) {
    if (chance(0.75)) marketplaces.push({ name: mp, url: pick(URLS), platforms: ["claude-code"] });
    const manifest = join(home, ".claude/plugins/marketplaces", mp, ".claude-plugin/marketplace.json");
    const mr = int(6);
    if (mr === 1) put(manifest, JSON.stringify({ name: mp, owner: { name: "HarnessTap" }, plugins: [] }));
    else if (mr === 2) put(manifest, JSON.stringify({ name: mp, owner: { name: "Someone" }, plugins: [] }));
    else if (mr === 3) put(manifest, pick(["{", '{"owner":"HarnessTap"}', '{"owner":{"name":"HarnessTap","x":"\\udc00"}}']));
    if (chance(0.2)) {
      const target = chance(0.7) ? `${join(home, ".claude/plugins/marketplaces", mp)}/plugins/p` : `${join(home, ".claude/plugins/marketplaces", mp)}x/p`;
      put(join(ht, "cache/marketplace-plugin-trees.json"), JSON.stringify({ trees: { [target]: {} } }));
    }
  }
  if (marketplaces.length || chance(0.5)) put(join(ht, "config.jsonc"), JSON.stringify({ plugins: { marketplaces } }));
  const files = [];
  if (chance(0.25)) files.push({ path: ".claude/plugins/known_marketplaces.json", content: knownText(home) });
  if (chance(0.3)) files.push({ path: ".claude/plugins/marketplaces/mp/.claude-plugin/marketplace.json", content: "old", encoding: "utf8" });
  if (chance(0.3)) files.push({ path: ".claude/settings.json", content: "{}" });
  const byMarketplace = [];
  if (!chance(0.05)) {
    for (const mp of new Set(names)) {
      const plugins = [];
      for (let k = 1 + int(3); k > 0; k--) {
        const name = pick(["p", "q", "é", "B", "a"]);
        plugins.push({ name, version: pick(["1.0.0", "unknown", 5, null]), relativeRoot: `.claude/plugins/cache/${mp}/${name}/1.0.0` });
      }
      byMarketplace.push([mp, plugins]);
    }
  }
  for (const e of entries) {
    mkdirSync(dirname(e.path), { recursive: true });
    if (e.kind === "dir") mkdirSync(e.path, { recursive: true });
    else writeFileSync(e.path, e.text);
  }
  for (const e of entries) if (e.kind === "file") chmodSync(e.path, e.mode);
  const mayHold = names.some((n) => n === "constructor" || n === "__proto__") || entries.some((e) => /\\ud[89ab]|\\udc00|1e400/.test(e.text ?? "")) || files.some((f) => /\\ud800|1e400/.test(f.content));
  const outFiles = files.map((f) => ({ ...f }));
  const warnings = [];
  let out;
  try {
    out = { registered: [...emitClaudeMarketplaceRegistrations(outFiles, home, new Map(byMarketplace), warnings)], files: outFiles, warnings };
  } catch (e) {
    out = { error: `${e.name}: ${e.message}` };
  }
  cases.push({ home, entries, files, byMarketplace, out, mayHold });
  for (const e of entries) if (e.kind === "file") chmodSync(e.path, 0o644);
  rmSync(home, { recursive: true, force: true });
}
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/claude-marketplaces.json", import.meta.url), `${JSON.stringify(cases)}\n`);
const n = (f) => cases.filter(f).length;
console.log(JSON.stringify({ cases: cases.length, errors: n((c) => c.out.error), known: n((c) => c.out.files?.some((f) => f.path.endsWith("known_marketplaces.json"))), changed: n((c) => c.out.warnings?.some((w) => w.category === "claude-marketplace-changed")), mayHold: n((c) => c.mayHold) }));
