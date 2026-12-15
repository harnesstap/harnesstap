// Records what a global profile apply plans to leave behind, for tests/global_cleanup_fixtures.rs:
// the exports of src/services/global-profile-cleanup.ts, src/services/claude-plugin-registration-prune.ts
// and `claudeChangedMarketplaces`, over random homes: Claude's installed_plugins.json (records
// HarnessTap wrote, records Claude Code wrote, rows that are no records, broken JSON),
// known_marketplaces.json (as HarnessTap wrote it, changed since, the user's), settings.json with
// the key and marketplace records HarnessTap keeps, host plugin folders with their records
// (created, adopted, version 1), user files and links in them, skills, MCP configs (owned, edited,
// the user's) and the snapshots of several profiles. The prune runs dry, then for real: the files
// it leaves and HarnessTap's records are compared too.
// Run from the repo root under Node (linux, with node_modules):
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-global-cleanup-fixtures.mjs
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import Module from "node:module";
import { dirname, join } from "node:path";
import { DatabaseSync } from "node:sqlite";

class SqliteShim {
  constructor(path) {
    this.db = new DatabaseSync(path);
  }
  prepare(sql) {
    return this.db.prepare(sql);
  }
  exec(sql) {
    return this.db.exec(sql);
  }
  close() {
    this.db.close();
  }
  pragma(sql) {
    return this.db.prepare(`PRAGMA ${sql}`).all();
  }
  transaction(fn) {
    const run = (...args) => {
      this.db.exec("BEGIN");
      try {
        const result = fn(...args);
        this.db.exec("COMMIT");
        return result;
      } catch (error) {
        this.db.exec("ROLLBACK");
        throw error;
      }
    };
    return Object.assign(run, { immediate: run, deferred: run, exclusive: run });
  }
}
const load = Module._load;
Module._load = function (request, ...rest) {
  return request === "better-sqlite3" ? SqliteShim : load.call(this, request, ...rest);
};

const HOME = "/tmp/ht-global-cleanup-fixture";
const HT = `${HOME}/.harnesstap`;
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = HT;

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const cleanup = await import("../../../src/services/global-profile-cleanup.ts");
const prune = await import("../../../src/services/claude-plugin-registration-prune.ts");
const { claudeChangedMarketplaces } = await import("../../../src/services/claude-marketplace-registration.ts");
const { recordedHostPluginViewPaths } = await import("../../../src/services/package-cache/host-plugin-views.ts");
const { recordAddedEnabledKeys } = await import("../../../src/services/claude-enabled-plugin-keys.ts");
const { recordAddedSettingsMarketplaces } = await import("../../../src/services/claude-settings-marketplaces.ts");

let seed = 0xc1ea;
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
const some = (xs, p) => xs.filter(() => chance(p));
const sha = (text) => createHash("sha256").update(text).digest("hex");

const PLUGINS = ["a@mp", "b@mp", "c@other", "d@10", "e@Émile", "bare", "@mp", "7"];
const marketOf = (ref) => ref.slice(ref.lastIndexOf("@") + 1) || "none";
const nameOf = (ref) => ref.split("@")[0] || "noname";
const viewOf = (ref, version) => `.claude/plugins/cache/${marketOf(ref)}/${nameOf(ref)}/${version}`;
const marketDir = (mp) => `.claude/plugins/marketplaces/${mp}`;
const MARKETS = ["mp", "other", "10", "Émile"];
const HARNESSES = ["claude-code", "cursor", "copilot-cli", "codex", "gemini-cli", "windsurf", "no-such"];
const MCPS = [".cursor/mcp.json", ".copilot/mcp-config.json", ".codeium/windsurf/mcp_config.json", ".mcp.json", "x/MCP.json"];
const PLAIN = [
  ".claude/skills/review/SKILL.md", ".cursor/skills/review/SKILL.md", ".agents/skills/review/SKILL.md", ".claude/Skills/Deploy/skill.MD",
  "skills//SKILL.md", ".cursor/skills-cursor/own/SKILL.md", ".claude/settings.json", ".codex/config.toml", "AGENTS.md", ".claude/CLAUDE.md",
  ".claude/agents/x.md", ".claude.json", ".claude/plugins/installed_plugins.json", ".claude/plugins/known_marketplaces.json", "",
];

