// Records src/services/plugin-apply-source.ts (resolveApplyPluginSource) and
// src/services/package-cache/host-plugin-view-policy.ts for tests/plugin_apply_source_fixtures.rs.
//
// - Sources: random plugin rows in a fresh database, then resolveApplyPluginSource over many
//   selectors, never prompting (noInteractive). fetch is stubbed to fail, so every path that
//   reaches the catalog or a URL ends in an error; `fetched` says whether fetch was called.
// - Policy: random sequences of the module's calls, each with what it returned.
//
// Record on Linux, under Node, as a user who is not root, from the main checkout (node_modules
// there, linked as ./node_modules here), with SHELL unset:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 sh -c 'unset SHELL; \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/cli-rs/tests/make-plugin-apply-source-fixtures.mjs'
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import Module from "node:module";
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

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
if (process.env.SHELL) throw new Error("run with SHELL unset");
if (process.getuid?.() === 0) throw new Error("run as a user who is not root");

// fetchWithTimeout sleeps between retries; no outcome here depends on the delay.
const realSetTimeout = globalThis.setTimeout;
globalThis.setTimeout = (fn, _ms, ...args) => realSetTimeout(fn, 0, ...args);

let fetched = false;
globalThis.fetch = async () => {
  fetched = true;
  throw new TypeError("fetch failed");
};

const HOME = "/tmp/ht-plugin-apply-source-fixture";
const PKG = "/tmp/ht-plugin-apply-source-pkg";
rmSync(HOME, { recursive: true, force: true });
rmSync(PKG, { recursive: true, force: true });
mkdirSync(`${PKG}/with-manifest`, { recursive: true });
writeFileSync(`${PKG}/with-manifest/plugin.json`, "{}");
mkdirSync(`${PKG}/no-manifest`, { recursive: true });
writeFileSync(`${PKG}/file.txt`, "x");
process.env.HARNESSTAP_HOME = HOME;
process.env.HOME = HOME;
mkdirSync(HOME, { recursive: true });

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { resolveApplyPluginSource } = await import("../../../src/services/plugin-apply-source.ts");
const policy = await import("../../../src/services/package-cache/host-plugin-view-policy.ts");

let seed = 0x9a5ce;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

// ---- sources ----

const NAMES = ["tool", "kit", "default", "global default", "\u00e9t\u00e9", "Tool"];
const VERSIONS = ["1.0.0", "1.2.0", "2.0.0", "2.0.0-beta.1", "abc1234", "unknown", "1.0"];
const SCOPES = [["", ""], ["", ""], ["acme", "main"], ["acme", "beta"], ["other", "main"], ["acme", ""], ["", "main"]];
const ULID_CHARS = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const ulidLike = () => Array.from({ length: 26 }, (_, i) => (i === 0 ? pick("01234567") : pick([...ULID_CHARS]))).join("");

function rows() {
  const db = getDb();
  const insert = db.prepare(
    "INSERT OR IGNORE INTO plugins (id, name, version, org_slug, catalog_slug, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
  );
  const n = int(7);
  for (let i = 0; i < n; i++) {
    const [org, catalog] = pick(SCOPES);
    const id = chance(0.8) ? ulidLike() : pick(["tool", "p-1", "default"]);
    const at = `2026-01-0${1 + int(9)}T00:00:00.000Z`;
    insert.run(id, pick(NAMES), pick(VERSIONS), org, catalog, at, at);
  }
  return db
    .prepare("SELECT id, name, version, org_slug, catalog_slug, created_at, updated_at FROM plugins ORDER BY rowid")
    .all()
    .map((r) => ({ ...r }));
}

function selectors(plugins) {
  const out = [
    "", "  ", "default", "a/b", "a//b//c", "/", "@1.0.0", "tool@", "x/y/z@", "-",
    "./pkg", "pkg.zip", "PKG.ZIP", "x.ap.json", "dir/plugin.json", "dir\\plugin.json",
    "http://example.test/p.ap.json", "HTTPS://example.test/p", "httpx://e", " https://e",
    `${PKG}/with-manifest`, `${PKG}/no-manifest`, `${PKG}/file.txt`, `${PKG}/missing`,
    "missing", "missing@1", "acme/main/missing", "acme/main/missing@1.0.0",
    "tool@^1", "tool@>=1 <2", "tool@~1.2", "tool@not a range", "tool@1.x", "kit@*",
  ];
  for (const p of plugins) {
    out.push(p.id, p.name, `${p.name}@${p.version}`, `${p.name}@^${p.version}`);
    if (p.org_slug || p.catalog_slug) {
      out.push(`${p.org_slug}/${p.catalog_slug}/${p.name}`, `${p.org_slug}/${p.catalog_slug}/${p.name}@${p.version}`);
    }
  }
  return out;
}

