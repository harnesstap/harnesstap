// Records the read side of the host plugin inventories (src/plugins/claude-installed.ts,
// cursor-inventory.ts, cursor-installed.ts, cursor-enablement.ts's MCP folder resolution,
// cursor-local-plugin.ts, host-plugin-manifest.ts, host-plugin-pins.ts and
// services/agent-plugins/schema-registry.ts) for tests/fixtures.rs. Run from the repo root:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-fixtures.mjs
//
// Each scenario builds a tree under HOME from `tree` ops (dir, file, bytes, link, then mtime),
// then records calls against it. The Rust test rebuilds the same tree at the same HOME.
import { mkdirSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import * as claude from "../../../src/plugins/claude-installed.ts";
import * as cursorInventory from "../../../src/plugins/cursor-inventory.ts";
import * as cursorInstalled from "../../../src/plugins/cursor-installed.ts";
import * as enablement from "../../../src/plugins/cursor-enablement.ts";
import * as local from "../../../src/plugins/cursor-local-plugin.ts";
import * as manifest from "../../../src/plugins/host-plugin-manifest.ts";
import * as pins from "../../../src/plugins/host-plugin-pins.ts";
import * as schemas from "../../../src/services/agent-plugins/schema-registry.ts";

const HOME = "/tmp/ht-host-plugins-fixture";

let seed = 0x5eed17;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => { const v = xs[Math.floor(rand() * xs.length)]; return typeof v === "symbol" ? v : structuredClone(v); };
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;
const UNDEF = Symbol("undef");
const obj = (pairs) => {
  const out = {};
  for (const [k, v] of pairs) if (v !== UNDEF) out[k] = v;
  return out;
};

const capture = (fn) => {
  try {
    const result = fn();
    return { result: result === undefined ? null : result };
  } catch (error) {
    return { error: { name: error.name, message: error.message } };
  }
};

// ---- tree building ----
// Ops that clash with earlier ones (a file where a folder is, ...) are dropped, so the
// recorded list replays without errors.
function buildTree(ops) {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  return ops.filter((op) => {
    try {
      applyOp(op);
      return true;
    } catch {
      return false;
    }
  });
}
function applyOp(op) {
  {
    const path = `${HOME}/${op[1]}`;
    if (op[0] === "dir") mkdirSync(path, { recursive: true });
    else if (op[0] === "file" || op[0] === "bytes") {
      mkdirSync(dirname(path), { recursive: true });
      writeFileSync(path, op[0] === "file" ? op[2] : Buffer.from(op[2], "base64"));
    } else if (op[0] === "link") {
      mkdirSync(dirname(path), { recursive: true });
      symlinkSync(op[2], path);
    } else if (op[0] === "mtime") {
      const when = new Date(op[2]);
      utimesSync(path, when, when);
    } else throw new Error(op[0]);
  }
}

// ---- value pools ----
const NAMES = ["alpha", "beta", "gamma", "Zeta", "é-plug", "a b", "dup", "x", "plugin-x", "superpowers"];
const MARKETS = ["market", "cursor-public", "local", "Team", "m2", "ø", ""];
const VERSIONS = ["1.0.0", "2.3.4-beta.1", "unknown", "", 0, 3, 1.5, null, true, {}, ["1"], UNDEF];
const DESCRIPTIONS = ["A plugin", "  padded  ", "", "\u00a0\t", null, UNDEF, UNDEF, 5, ["d"]];
const SCHEMA_IDS = [
  schemas.AP_SCHEMA_URL, schemas.AP_MCP_SCHEMA_URL, ...schemas.AP_LEGACY_SCHEMA_URLS,
  "https://agent-plugins.org/schemas/2.0.0/plugin.schema.json", "https://agent-plugins.org/schemas/",
  "https://agent-plugins.org/schemas", "https://example.com/schema.json", "", " " + schemas.AP_SCHEMA_URL,
];
const SCHEMA_VALUES = [...SCHEMA_IDS, 5, null, true, {}, [schemas.AP_SCHEMA_URL], UNDEF];

function manifestDoc(name) {
  const doc = obj([
    ["name", chance(0.85) ? name : pick(["", 0, 7, null, { n: 1 }, ["a", "b"], true, UNDEF])],
    ["version", chance(0.3) ? UNDEF : pick(VERSIONS)],
    ["description", chance(0.2) ? pick(DESCRIPTIONS) : chance(0.5) ? `About ${name}` : UNDEF],
    ["repository", chance(0.3) ? pick(["https://github.com/o/r", 3, null]) : UNDEF],
    ["homepage", chance(0.3) ? pick(["https://h.example", ""]) : UNDEF],
    ["$schema", chance(0.3) ? pick(SCHEMA_VALUES) : UNDEF],
    ["extra", chance(0.2) ? { nested: true } : UNDEF],
  ]);
  return doc;
}
function jsonText(value) {
  const r = rand();
  if (r < 0.04) return "{not json";
  if (r < 0.06) return "\ufeff" + JSON.stringify(value);
  if (r < 0.08) return pick(["null", "5", "\"str\"", "[]", "[{\"name\":\"arr\"}]", ""]);
  return JSON.stringify(value, null, chance(0.5) ? 2 : 0);
}

// ---- Claude ----
const CLAUDE_MANIFEST_PATHS = [...manifest.HOST_PLUGIN_MANIFEST_RELATIVE_PATHS];
function claudeScenario() {
  const ops = [];
  const plugins = {};
  const refs = [];
  const nRefs = int(5);
  for (let i = 0; i < nRefs; i++) {
    const ref = chance(0.85)
      ? `${pick(NAMES)}@${pick(MARKETS)}`
      : pick(["gamma", "@x", "a@b@c", "__proto__", "0", "constructor", "toString", "length", "é@m"]);
    refs.push(ref);
    if (chance(0.05)) { plugins[ref] = pick(["", "ab", 5, null, true, {}]); continue; }
    const records = [];
    const nRecords = 1 + int(chance(0.3) ? 3 : 1);
    for (let j = 0; j < nRecords; j++) {
      if (chance(0.03)) { records.push(pick([null, 5, "s", [], true])); continue; }
      const rel = `cache/${i}-${j}/${pick(NAMES)}/v${int(3)}`;
      const installPath = chance(0.06)
        ? pick(["", 5, null, {}, [], true, -0, UNDEF])
        : chance(0.5) ? `${HOME}/.claude/plugins/${rel}` : chance(0.8) ? rel : `../outside/${rel}`;
      if (typeof installPath === "string" && installPath && chance(0.8)) {
        const dir = installPath.startsWith("/") ? installPath.slice(HOME.length + 1) : `.claude/plugins/${installPath}`;
        ops.push(["dir", dir]);
        const nManifests = int(3);
        for (let k = 0; k < nManifests; k++) {
          ops.push(["file", `${dir}/${pick(CLAUDE_MANIFEST_PATHS)}`, jsonText(manifestDoc(ref.split("@")[0] || "n"))]);
        }
        if (chance(0.05)) ops.push(["dir", `${dir}/${pick(CLAUDE_MANIFEST_PATHS)}`]);
      }
      records.push(obj([
        ["scope", pick(["user", "user", "project", "local", 5, null, UNDEF])],
        ["installPath", installPath],
        ["version", pick(VERSIONS)],
        ["installedAt", chance(0.3) ? "2026-01-01T00:00:00.000Z" : UNDEF],
        ["gitCommitSha", pick(["abc123", "", 0, UNDEF, UNDEF])],
      ]));
    }
    plugins[ref] = records;
  }
  let file = obj([["version", chance(0.8) ? 2 : pick([1, "2", UNDEF])], ["plugins", plugins], ["extraKey", chance(0.2) ? { keep: 1 } : UNDEF]]);
  if (chance(0.06)) file = obj([["version", 2], ["plugins", pick(["", "ab", 5, 0, null, true, [[{ installPath: "/abs", scope: "user" }]], UNDEF])]]);
  let text = JSON.stringify(file, null, 2);
  if (chance(0.04)) text = pick(["{oops", "null", "5", "\"str\"", "[]", "\ufeff{}", "0", "false"]);
  if (!chance(0.04)) ops.push(["file", ".claude/plugins/installed_plugins.json", text]);
  refs.push(pick(["missing@m", "__proto__", "length", "0", "hasOwnProperty"]));
  return { ops, refs };
}

function claudeCalls(refs) {
  const calls = [];
  const push = (fn, args, run) => calls.push({ fn, args, ...capture(run) });
  push("loadInstalled", [], () => claude.loadInstalled(HOME));
  push("listInstalledRefScopes", [], () => claude.listInstalledRefScopes(HOME).map((r) => ({ ref: r.ref, scope: r.scope })));
  push("listInstalledPluginPinCreateInputs", [], () => claude.listInstalledPluginPinCreateInputs(HOME));
  push("readInstalledPluginsFile", [], () => claude.readInstalledPluginsFile(HOME));
  for (const ref of refs) {
    push("getInstalledPluginRecord", [ref], () => claude.getInstalledPluginRecord(HOME, ref));
  }
  push("getInstalledPluginInstallPath", [refs[0], null], () => claude.getInstalledPluginInstallPath(HOME, refs[0]));
  const candidates = refs.filter(() => chance(0.5));
  push("getInstalledPluginInstallPath", [refs[refs.length - 1], candidates], () =>
    claude.getInstalledPluginInstallPath(HOME, refs[refs.length - 1], candidates));
  return calls;
}

// ---- Cursor ----
let clock = Date.parse("2026-01-01T00:00:00.000Z");
function cursorManifestOps(dir, name, ops, kind = pick(["cursor", "cursor", "root", "claude", "none", "several"])) {
  const put = (rel) => ops.push(["file", `${dir}/${rel}`, jsonText(manifestDoc(name))]);
  if (kind === "cursor") put(".cursor-plugin/plugin.json");
  if (kind === "root" || kind === "several") {
    put("plugin.json");
    const signal = pick(["skills", "mcp", "none", "schema"]);
    if (signal === "skills") ops.push(["dir", `${dir}/skills`]);
    if (signal === "mcp") ops.push(["file", `${dir}/mcp.json`, "{}"]);
  }
  if (kind === "claude" || kind === "several") put(".claude-plugin/plugin.json");
  if (kind === "several" && chance(0.5)) put(".cursor-plugin/plugin.json");
}

function cursorScenario() {
  const ops = [];
  const mtimes = [];
  const base = ".cursor/plugins";
  const versionDirs = (parent, name) => {
    const n = int(4);
    const shared = clock;
    for (let v = 0; v < n; v++) {
      const vname = pick(["0a1b2c", "ffff", "1.0.0", "2.0.0", "Ω", "zz", "a", "😀", "\uffef"]) + (chance(0.3) ? `${v}` : "");
      const dir = `${parent}/${vname}`;
      if (chance(0.08)) { ops.push(["file", dir, "not a dir"]); continue; }
      if (chance(0.05)) { ops.push(["link", dir, `${HOME}/${parent}`]); continue; }
      ops.push(["dir", dir]);
      cursorManifestOps(dir, name, ops);
      mtimes.push(["mtime", dir, chance(0.3) ? shared : (clock += 1000 + int(5) * 1000) - int(3) * 2500]);
    }
  };
  if (chance(0.9)) {
    if (chance(0.04)) ops.push(["file", `${base}/cache`, "file"]);
    else {
      const nMarkets = int(4);
      for (let m = 0; m < nMarkets; m++) {
        const market = pick(MARKETS.filter(Boolean)) + (chance(0.3) ? m : "");
        if (chance(0.05)) { ops.push(["file", `${base}/cache/${market}`, "x"]); continue; }
        ops.push(["dir", `${base}/cache/${market}`]);
        const nPlugins = int(4);
        for (let p = 0; p < nPlugins; p++) {
          const name = pick(NAMES);
          if (chance(0.05)) { ops.push(["file", `${base}/cache/${market}/${name}`, "x"]); continue; }
          ops.push(["dir", `${base}/cache/${market}/${name}`]);
          versionDirs(`${base}/cache/${market}/${name}`, name);
        }
      }
    }
  }
  if (chance(0.7)) {
    if (chance(0.03)) ops.push(["file", `${base}/local`, "file"]);
    else {
      const n = int(4);
      for (let i = 0; i < n; i++) {
        const folder = pick([...NAMES, ".hidden", "..dots", "x--m"]) + (chance(0.3) ? i : "");
        if (chance(0.06)) { ops.push(["file", `${base}/local/${folder}`, "x"]); continue; }
        const dir = `${base}/local/${folder}`;
        ops.push(["dir", dir]);
        cursorManifestOps(dir, pick(NAMES), ops);
        if (chance(0.5)) {
          const sidecar = pick([
            { schema: local.CURSOR_LOCAL_PLUGIN_SCHEMA, origin_ref: `${pick(NAMES)}@${pick(MARKETS)}` },
            { schema: local.CURSOR_LOCAL_PLUGIN_SCHEMA, origin_ref: "noat" },
            { schema: local.CURSOR_LOCAL_PLUGIN_SCHEMA, origin_ref: "@lead" },
            { schema: local.CURSOR_LOCAL_PLUGIN_SCHEMA, origin_ref: 5 },
            { schema: "urn:other", origin_ref: "a@b" },
            [local.CURSOR_LOCAL_PLUGIN_SCHEMA],
          ]);
          ops.push(["file", `${dir}/${local.CURSOR_LOCAL_PLUGIN_SIDECAR}`, jsonText(sidecar)]);
        }
      }
    }
  }
  if (chance(0.6)) {
    const host = `${base}/marketplaces/github.com`;
    if (chance(0.04)) ops.push(["file", host, "file"]);
    else {
      const n = int(4);
      for (let i = 0; i < n; i++) {
        const owner = pick(["anthropics", "_cache", "Org", "market", "cursor-public"]);
        if (chance(0.05)) { ops.push(["file", `${host}/${owner}`, "x"]); continue; }
        const repo = pick(["repo", "plugins", "x"]) + i;
        ops.push(["dir", `${host}/${owner}/${repo}`]);
        versionDirs(`${host}/${owner}/${repo}`, pick(NAMES));
      }
    }
  }
  if (chance(0.7)) {
    const root = ".cursor/projects/mcps";
    if (chance(0.04)) ops.push(["file", root, "file"]);
    else {
      const n = int(5);
      for (let i = 0; i < n; i++) {
        const name = pick(NAMES);
        const folder = pick([
          `plugin-${name}`, `plugin-${name}-${name}`, `plugin-${name}-plugin-${name}`, `plugin-${pick(MARKETS)}-${name}`,
          "plugin-", "plugin--", "plugin-a-b", "plugin-a-a-a", "server-x", `plugin-${name}-other`, "plugin-x-plugin-y",
        ]);
        if (chance(0.06)) { ops.push(["file", `${root}/${folder}`, "x"]); continue; }
        ops.push(["dir", `${root}/${folder}`]);
        if (chance(0.5)) {
          const rel = pick(["SERVER_METADATA.json", ".cursor-plugin/plugin.json", ".claude-plugin/plugin.json", "plugin.json"]);
          const doc = obj([
            [pick(["pluginPath", "installPath", "path", "serverPath"]), chance(0.5) ? pick([
              `${HOME}/.cursor/plugins/cache/${pick(MARKETS)}/${name}/abc`, `C:\\Users\\u\\.cursor\\plugins\\cache\\mk\\${name}\\sha`,
              "/x/.cursor/plugins/cache/", "/x/.cursor/plugins/cache/mk", "/x/.cursor/plugins/cache//mk//p/", "  /y/.cursor/plugins/cache/a/b  ", "/elsewhere", 5,
            ]) : UNDEF],
            [pick(["pluginRef", "ref", "pluginId"]), chance(0.5) ? pick([`${name}@mk`, "@lead", "noat", " a@b ", "a@", 3]) : UNDEF],
            [pick(["pluginName", "plugin", "name"]), chance(0.5) ? pick([name, "plugin-x", "  ", " spaced ", null]) : UNDEF],
          ]);
          ops.push(["file", `${root}/${folder}/${rel}`, jsonText(doc)]);
        }
      }
    }
  }
  return { ops: [...ops, ...mtimes] };
}

function cursorCalls() {
  const calls = [];
  const push = (fn, args, run) => {
    cursorInventory.clearCursorPluginInstallsCache();
    calls.push({ fn, args, ...capture(run) });
  };
  push("listCursorPluginInstalls", [], () => cursorInventory.listCursorPluginInstalls(HOME));
  push("listCursorPluginPinCreateInputs", [], () => cursorInstalled.listCursorPluginPinCreateInputs(HOME));
  push("listCursorPluginFootprintNames", [], () => [...cursorInventory.listCursorPluginFootprintNames(HOME)]);
  cursorInventory.clearCursorPluginInstallsCache();
  let rows = [];
  try { rows = cursorInventory.listCursorPluginInstalls(HOME); } catch {}
  const refs = [...rows.map((r) => r.ref), "missing@x"];
  for (const ref of refs.slice(0, 4)) {
    push("getInstalledCursorPluginInstallPath", [ref], () => cursorInstalled.getInstalledCursorPluginInstallPath(HOME, ref));
  }
  const cached = rows.map((r) => ({ name: r.name, ref: r.ref }));
  for (const folder of ["plugin-alpha", "plugin-alpha-alpha", "plugin-market-beta", "plugin-x", "server", "plugin-"]) {
    push("resolveCursorMcpFolderPlugin", [folder, cached], () => enablement.resolveCursorMcpFolderPlugin(HOME, folder, cached));
  }
  return calls;
}

// ---- pure ----
function pureCalls() {
  const calls = [];
  const push = (fn, args, run) => calls.push({ fn, args, ...capture(run) });
  const folders = [
    "plugin-", "plugin-a", "plugin-a-a", "plugin-a-plugin-a", "plugin-a-plugin-b", "plugin-ab-ab", "plugin-a-b",
    "plugin--", "plugin---", "plugin-a-", "plugin--a", "plugin-a--a", "plugin-é-é", "plugin-😀-😀", "plugin-x-plugin-",
    "plugin--plugin-", "plugin-plugin-plugin-plugin", "plugin-a-plugin-a-plugin-a", "plugin-a-a-plugin-b", "x-a-a", "Plugin-a",
    "plugin-a-b-a-b", "plugin-ab-a", "plugin-a-plugin-a-a",
  ];
  for (const f of folders) push("pluginNameFromMcpFolder", [f], () => enablement.pluginNameFromMcpFolder(f));
  push("pluginNamesFromMcpFolders", [folders], () => [...enablement.pluginNamesFromMcpFolders(folders)]);
  for (const r of ["a@b", "@b", "a@", "a", "", "a@b@c", "@", "@@", "é@ø"]) push("parsePluginRef", [r], () => manifest.parsePluginRef(r));
  for (const s of SCHEMA_IDS) push("lookupApSchema", [s], () => {
    const out = schemas.lookupApSchema(s);
    return out.kind === "current" ? { kind: out.kind, version: out.version.version } : out;
  });
  for (const v of SCHEMA_VALUES.filter((x) => x !== UNDEF)) {
    push("isAgentPluginsSchemaId", [v], () => schemas.isAgentPluginsSchemaId(v));
    push("isAgentPluginsRootManifest", [{ name: "n", $schema: v }], () => manifest.isAgentPluginsRootManifest({ name: "n", $schema: v }));
  }
  push("isAgentPluginsRootManifest", [{ name: "n" }], () => manifest.isAgentPluginsRootManifest({ name: "n" }));
  for (const v of ["  a/b\\c  ", "...x", ".", "", "  ", "a", "./a", "\u00a0.x", "a..b", "/lead"]) {
    push("sanitizeCursorLocalFolderSegment", [v], () => local.sanitizeCursorLocalFolderSegment(v));
    push("cursorLocalPluginFolderName", [v, "mk", true], () => local.cursorLocalPluginFolderName(v, "mk", true));
    push("cursorLocalPluginFolderName", [v, "", true], () => local.cursorLocalPluginFolderName(v, "", true));
    push("cursorLocalPluginFolderName", [v, ".m/x", false], () => local.cursorLocalPluginFolderName(v, ".m/x", false));
    push("cursorLocalPluginSidecarContent", [v], () => local.cursorLocalPluginSidecarContent(v));
  }
  const refs = ["a@m", "B@m", "b@m", "á@m", "a@local", "c", "a@m ", "_x@m", "10@m", "9@m", "@m"];
  for (let i = 0; i < 300; i++) {
    const installs = [];
    const n = int(6);
    for (let j = 0; j < n; j++) {
      installs.push(obj([
        ["ref", pick(refs)],
        ["platformId", pick(["cursor", "claude-code"])],
        ["name", pick(["", "nm", 0, 5, { o: 1 }, null])],
        ["version", pick(VERSIONS)],
        ["versionSource", pick(["manifest", "git_sha", "unknown"])],
        ["scope", pick(["user", "project", "local", null, UNDEF])],
        ["enabled", chance(0.7)],
        ["installPath", chance(0.5) ? `/p/${j}` : UNDEF],
        ["metadata", chance(0.6) ? obj([["description", pick(DESCRIPTIONS)], ["homepage", pick(["h", UNDEF])]]) : UNDEF],
        ["tag", j],
      ]));
    }
    push("dedupePluginInstalls", [installs], () => pins.dedupePluginInstalls(installs));
    for (const install of installs.slice(0, 2)) {
      push("pluginInstallToPinInput", [install, "src"], () => pins.pluginInstallToPinInput(install, "src"));
    }
  }
  return calls;
}

// Hand-built trees for the cases the random ones rarely reach.
function handmade() {
  const out = [];
  const cm = (name, extra = {}) => JSON.stringify({ name, ...extra });
  const c = ".cursor/plugins/cache";
  const t = Date.parse("2026-02-01T00:00:00.000Z");
  out.push({ name: "hand-cursor-ties-and-names", ops: [
    // Equal mtimes: the later name in UTF-16 order wins, which is not byte order here.
    ["file", `${c}/mk/tie/\uffef/.cursor-plugin/plugin.json`, cm("tie", { version: "bmp" })],
    ["file", `${c}/mk/tie/😀/.cursor-plugin/plugin.json`, cm("tie", { version: "astral" })],
    ["file", `${c}/mk/tie2/a/.cursor-plugin/plugin.json`, cm("tie2", { version: "a" })],
    ["file", `${c}/mk/tie2/b/.cursor-plugin/plugin.json`, cm("tie2", { version: "b" })],
    ["file", `${c}/mk/alpha/v1/.cursor-plugin/plugin.json`, cm("alpha")],
    ["file", `${c}/m1/seven/v1/.cursor-plugin/plugin.json`, cm(7)],
    ["file", `${c}/m2/seven/v1/.cursor-plugin/plugin.json`, cm(7)],
    ["file", `${c}/m3/flag/v1/.cursor-plugin/plugin.json`, cm(true)],
    ["file", `${c}/m4/flag/v1/.cursor-plugin/plugin.json`, cm(true)],
    ["file", `${c}/m5/obj/v1/.cursor-plugin/plugin.json`, cm({ o: 1 })],
    ["file", `${c}/m6/obj/v1/.cursor-plugin/plugin.json`, cm({ o: 1 })],
    // An MCP folder whose manifest names a plugin a cache row already has.
    ["file", ".cursor/projects/mcps/plugin-zzz/SERVER_METADATA.json", JSON.stringify({ pluginName: "alpha" })],
    // Two folders naming the same new plugin: the second is skipped by name.
    ["file", ".cursor/projects/mcps/plugin-b1/SERVER_METADATA.json", JSON.stringify({ pluginName: "beta" })],
    ["file", ".cursor/projects/mcps/plugin-b2/SERVER_METADATA.json", JSON.stringify({ pluginRef: "beta@other" })],
    ["dir", ".cursor/projects/mcps/plugin--"],
    ["mtime", `${c}/mk/tie/\uffef`, t], ["mtime", `${c}/mk/tie/😀`, t],
    ["mtime", `${c}/mk/tie2/a`, t], ["mtime", `${c}/mk/tie2/b`, t],
  ], calls: cursorCalls });
  const cp = ".claude/plugins";
  const rec = (installPath, version, extra = {}) => ({ scope: "user", installPath, version, gitCommitSha: "abc", ...extra });
  const mf = (dir, version) => ["file", `${cp}/${dir}/.claude-plugin/plugin.json`, JSON.stringify({ name: "p", version })];
  out.push({ name: "hand-claude-versions-and-paths", ops: [
    mf("b/true", true), mf("b/three", 3), mf("b/str", "1.0"), mf("b/obj", { v: 1 }), mf("b/arr", ["1"]), mf("b/other", "2.0"),
    ["dir", `${cp}/a/b`], ["dir", `${cp}/y`],
    ["file", `${cp}/installed_plugins.json`, JSON.stringify({ version: 2, plugins: {
      "t@m": [rec("b/true", true), rec("b/true", false), rec("b/true", 1)],
      "n@m": [rec("b/three", 3), rec("b/three", 3.0), rec("b/three", "3")],
      "s@m": [rec("b/str", "1.0"), rec("b/obj", { v: 1 }), rec("b/arr", ["1"]), rec("b/other", "1.0"), rec("b/other", undefined)],
      "p@m": [rec("a/b/", "1"), rec("./x/../y", "1"), rec("../../../../../../../../z", "1"), rec("../../../../../../../..", "1"),
        rec("x/./", "1"), rec("/abs//q/../", "1"), rec("a//b", "1")],
    } })],
  ], calls: () => claudeCalls(["t@m", "p@m", "s@m"]) });
  out.push({ name: "hand-claude-array-plugins", ops: [
    ["file", `${cp}/installed_plugins.json`, JSON.stringify({ plugins: [[{ installPath: "/a", scope: "user" }], [{ installPath: "/b" }], "xyz"] })],
  ], calls: () => claudeCalls(["0", "1", "01", "2", "4294967295", "4294967296", "length", "-0"]) });
  out.push({ name: "hand-claude-string-plugins", ops: [
    ["file", `${cp}/installed_plugins.json`, JSON.stringify({ plugins: "abc" })],
  ], calls: () => claudeCalls(["0", "1", "01", "3", "length"]) });
  return out;
}

const scenarios = [];
scenarios.push({ name: "pure", tree: [], calls: pureCalls() });
for (const hand of handmade()) {
  const tree = buildTree(hand.ops);
  if (tree.length !== hand.ops.length) throw new Error(`${hand.name}: an op failed`);
  scenarios.push({ name: hand.name, tree, calls: hand.calls() });
}
for (let i = 0; i < 300; i++) {
  const { ops, refs } = claudeScenario();
  const tree = buildTree(ops);
  scenarios.push({ name: `claude-${i}`, tree, calls: claudeCalls(refs) });
}
for (let i = 0; i < 300; i++) {
  const { ops } = cursorScenario();
  const tree = buildTree(ops);
  scenarios.push({ name: `cursor-${i}`, tree, calls: cursorCalls() });
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/host-plugins.json", import.meta.url), `${JSON.stringify({ home: HOME, total, scenarios })}\n`);
const errors = scenarios.flatMap((s) => s.calls.filter((c) => c.error).map((c) => `${c.fn}: ${c.error.message}`));
console.log(`${scenarios.length} scenarios, ${total} calls, ${errors.length} errors`);
const counts = {};
for (const e of errors) counts[e] = (counts[e] ?? 0) + 1;
console.log(Object.entries(counts).sort((a, b) => b[1] - a[1]).slice(0, 15));