const write = (rel, text) => {
  mkdirSync(dirname(join(HOME, rel)), { recursive: true });
  writeFileSync(join(HOME, rel), text);
};

function tree() {
  const out = [];
  const walk = (rel) => {
    for (const name of readdirSync(join(HOME, rel)).sort()) {
      const child = rel ? `${rel}/${name}` : name;
      if (child.startsWith(".harnesstap/harnesstap.db") || child.startsWith(".harnesstap/backups") || child === ".harnesstap/cache/removed-ownership") continue;
      const st = lstatSync(join(HOME, child));
      if (st.isSymbolicLink()) out.push({ path: child, link: readlinkSync(join(HOME, child)) });
      else if (st.isDirectory()) walk(child);
      else {
        const text = readFileSync(join(HOME, child), "utf8");
        out.push(/^x{100,}$/.test(text) ? { path: child, xs: text.length } : { path: child, text });
      }
    }
  };
  walk("");
  return out;
}

const ser = (v) => {
  if (v instanceof Map) return [...v].map(([k, w]) => [k, ser(w)]);
  if (v instanceof Set) return [...v].sort();
  return v;
};

const cases = [];
for (let i = 0; i < 360; i++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HT, { recursive: true });
  const sql = ["PRAGMA foreign_keys=OFF"];

  // Host plugin folders, their records and what is in them.
  const views = {};
  const viewFiles = [];
  const refs = some(PLUGINS, 0.5);
  const legacy = chance(0.06);
  for (const ref of refs) {
    for (const version of some(["1.0", "2.0"], 0.7)) {
      const view = viewOf(ref, version);
      const files = {};
      for (const f of some(["README.md", "skills/x/SKILL.md", "CLAUDE.md", "AGENTS.md", "10", ".mcp.json"], 0.5)) {
        files[f] = sha(f);
        if (chance(0.9)) write(`${view}/${f}`, f);
        viewFiles.push(`${view}/${f}`);
      }
      if (chance(0.3)) write(`${view}/user/notes.md`, "mine");
      if (chance(0.15)) {
        mkdirSync(join(HOME, view), { recursive: true });
        symlinkSync("/nowhere", join(HOME, view, "link"));
      }
      if (chance(0.85)) views[`${HOME}/${view}`] = { created: chance(0.75), files, ...(chance(0.1) ? { legacy: true } : {}) };
    }
  }
  if (Object.keys(views).length) write(".harnesstap/cache/host-plugin-views.json", JSON.stringify(legacy ? Object.keys(views) : { version: 2, views }));

  // Claude's registries.
  const ours = (ref, version) => ({ scope: "user", installPath: `${HOME}/${viewOf(ref, version)}`, version });
  const row = (ref) => {
    const version = pick(["1.0", "2.0"]);
    const r = int(12);
    if (r < 7) return ours(ref, version);
    if (r < 10) return { ...ours(ref, version), installedAt: "2025-01-01T00:00:00.000Z" };
    if (r === 10) return { ...ours(ref, version), installPath: pick([`cache/${marketOf(ref)}/${nameOf(ref)}/${version}`, "/elsewhere/p", HOME, `${HOME}/../x`]) };
    return pick([null, 5, {}, { installPath: 5 }]);
  };
  const installed = { version: 2, plugins: {} };
  for (const ref of some(PLUGINS, 0.45)) installed.plugins[ref] = chance(0.05) ? pick([null, {}, "x"]) : Array.from({ length: chance(0.8) ? 1 : int(3) }, () => row(ref));
  if (chance(0.05)) installed.extra = 1;
  if (chance(0.05)) installed.plugins = pick([null, []]);
  if (chance(0.9)) write(prune.CLAUDE_INSTALLED_PLUGINS_PATH, chance(0.06) ? pick(["", "{", "[]", "null"]) : JSON.stringify(installed, null, pick([2, 4, 0])));

  const URLS = { mp: "https://github.com/o/mp", other: "https://gitlab.com/o/other.git", 10: "https://github.com/o/ten" };
  write(".harnesstap/config.jsonc", JSON.stringify({ plugins: { marketplaces: some(Object.keys(URLS), 0.8).map((name) => ({ name, url: URLS[name], platforms: ["claude-code"] })) } }));
  const source = (mp) => (mp === "other" ? { source: "git", url: URLS.other } : { source: "github", repo: URLS[mp]?.slice(19) ?? "o/e" });
  const known = {};
  for (const mp of some(MARKETS, 0.6)) {
    const clone = chance(0.25);
    known[mp] = { source: source(mp), installLocation: clone ? `${HOME}/clones/${mp}` : `${HOME}/${marketDir(mp)}`, lastUpdated: "2025-05-05T00:00:00.000Z", autoUpdate: chance(0.15) };
    if (clone && chance(0.8)) {
      write(`clones/${mp}/a.txt`, "x".repeat(pick([1, 1535, 1536, 1400000, 1600000].slice(0, i % 6 === 0 ? 5 : 3))));
      write(`clones/${mp}/sub/b.txt`, "y".repeat(int(700)));
    }
    if (chance(0.05)) known[mp] = pick([null, "x", []]);
  }
  for (const mp of some(MARKETS, 0.55)) write(`${marketDir(mp)}/.claude-plugin/marketplace.json`, JSON.stringify({ name: mp, owner: { name: chance(0.85) ? "HarnessTap" : "Someone" }, plugins: [] }));
  if (chance(0.9)) write(".claude/plugins/known_marketplaces.json", chance(0.05) ? pick(["{", "[]", ""]) : JSON.stringify(known, null, pick([2, 0])));

  const settings = {};
  if (chance(0.5)) settings.model = "opus";
  if (chance(0.8)) settings.enabledPlugins = Object.fromEntries(some(PLUGINS, 0.6).map((r) => [r, chance(0.9)]));
  if (chance(0.7)) settings.extraKnownMarketplaces = Object.fromEntries(some(MARKETS, 0.6).map((m) => [m, { source: source(m) }]));
  if (chance(0.5)) settings.zz = { k: [1, 2] };
  if (chance(0.9)) {
    const text = chance(0.04) ? "{ broken" : `${chance(0.1) ? "// mine\n" : ""}${JSON.stringify(settings, null, pick([2, 4]))}\n`;
    write(prune.CLAUDE_SETTINGS_PATH, text);
    const path = join(HOME, prune.CLAUDE_SETTINGS_PATH);
    const strict = JSON.stringify(settings);
    if (chance(0.85)) recordAddedEnabledKeys(path, JSON.stringify({ enabledPlugins: Object.fromEntries(some(PLUGINS, 0.2).map((r) => [r, true])) }), strict);
    if (chance(0.85)) recordAddedSettingsMarketplaces(path, JSON.stringify({ extraKnownMarketplaces: Object.fromEntries(some(MARKETS, 0.2).map((m) => [m, {}])) }), strict);
  }

  // MCP configs and what HarnessTap says it wrote.
  for (const [k, path] of some(MCPS, 0.6).entries()) {
    write(path, `{"mcpServers":{"${k}":{}}}`);
    if (chance(0.6)) {
      const hash = chance(0.8) ? sha(`{"mcpServers":{"${k}":{}}}`) : "edited";
      sql.push(`INSERT INTO resource_materializations (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at) VALUES ('m${k}','r','global',NULL,'${HOME}','cursor','${path}','edit-file','k','${hash}',0,'t','t')`);
    }
    if (chance(0.1)) sql.push(`INSERT INTO preexisting_paths (id, root_path, path, content_hash, created_at) VALUES ('p${k}','${HOME}','${path}','','t')`);
  }

  // Snapshots of three profiles.
  const manifests = MARKETS.map((m) => `${marketDir(m)}/.claude-plugin/marketplace.json`);
  const POOL = [...PLAIN, ...MCPS, ...viewFiles, ...manifests, `${marketDir("mp")}/plugins/a/x.md`, ".claude/plugins/marketplaces/a/b/.claude-plugin/marketplace.json"];
  for (let s = int(5); s > 0; s--) {
    const profile = pick(["work", "home", "oss"]);
    sql.push(`INSERT INTO global_apply_snapshots (id, profile_name, plugin_ids, created_at) VALUES ('s${s}','${profile}','[]','2026-01-0${1 + int(4)}')`);
    for (const platform of some(["claude-code", "cursor"], 0.8)) {
      const files = JSON.stringify(some(POOL, 0.3)).replaceAll("'", "''");
      sql.push(`INSERT INTO global_apply_snapshot_installs (snapshot_id, platform_id, files, installed_at) VALUES ('s${s}','${platform}','${files}','2026-01-0${1 + int(3)}')`);
    }
  }
  const desired = some(POOL, pick([0, 0.1, 0.3]));
  const previous = some(POOL, pick([0.2, 0.6, 1]));
  const harnesses = some(HARNESSES, 0.6);

  const before = tree();
  const db = getDb();
  initializeSchema(db);
  for (const statement of sql) db.exec(statement);

  const out = {};
  out.tracked = cleanup.collectOtherProfilesSnapshotTrackedFiles("work");
  out.mcpPaths = cleanup.collectGlobalDedicatedMcpConfigPaths(harnesses);
  out.viewPaths = recordedHostPluginViewPaths(HOME, previous);
  out.stale = cleanup.planStaleGlobalProfileFiles(HOME, desired, previous, harnesses);
  out.mergeable = cleanup.planStaleMergeableHostConfigFiles(HOME, desired, previous, harnesses);
  const removed = some(out.stale, 0.3);
  const skipped = some(out.stale, 0.3).map((path) => ({ path, reason: pick(["missing", "modified"]), message: "m" }));
  out.kept = cleanup.keptFilesInLeftHostPluginFolders(HOME, desired, out.stale, removed, skipped);
  const stale = prune.planStaleClaudeRegistrations(HOME, desired);
  const changed = claudeChangedMarketplaces(HOME);
  const held = prune.userHeldClaudePlugins(HOME);
  const leaving = prune.writtenHarnessTapMarketplaces(out.stale);
  out.records = ser(stale);
  out.changed = ser(changed);
  out.heldRefs = [...held.refs];
  out.heldFolders = [...held.folders].map(([folder, h]) => ({ folder, ...h }));
  out.heldOf = out.stale.map((path) => prune.heldFolderOf(held.folders, path) ?? null);
  out.leaving = ser(leaving);
  out.registries = PLAIN.filter(prune.isClaudePluginRegistryPath);
  out.onlyOurs = [prune.CLAUDE_INSTALLED_PLUGINS_PATH, ".claude/plugins/known_marketplaces.json", "AGENTS.md"]
    .map((path) => prune.holdsOnlyLeavingHarnessTapRegistrations(HOME, path, stale));
  // Sometimes the removal already took a registry away.
  const gone = some([prune.CLAUDE_INSTALLED_PLUGINS_PATH, ".claude/plugins/known_marketplaces.json"], 0.15);
  for (const path of gone) rmSync(join(HOME, path), { force: true });
  const run = (dryRun) => prune.pruneStaleClaudeRegistrationsOnDisk(HOME, stale, desired, { applyId: "apply", snapshotId: "snap", dryRun, changedMarketplaces: changed, leavingMarketplaces: leaving });
  out.dry = run(true);
  out.real = run(false);
  const was = new Map(before.map((e) => [e.path, JSON.stringify(e)]));
  const after = tree();
  // What the real prune changed, HarnessTap's records included.
  out.written = after.filter((e) => was.get(e.path) !== JSON.stringify(e));
  cases.push({ sql, tree: before, desired, previous, harnesses, removed, skipped, gone, out });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/global-cleanup.json", import.meta.url), `${JSON.stringify({ home: HOME, cases })}\n`);
const n = (f) => cases.filter(f).length;
const warned = (text) => n((c) => c.out.real.warnings.some((w) => w.includes(text)));
console.log(JSON.stringify({
  cases: cases.length, stale: n((c) => c.out.stale.length), kept: n((c) => c.out.kept.length), records: n((c) => c.out.records.length), held: n((c) => c.out.heldFolders.length),
  onlyOurs: n((c) => c.out.onlyOurs.some(Boolean)), rewritten: n((c) => c.out.real.rewritten.length), changed: warned("changed the entry"), user: warned("you installed"), clones: warned("cloned"), twoClones: warned("marketplaces Claude Code cloned"), mb: warned(" MB)"),
}));