const sources = [];
for (let s = 0; s < 120; s++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  initializeSchema(getDb());
  const plugins = rows();
  const calls = [];
  for (const selector of selectors(plugins)) {
    fetched = false;
    let outcome;
    try {
      const result = await resolveApplyPluginSource(selector, { noInteractive: true, format: "human" });
      outcome = { ok: result };
    } catch (error) {
      outcome = { error: { name: error?.name, message: String(error?.message ?? error), hints: error?.hints ?? [] } };
    }
    calls.push({ selector, ...outcome, fetched });
  }
  sources.push({ plugins, calls });
}
closeDb();

// ---- policy ----

const ROOTS = ["/home/u", "/home/u/", "/home/u//", "C:\\Users\\u\\", "", "/"];
const VIEWS = [
  "/home/u/.claude/plugins/cache/acme/tool", "/home/u/.claude/plugins/cache/acme/tool/",
  "/home/u/.claude/plugins/cache/acme/kit", "C:\\Users\\u\\.claude\\plugins\\cache\\x",
  "/elsewhere/cache/x", "/home/user/cache", "/home/u",
];
const FILES = ["a.md", "skills/b/SKILL.md", "skills\\c\\SKILL.md", "\u00e9.md", ""];
const sub = (xs) => xs.filter(() => chance(0.5));

function keptEntry() {
  const entry = {
    homeRoot: pick(ROOTS),
    hostView: pick(VIEWS),
    canonicalDir: "/home/u/.harnesstap/packages/x",
    files: Array.from({ length: int(4) }, () => {
      const file = { path: pick(FILES), reason: pick(["unmanaged", "modified"]) };
      if (chance(0.6)) file.inPlugin = chance(0.5);
      return file;
    }),
  };
  if (chance(0.7)) entry.alreadyReported = chance(0.6);
  return entry;
}

function replacedEntry() {
  const files = sub(FILES);
  const entry = { hostView: pick(VIEWS), backupId: `b${int(99)}`, files, notWrittenByHarnessTap: sub(files) };
  if (chance(0.6)) entry.removed = chance(0.9) ? sub(files) : [...files, ...FILES];
  return entry;
}

function blockedEntry() {
  return {
    hostView: pick(VIEWS),
    files: Array.from({ length: int(3) }, () => ({ path: pick(FILES), blockedBy: pick(FILES), kind: pick(["folder", "file", "link"]) })),
  };
}

function step() {
  switch (int(15)) {
    case 0: { const force = chance(0.5); policy.setHostPluginViewForceReplace(force); return ["set_force", force]; }
    case 1: case 2: { const e = keptEntry(); policy.recordKeptHostPluginViewFiles(e); return ["record_kept", e]; }
    case 3: { const e = replacedEntry(); policy.recordReplacedHostPluginViewFiles(e); return ["record_replaced", e]; }
    case 4: { const v = pick(VIEWS); const p = sub(FILES); policy.recordAddedHostPluginViewFiles(v, p); return ["record_added", [v, p]]; }
    case 5: { const e = blockedEntry(); policy.recordBlockedHostPluginViewFiles(e); return ["record_blocked", e]; }
    case 6: return ["take_blocked", null, policy.takeBlockedHostPluginViewFiles()];
    case 7: return ["has_notices", null, policy.hasHostPluginViewNotices()];
    case 8: return ["change_counts", null, policy.hostPluginViewChangeCounts()];
    case 9: return ["take_replaced", null, policy.takeReplacedHostPluginViewFiles()];
    case 10: return ["pending_kept", null, policy.pendingKeptHostPluginViewPaths()];
    case 11: return ["all_kept", null, policy.allKeptHostPluginViewPaths()];
    case 12: return ["notices_json", null, JSON.stringify(policy.hostPluginViewNoticesJson())];
    case 13: return ["force_replace", null, policy.hostPluginViewForceReplace()];
    default: return ["take_kept", null, policy.takeKeptHostPluginViewFiles()];
  }
}

const sequences = [];
for (let s = 0; s < 300; s++) {
  policy.takeKeptHostPluginViewFiles();
  policy.takeReplacedHostPluginViewFiles();
  policy.takeBlockedHostPluginViewFiles();
  policy.setHostPluginViewForceReplace(false);
  sequences.push(Array.from({ length: 4 + int(16) }, step));
}

rmSync(HOME, { recursive: true, force: true });
writeFileSync(
  new URL("./fixtures/plugin-apply-source.json", import.meta.url),
  `${JSON.stringify({ pkg: PKG, sources, sequences })}\n`,
);
