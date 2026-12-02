// Records `isPluginInstallRoot(path)` of src/services/plugin-source-import.ts for
// tests/install_root_fixtures.rs over random folders on disk: every manifest
// location, manifests that parse or not (BOM, `null`, arrays, strings, lone
// surrogates and huge numbers serde_json refuses), every type of `name`,
// `version` and `description`, unreadable manifests, manifests that are
// folders or links (dangling too), host plugin cache folders
// (`plugins/cache/<marketplace>/<plugin>/<version>` with semver, hash and
// other version names, under `.claude` and `.cursor`) and their nested plugin
// folders. Each case is recorded as entries the test rebuilds at the same path.
// A case reading JSON serde_json may refuse is `mayHold`.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-install-root-fixtures.mjs
import { chmodSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const ROOT = "/tmp/ht-install-root";
rmSync(ROOT, { recursive: true, force: true });
const { isPluginInstallRoot } = await import("../../../src/services/plugin-source-import.ts");

let seed = 0x1a57;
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

const MANIFESTS = [
  "plugin.json", ".plugin/plugin.json", ".goose-plugin/plugin.json", ".cursor-plugin/plugin.json",
  ".claude-plugin/plugin.json", ".codex-plugin/plugin.json", ".github/plugin/plugin.json",
];
const NAMES = ["p", " p ", "", "   ", "\ufeff", "\u0085", "\u00a0x", 5, null, true, ["p"], { a: 1 }, undefined];
const VERSIONS = [undefined, undefined, "1.0.0", "", " ", null, 1, true, ["1"], {}];
const DESCRIPTIONS = [undefined, undefined, "d", "", null, 3, false, ["d"], {}];
const HOLD = ['{"name":"\\ud800"}', '{"name":"p","x":1e400}', '{"name":"p","d":"\\udc00x"}'];
function manifestText() {
  const r = int(20);
  if (r === 0) return { text: pick(["", "{", "null", "[]", '"p"', "5", "true", '\ufeff{"name":"p"}', '{"name":"p",}', "{}"]) };
  if (r === 1) return { text: pick(HOLD), hold: true };
  if (r === 2) return { text: Buffer.from([0x7b, 0x22, 0x6e, 0x61, 0x6d, 0x65, 0x22, 0x3a, 0x22, 0xff, 0x22, 0x7d]) };
  const m = {};
  const name = chance(0.7) ? "p" : pick(NAMES);
  if (name !== undefined) m.name = name;
  const version = pick(VERSIONS);
  if (version !== undefined) m.version = version;
  const description = pick(DESCRIPTIONS);
  if (description !== undefined) m.description = description;
  if (chance(0.2)) m.$schema = pick(["x", "https://agentplugins.dev/schema/v1/plugin.json", 5]);
  if (chance(0.1)) m.skills = pick(["s", ["a", 1], 5]);
  return { text: JSON.stringify(m) };
}

const VERSION_DIRS = ["1.0.0", "1.0.0-beta.1", "1.0.0+b", "abcdef0", "ABCDEF0123", "abcdef", "v1.0.0", "1.0", "main", "1.0.0-", "01.2.3", "0123456789abcdef0123456789abcdef012345678"];
function queryPath(base) {
  const r = int(7);
  const plugin = pick(["p", "q", ".", "plugins"]);
  if (r === 0) return base;
  if (r === 1) return `${base}/home/.claude/plugins/cache/mp/${plugin}/${pick(VERSION_DIRS)}`;
  if (r === 2) return `${base}/home/.cursor/plugins/cache/mp/${plugin}/${pick(VERSION_DIRS)}`;
  if (r === 3) return `${base}/plugins/cache/mp/${plugin}/${pick(VERSION_DIRS)}${chance(0.3) ? "/" : ""}`;
  if (r === 4) return `${base}/plugins/cache/mp/${plugin}/${pick(VERSION_DIRS)}/extra`;
  if (r === 5) return `${base}/x/plugins/cache/${plugin}/${pick(VERSION_DIRS)}`;
  return `${base}/plugins//cache/mp/${plugin}/${pick(VERSION_DIRS)}`;
}

function populate(dir, entries, state, pluginName) {
  const n = int(4);
  for (let k = 0; k < n; k++) {
    const rel = pick(MANIFESTS);
    const path = join(dir, rel);
    const r = int(12);
    if (r === 0) entries.push({ path, kind: "dir" });
    else if (r === 1) entries.push({ path, kind: "link", target: join(ROOT, "nowhere") });
    else if (r === 2) {
      const m = manifestText();
      if (m.hold) state.mayHold = true;
      entries.push({ path, kind: "file", text: m.text.toString("base64"), mode: 0o000 });
    } else {
      const m = manifestText();
      if (m.hold) state.mayHold = true;
      entries.push({ path, kind: "file", text: Buffer.from(m.text).toString("base64"), mode: 0o644 });
    }
  }
  if (chance(0.4)) {
    const nested = pick([join(dir, "plugins", pluginName), join(dir, "plugins", "claude", pluginName), join(dir, pluginName)]);
    if (chance(0.3)) entries.push({ path: nested, kind: "dir" });
    else populate(nested, entries, state, "zz");
  }
}

const cases = [];
for (let i = 0; i < 1500; i++) {
  const base = `${ROOT}/c${i}`;
  record(queryPath(base));
}
// Cache-shaped paths missing `plugins` or `cache` at the cache depth.
for (let i = 1500; i < 1800; i++) {
  const base = `${ROOT}/c${i}`;
  const [a, b] = pick([["plugins", "kache"], ["plugin", "cache"], ["x", "cache"], ["plugins", "x"], ["plugins", "cache"]]);
  record(`${base}/${a}/${b}/mp/${pick(["p", "q"])}/${pick(VERSION_DIRS)}`);
}
// Version folders around the semver suffix pattern `[-+][0-9A-Za-z.-]+`.
for (let i = 1800; i < 1920; i++) {
  const base = `${ROOT}/c${i}`;
  const version = pick(["1.0.0-rc-1", "1.0.0+b-2", "1.0.0-a_b", "1.0.0+\u00e9", "1.0.0-a b", "1.0.0-a/b", "1.0.0--", "1.0.0-.", "1.0.0-a+b", "1.0.0+"]);
  record(`${base}/plugins/cache/mp/p/${version}`);
}
function record(query) {
  const entries = [];
  const state = { mayHold: false };
  const name = query.replace(/\/+$/, "").split("/").filter(Boolean).at(-2) ?? "p";
  if (!chance(0.1)) {
    const dir = query.replace(/\/+$/, "");
    entries.push({ path: dir, kind: "dir" });
    populate(dir, entries, state, chance(0.8) ? name : "q");
  }
  const dedup = new Map();
  for (const e of entries) if (!dedup.has(e.path)) dedup.set(e.path, e);
  const list = [...dedup.values()].filter((e) => ![...dedup.keys()].some((p) => p !== e.path && e.path.startsWith(`${p}/`) && dedup.get(p).kind !== "dir"));
  for (const e of list) {
    mkdirSync(dirname(e.path), { recursive: true });
    if (e.kind === "dir") mkdirSync(e.path, { recursive: true });
    else if (e.kind === "link") symlinkSync(e.target, e.path);
  }
  for (const e of list) {
    if (e.kind !== "file") continue;
    try {
      writeFileSync(e.path, Buffer.from(e.text, "base64"));
      chmodSync(e.path, e.mode);
    } catch {
      e.kind = "skip";
    }
  }
  const out = isPluginInstallRoot(query);
  cases.push({ query, entries: list.filter((e) => e.kind !== "skip"), out, mayHold: state.mayHold });
}
writeFileSync(new URL("./fixtures/install-root.json", import.meta.url), `${JSON.stringify(cases)}\n`);
console.log(`cases ${cases.length}, true ${cases.filter((c) => c.out).length}, mayHold ${cases.filter((c) => c.mayHold).length}`);
