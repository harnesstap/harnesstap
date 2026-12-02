// Records what the original's snapshot-revert.ts (with revert-plugin-registry,
// claude-plugin-record-owner, claude-marketplace-plugin-trees and the
// marketplace registration paths) does, as fixtures for tests/revert_fixtures.rs.
// Run from the repository root: bun rust/fs-layer-rs/tests/make-revert-fixtures.ts
//
// Each scenario runs against a fresh database and a fresh HOME (HARNESSTAP_HOME
// is HOME/.ht), with the clock pinned per call. After every call that can
// touch the disk the whole tree under HOME is recorded (every file, folder and
// link with its mode, link count and bytes, the trash included, the database
// file left out) with the backup, ownership and preexisting rows.
import { mock, setSystemTime } from "bun:test";
import * as realFs from "node:fs";
import { dirname, join } from "node:path";

// HarnessTap ships on Node, whose readdir returns names sorted by bytes; bun
// returns them in directory order. The originals are imported after this.
const { linkSync, lstatSync, mkdirSync, readFileSync, readdirSync, readlinkSync, rmSync, symlinkSync, writeFileSync } = realFs;
const entryName = (x: unknown) => (typeof x === "string" ? x : Buffer.isBuffer(x) ? x.toString("latin1") : (x as { name: string }).name);
const sortedReaddir = (...args: unknown[]) => {
  const names = (readdirSync as (...a: unknown[]) => unknown)(...args);
  return Array.isArray(names) ? [...names].sort((a, b) => Buffer.compare(Buffer.from(entryName(a)), Buffer.from(entryName(b)))) : names;
};
mock.module("node:fs", () => ({ ...realFs, default: { ...realFs, readdirSync: sortedReaddir }, readdirSync: sortedReaddir }));

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const revert = await import("../../../src/services/snapshot-revert.ts");
const registry = await import("../../../src/services/revert-plugin-registry.ts");
const owner = await import("../../../src/services/claude-plugin-record-owner.ts");
const trees = await import("../../../src/services/claude-marketplace-plugin-trees.ts");
const reg = await import("../../../src/services/claude-marketplace-registration.ts");
const owned = await import("../../../src/services/removed-ownership.ts");
const keys = await import("../../../src/services/claude-enabled-plugin-keys.ts");
const mkts = await import("../../../src/services/claude-settings-marketplaces.ts");
const views = await import("../../../src/services/package-cache/host-plugin-views.ts");
const { hashGeneratedContent } = await import("../../../src/services/materialization-ownership.ts");
type Plan = import("../../../src/services/snapshot-revert.ts").RevertPlan;
type RestoreFile = import("../../../src/services/snapshot-capture.ts").RestoreFile;

const HOME = "/tmp/ht-fs-revert-fixture";
const HT = `${HOME}/.ht`;
const R = `${HOME}/r`;
const BASE = Date.parse("2026-01-01T00:00:00.000Z");
type Op = { fn: string; args: unknown[] };

const chmod = (path: string, mode: number) => void Bun.spawnSync(["chmod", mode.toString(8), path]);
const err = (e: unknown) => (e instanceof Error ? e.message : String(e));

function tree(): unknown[] {
  const out: unknown[] = [];
  const walk = (dir: string, prefix: string) => {
    for (const name of readdirSync(dir).sort()) {
      const full = join(dir, name);
      const rel = prefix ? `${prefix}/${name}` : name;
      if (rel.startsWith(".ht/harnesstap.db")) continue;
      const st = lstatSync(full);
      const mode = st.mode & 0o7777;
      if (st.isSymbolicLink()) out.push({ path: rel, link: readlinkSync(full) });
      else if (st.isDirectory()) {
        out.push({ path: rel, dir: true, mode });
        walk(full, rel);
      } else if (st.isFile()) out.push({ path: rel, mode, nlink: st.nlink, bytes: readFileSync(full).toString("base64") });
      else out.push({ path: rel, other: true });
    }
  };
  walk(HOME, "");
  return out;
}

function rows(): unknown {
  const db = getDb();
  return {
    backups: db.prepare("SELECT id, apply_id, snapshot_id, relative_path, hex(content) AS content, mode, in_trash, created_at FROM apply_removal_backups ORDER BY rowid").all(),
    owned: db.prepare("SELECT * FROM resource_materializations ORDER BY rowid").all(),
    preexisting: db.prepare("SELECT * FROM preexisting_paths ORDER BY rowid").all(),
  };
}

function planOut(plan: Plan): unknown {
  return {
    kind: plan.kind,
    id: plan.id,
    rootPath: plan.rootPath,
    label: plan.label,
    createdAt: plan.createdAt,
    restoreFiles: plan.restoreFiles.map((f) => {
      const file = f as RestoreFile;
      const mode = file.mode === undefined ? {} : { mode: file.mode };
      try {
        return { path: file.path, ...mode, bytes: Buffer.from(file.bytes).toString("base64") };
      } catch (e) {
        return { path: file.path, ...mode, error: err(e) };
      }
    }),
    restoreLinks: plan.restoreLinks ?? null,
    absentPaths: plan.absentPaths,
    hasCapturedState: plan.hasCapturedState,
  };
}

type Opts = { dryRun?: boolean; forceRemove?: boolean; applyId?: string };
type PlanSpec = {
  kind: "project" | "global";
  id: string;
  rootPath: string;
  files: Array<{ path: string; b64: string; mode?: number }>;
  links?: Array<{ path: string; target: string }>;
  absent?: string[];
  captured: boolean;
};

const fns: Record<string, (...args: never[]) => unknown> = {
  resolve: ((id: string) => {
    const plan = revert.resolveRevertPlan(id);
    return "error" in plan ? plan : planOut(plan);
  }) as never,
  revert: ((id: string, opts: Opts = {}) => {
    const plan = revert.resolveRevertPlan(id);
    return "error" in plan ? plan : revert.executeRevert(plan, opts);
  }) as never,
  execPlan: ((spec: PlanSpec, opts: Opts = {}) => {
    const restoreFiles: RestoreFile[] = spec.files.map((f) => {
      const bytes = Buffer.from(f.b64, "base64");
      return { path: f.path, content: bytes.toString("utf-8"), bytes, ...(f.mode === undefined ? {} : { mode: f.mode }) };
    });
    return revert.executeRevert(
      {
        kind: spec.kind,
        id: spec.id,
        rootPath: spec.rootPath,
        label: "l",
        createdAt: "t",
        restoreFiles,
        restoreLinks: spec.links ?? [],
        absentPaths: spec.absent ?? [],
        hasCapturedState: spec.captured,
      },
      opts,
    );
  }) as never,
  reconcile: ((home: string, options?: { applyId?: string; snapshotId?: string | null }) =>
    trees.reconcileMarketplacePluginTrees(home, options)) as never,
  pruneManifest: ((home: string, mp: string, opts: { applyId: string; snapshotId?: string | null; dryRun?: boolean }) =>
    trees.pruneKeptMarketplaceManifest(home, mp, opts)) as never,
  heldBack: ((files: Array<{ path: string; content: string }>, kept: string[]) => registry.heldBackByRegistry(files, new Set(kept)) ?? null) as never,
  withoutEnabled: ((content: string, k: string[], live: string | null) => registry.withoutEnabledKeys(content, k, live ?? undefined)) as never,
  withSnapshotKeys: ((snapshot: string, live: string) => registry.withSnapshotSettingsKeys(snapshot, live) ?? null) as never,
  withoutRecords: ((content: string, refs: string[], live: string | null) => registry.withoutInstalledRecords(content, refs, live ?? undefined)) as never,
  registersNone: ((content: string) => registry.registersNoPlugin(content)) as never,
  recInstallPath: ((home: string, row: unknown) => owner.claudeRecordInstallPath(home, row) ?? null) as never,
  recIsHT: ((home: string, row: unknown) => owner.isHarnessTapClaudeRecord(home, row)) as never,
  recShape: ((row: unknown) => owner.hasHarnessTapRecordShape(row)) as never,
  recClaudeShape: ((row: unknown) => owner.hasClaudeWrittenRecordShape(row)) as never,
  recUserFolder: ((home: string, folder: string) => owner.isUserClaudeInstallFolder(home, folder)) as never,
  mktSource: ((name: string) => reg.marketplacePluginSource(name)) as never,
  mktDir: ((name: string) => reg.harnessTapClaudeMarketplaceDir(name)) as never,
  mktManifestPath: ((name: string) => reg.harnessTapClaudeMarketplaceManifestPath(name)) as never,
  mktHas: ((home: string, name: string) => reg.hasHarnessTapMarketplaceManifest(home, name)) as never,
  ownSave: ((snapshotId: string | null, root: string, paths: string[]) => owned.saveRemovedOwnership(snapshotId, root, paths)) as never,
  viewsSave: ((snapshotId: string | null, root: string, paths: string[]) => owned.saveRemovedHostPluginViews(snapshotId, root, paths)) as never,
  viewRecordFiles: ((view: string, created: boolean, files: Record<string, string>) =>
    views.recordHostPluginViewFiles({ hostView: view, created, files })) as never,
  keysRecordAdded: ((p: string, before: string | null, after: string) => keys.recordAddedEnabledKeys(p, before ?? undefined, after)) as never,
  keysForget: ((p: string, snapshotId?: string) => keys.forgetMissingEnabledKeys(p, snapshotId)) as never,
  mktRecordAdded: ((p: string, before: string | null, after: string) => mkts.recordAddedSettingsMarketplaces(p, before ?? undefined, after)) as never,
  mktForget: ((p: string, snapshotId?: string) => mkts.forgetMissingSettingsMarketplaces(p, snapshotId)) as never,
  __sql: ((sql: string) => void getDb().exec(sql)) as never,
  __mkdir: ((p: string) => void mkdirSync(p, { recursive: true })) as never,
  __write: ((p: string, text: string, mode?: number) => {
    mkdirSync(dirname(p), { recursive: true });
    writeFileSync(p, text);
    if (mode !== undefined) chmod(p, mode);
  }) as never,
  __writeB64: ((p: string, b64: string) => {
    mkdirSync(dirname(p), { recursive: true });
    writeFileSync(p, Buffer.from(b64, "base64"));
  }) as never,
  __symlink: ((target: string, p: string) => {
    mkdirSync(dirname(p), { recursive: true });
    symlinkSync(target, p);
  }) as never,
  __link: ((from: string, to: string) => {
    mkdirSync(dirname(to), { recursive: true });
    linkSync(from, to);
  }) as never,
  __rm: ((p: string) => rmSync(p, { recursive: true, force: true })) as never,
  __chmod: ((p: string, mode: number) => chmod(p, mode)) as never,
};

// Calls that read only: no tree dump after them.
const PURE = new Set([
  "resolve", "heldBack", "withoutEnabled", "withSnapshotKeys", "withoutRecords", "registersNone", "recInstallPath", "recIsHT",
  "recShape", "recClaudeShape", "recUserFolder", "mktSource", "mktDir", "mktManifestPath", "mktHas",
]);

const op = (fn: string, ...args: unknown[]): Op => ({ fn, args });
const W = (p: string, text: string, mode?: number) => op("__write", p, text, ...(mode === undefined ? [] : [mode]));
const L = (target: string, p: string) => op("__symlink", target, p);
const RM = (p: string) => op("__rm", p);
const SQL = (sql: string) => op("__sql", sql);
const q = (s: string | null) => (s === null ? "NULL" : `'${s.replaceAll("'", "''")}'`);
const j = (v: unknown) => JSON.stringify(v, null, 2);
const b64 = (s: string) => Buffer.from(s).toString("base64");
let rowN = 0;
const RES = SQL("INSERT INTO resources (id, type, name, created_at, updated_at) VALUES ('res1', 'skill', 's1', 't', 't');");
/** An apply row saying HarnessTap wrote `content` at `path` under `root`. */
const OWN = (path: string, content: string, root = R, hash?: string) =>
  SQL(
    `INSERT INTO resource_materializations (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at) VALUES ('m${++rowN}', 'res1', 'project', NULL, ${q(root)}, 'claude', ${q(path)}, 'delete-file', ${q(`skill:s1:${rowN}`)}, ${q(hash ?? hashGeneratedContent(content))}, 0, 't', 't');`,
  );
const PROJECT = (id: string, root = R) =>
  SQL(`INSERT INTO projects (id, local_id, name, local_path, created_at) VALUES (${q(id)}, ${q(`local-${id}`)}, 'p', ${q(root)}, 't');`);
const SNAP = (id: string, project: string, state: unknown, label = "before") =>
  SQL(`INSERT INTO snapshots (id, project_id, label, state, created_at) VALUES (${q(id)}, ${q(project)}, ${q(label)}, ${q(typeof state === "string" ? state : JSON.stringify(state))}, '2026-01-0${(rowN++ % 9) + 1}T00:00:00.000Z');`);
const GLOBAL = (id: string, state: unknown, profile = "work") =>
  SQL(`INSERT INTO global_apply_snapshots (id, profile_name, plugin_ids, resolved_set, created_at, state) VALUES (${q(id)}, ${q(profile)}, '[]', '[]', 't', ${q(typeof state === "string" ? state : JSON.stringify(state))});`);
/** A removal backup row; `trash` puts the bytes in the apply's trash folder instead of the row. */
const BACKUP = (id: string, applyId: string, snapshotId: string | null, path: string, content: string, opts: { trash?: boolean; mode?: number } = {}) => [
  SQL(`INSERT INTO apply_removal_backups (id, apply_id, snapshot_id, relative_path, content, mode, in_trash, created_at) VALUES (${q(id)}, ${q(applyId)}, ${q(snapshotId)}, ${q(path)}, ${opts.trash ? "X''" : `X'${Buffer.from(content).toString("hex")}'`}, ${opts.mode ?? 0}, ${opts.trash ? 1 : 0}, 't');`),
  ...(opts.trash ? [W(`${HT}/trash/${applyId}/${path}`, content)] : []),
];
const state = (s: Record<string, unknown>) => ({ platform_files: {}, ...s });

const scenarios: Array<{ name: string; ops: Op[] }> = [];

// 1. Which snapshot an id names, and the plan it gives.
scenarios.push({
  name: "resolve",
  ops: [
    PROJECT("p1"),
    SNAP("snapproj-0001", "p1", state({ disk_files: { "a.md": "a\n", "b.md": "b\n" }, disk_files_base64: { "bin.dat": Buffer.from([0, 255, 1]).toString("base64") }, disk_modes: { "a.md": 0o640, "bin.dat": 0o755 }, absent_paths: ["gone.md", "gone.md", "x/y.md"], disk_links: { "l.md": "a.md" } })),
    SNAP("snapproj-0002", "p1", { platform_files: { claude: { "legacy.md": "legacy\n", "b.md": "b\n" }, cursor: { "legacy.md": "dup\n" } }, harness_files: { x: { "h.md": "h\n" } } }),
    SNAP("snapproj-0003", "p1", state({})),
    SNAP("snapproj-0004", "p1", state({ absent_paths: [] , harness_files: { claude: [] } })),
    SNAP("snapproj-0007", "p1", state({ trashed_files: ["t.md"] })),
    SNAP("snapproj-0010", "p1", { platform_files: { claude: { "p.md": "p\n" } } }),
    SNAP("snapproj-0011", "p1", state({ disk_files_base64: { "b.dat": "YQ==" } })),
    SNAP("snapproj-0012", "p1", state({ absent_paths: ["x.md"] })),
    SNAP("snapproj-0013", "p1", state({ disk_links: { "l": "t" } })),
    SNAP("snapproj-0014", "p1", state({ disk_files: null, harness_files: null, disk_links: null })),
    SNAP("snapproj-0015", "p1", state({ trashed_files: { length: 2 } })),
    SNAP("snapproj-0016", "p1", state({ trashed_files: { length: 0 } })),
    SNAP("snapproj-0017", "p1", state({ trashed_files: { length: true } })),
    SNAP("snapproj-0018", "p1", state({ trashed_files: { length: false } })),
    SNAP("snapproj-0019", "p1", state({ trashed_files: "ab" })),
    SNAP("snapproj-0020", "p1", { platform_files: null, disk_files: { "a.md": "a" } }),
    SNAP("snapproj-0021", "p1", { platform_files: "ab" }),
    SNAP("snapproj-0022", "p1", { platform_files: { claude: { "a.md": "a" } }, harness_files: "xy", disk_files: {} }),
    ...["0", "1", "\"\"", "\"x\"", "false", "true"].map((raw, i) => SNAP(`snapfalsy-000${i}`, "p1", raw)),
    GLOBAL("uniq-global-1", state({ platform_files: [{ "p.md": "p\n" }] })),
    SQL("PRAGMA foreign_keys = OFF; INSERT INTO snapshots (id, project_id, label, state, created_at) VALUES ('orphan-snap-1', 'nope', 'o', '{\"platform_files\":{}}', 't'); PRAGMA foreign_keys = ON;"),
    GLOBAL("glob-aaaa-1111", state({ disk_files: { ".claude/settings.json": "{}\n" }, trashed_files: ["trashed.md", "kept.md", "row.md"], disk_modes: { ".claude/settings.json": 0o600 } })),
    GLOBAL("glob-aaaa-2222", "{}"),
    GLOBAL("glob-bbbb-1111", { x: 1 }),
    GLOBAL("glob-bbbb-2222", "null"),
    GLOBAL("glob-cccc-1111", state({ platform_files: [] })),
    GLOBAL("glob-cccc-2222", "not json"),
    ...BACKUP("b1", "apply-1", "glob-aaaa-1111", "trashed.md", "from the trash\n", { trash: true, mode: 0o100644 }),
    ...BACKUP("b0", "apply-0", "glob-aaaa-1111", "trashed.md", "earlier id wins\n", { trash: true }),
    ...BACKUP("b2", "apply-1", "glob-aaaa-1111", "row.md", "from the row\n", { mode: 0o100750 }),
    ...BACKUP("b3", "apply-1", "glob-aaaa-1111", "not-listed.md", "not in trashed_files\n"),
    ...BACKUP("b4", "apply-1", "glob-other", "kept.md", "other snapshot\n"),
    ...["", "   ", "snapproj-0001", "  snapproj-0001\t", "snapproj-0002", "snapproj-0003", "snapproj-0004", "snapproj-0007", "snapproj-0010", "snapproj-0011", "snapproj-0012", "snapproj-0013", "snapproj-0014",
      "snapproj-0015", "snapproj-0016", "snapproj-0017", "snapproj-0018", "snapproj-0019", "snapproj-0020", "snapproj-0021", "snapproj-0022",
      "snapfalsy-0000", "snapfalsy-0001", "snapfalsy-0002", "snapfalsy-0003", "snapfalsy-0004", "snapfalsy-0005", "uniq", "uniq-glo",
      "snapproj", "snapproj-000", "snapproj-0", "snappro", "orphan-snap-1", "orphan-s",
      "glob-aaaa-1111", "glob-aaaa-2222", "glob-aaa", "glob-aaaa-1", "glob-a", "glob-bbbb-1111", "glob-bbbb-2222", "glob-cccc-1111", "glob-cccc-2222",
      "nothing-here", "glob-cccc"].map((id) => op("resolve", id)),
    RM(`${HT}/trash/apply-0/trashed.md`),
    op("resolve", "glob-aaaa-1111"),
  ],
});

scenarios.push({
  name: "project snapshot without platform_files",
  ops: [PROJECT("p1"), SNAP("snapproj-0009", "p1", { disk_files: { "a.md": "a" } }), op("resolve", "snapproj-0009")],
});

// 2. What a revert writes, keeps and removes.
const fileTree: Op[] = [
  RES,
  PROJECT("p1"),
  W(`${R}/same.md`, "same\n"),
  W(`${R}/owned.md`, "harnesstap wrote this\n"),
  OWN("owned.md", "harnesstap wrote this\n"),
  W(`${R}/user.md`, "mine\n"),
  W(`${R}/modified.md`, "changed by the user\n"),
  OWN("modified.md", "old\n"),
  W(`${R}/crlf.md`, "a\r\nb\r\n"),
  OWN("crlf.md", "other"),
  op("__mkdir", `${R}/folder.md/inside`),
  W(`${R}/in`, "a file in the way\n"),
  L("gone-target.md", `${R}/dangling.md`),
  L("same.md", `${R}/l-present`),
  W(`${R}/l-other`, "a file\n"),
  L("elsewhere", `${R}/l-wrong`),
  W(`${R}/gone-owned.md`, "owned\n"),
  OWN("gone-owned.md", "owned\n"),
  W(`${R}/gone-mod.md`, "user edit\n"),
  OWN("gone-mod.md", "owned\n"),
  // Every row so far records entries HarnessTap added: a restored file's are forgotten.
  SQL(`UPDATE resource_materializations SET managed_entries = '{"hooks.Stop":["h1"]}';`),
  W(`${R}/gone-user.md`, "user\n"),
  op("__mkdir", `${R}/gone-dir`),
  W(`${R}/gone-dir/x.md`, "x\n"),
  OWN("gone-dir", ""),
  W(`${R}/skills/x/SKILL.md`, "skill\n"),
  OWN("skills/x/SKILL.md", "skill\n"),
  W(`${R}/deep/a/b.md`, "b\n"),
  OWN("deep/a/b.md", "b\n"),
  W(`${R}/deep/keep.md`, "keep\n"),
  SNAP("snapfile-0001", "p1", state({
    disk_files: {
      "absent.md": "new file\n",
      "same.md": "same\n",
      "owned.md": "snapshot bytes\n",
      "user.md": "snapshot\n",
      "modified.md": "snapshot\n",
      "crlf.md": "a\nb",
      "folder.md": "x\n",
      "in/a.md": "a\n",
      "in/b.md": "b\n",
      "dangling.md": "through the link\n",
      "nested/new/file.md": "nested\n",
    },
    disk_files_base64: { "bin.dat": Buffer.from([0, 0xff, 0xfe, 0x0d, 0x0a]).toString("base64") },
    disk_modes: { "absent.md": 0o640, "bin.dat": 0o755, "owned.md": 0o600 },
    disk_links: { "l-present": "same.md", "l-make/deep/link": "../../same.md", "l-other": "x", "l-wrong": "same.md", "in/l": "a.md" },
    absent_paths: ["gone-owned.md", "gone-mod.md", "gone-user.md", "gone-dir", "skills/x/SKILL.md", "deep/a/b.md", "missing.md"],
  })),
];
scenarios.push({
  name: "files links and removals",
  ops: [
    ...fileTree,
    op("revert", "snapfile-0001", { dryRun: true }),
    op("revert", "snapfile-0001"),
    op("revert", "snapfile-0001"),
  ],
});
scenarios.push({
  name: "force remove and apply id",
  ops: [...fileTree, op("revert", "snapfile-0001", { forceRemove: true, applyId: "apply-force" })],
});
scenarios.push({
  name: "a link to a folder at a restore path",
  ops: [
    PROJECT("p1"),
    op("__mkdir", `${R}/real-dir`),
    L("real-dir", `${R}/to-dir.md`),
    SNAP("snapdir-00001", "p1", state({ disk_files: { "first.md": "1\n", "to-dir.md": "x\n" } })),
    op("revert", "snapdir-00001"),
  ],
});

// 3. Global snapshots: removal backups, trashed files, a missing trash file.
scenarios.push({
  name: "global without captured state",
  ops: [
    GLOBAL("glob-0000-0001", "{}"),
    ...BACKUP("b1", "apply-1", "glob-0000-0001", "restored.md", "back from the row\n", { mode: 0o100640 }),
    ...BACKUP("b2", "apply-1", "glob-0000-0001", "trash/one.md", "back from the trash\n", { trash: true }),
    ...BACKUP("b3", "apply-1", "glob-0000-0001", "occupied.md", "backup\n"),
    W(`${HOME}/occupied.md`, "the user's now\n"),
    ...BACKUP("b4", "apply-1", "glob-0000-0001", "blocked/x.md", "x\n"),
    W(`${HOME}/blocked`, "a file\n"),
    op("revert", "glob-0000-0001", { dryRun: true }),
    op("revert", "glob-0000-0001"),
    op("revert", "glob-0000-0001"),
  ],
});
scenarios.push({
  name: "global trashed files",
  ops: [
    GLOBAL("glob-0000-0002", state({ trashed_files: ["t.md", "r.md"], disk_files: { "plain.md": "plain\n", [".claude/plugins/installed_plugins.json"]: JSON.stringify({ version: 2, plugins: {} }) } })),
    ...BACKUP("b1", "apply-1", "glob-0000-0002", "t.md", "trash bytes\n", { trash: true, mode: 0o100600 }),
    ...BACKUP("b2", "apply-1", "glob-0000-0002", "r.md", "row bytes\n"),
    op("revert", "glob-0000-0002"),
  ],
});
scenarios.push({
  name: "global trashed file gone from the trash",
  ops: [
    GLOBAL("glob-0000-0003", state({ trashed_files: ["t.md"], disk_files: { "plain.md": "plain\n" } })),
    ...BACKUP("b1", "apply-1", "glob-0000-0003", "t.md", "trash bytes\n", { trash: true }),
    RM(`${HT}/trash/apply-1/t.md`),
    op("revert", "glob-0000-0003"),
  ],
});

// 4. A plugin is restored whole or not at all.
const C = ".claude/plugins";
const htRecord = (mp: string, name: string) => ({ scope: "user", installPath: `${HOME}/${C}/cache/${mp}/${name}/1`, version: "1" });
const claudeRecord = (mp: string, name: string) => ({ ...htRecord(mp, name), installedAt: "2026", gitCommitSha: "abc" });
const installedSnapshot = j({ version: 2, plugins: { "a@mk": [htRecord("mk", "a")], "u@mk": [claudeRecord("mk", "u")], "b@other": [htRecord("other", "b")], "bad": [htRecord("x", "y")], "c@mk3": [htRecord("mk3", "c")] } });
const settingsSnapshot = j({ theme: "light", enabledPlugins: { "a@mk": true, "b@other": true, "u@mk": true, "x@y": true, "c@mk3": true, "d@mk2": true }, extraKnownMarketplaces: { mk: { source: "s" } } });
scenarios.push({
  name: "registry kept as it is",
  ops: [
    RES,
    W(`${HOME}/${C}/installed_plugins.json`, j({ version: 2, plugins: { "z@user": [claudeRecord("user", "z")] } })),
    W(`${HOME}/${C}/known_marketplaces.json`, j({ user: {} })),
    W(`${HOME}/.claude/settings.json`, j({ enabledPlugins: { "b@other": false, "z@user": true } })),
    OWN(".claude/settings.json", j({ enabledPlugins: { "b@other": false, "z@user": true } }), HOME),
    W(`${HOME}/${C}/cache/mk3/c/1/changed.md`, "user changed\n"),
    OWN(`${C}/cache/mk3/c/1/changed.md`, "original\n", HOME),
    GLOBAL("glob-reg-0001", state({
      disk_files: {
        [`${C}/installed_plugins.json`]: installedSnapshot,
        [`${C}/known_marketplaces.json`]: j({ mk2: { source: "x" }, other: {} }),
        ".claude/settings.json": settingsSnapshot,
        [`${C}/cache/mk/a/1/plugin.json`]: "{}\n",
        [`${C}/cache/mk/u/1/plugin.json`]: "{}\n",
        [`${C}/cache/other/b/1/plugin.json`]: "{}\n",
        [`${C}/cache/mk2/d/1/plugin.json`]: "{}\n",
        [`${C}/marketplaces/mk2/.claude-plugin/marketplace.json`]: "{}\n",
        [`${C}/cache/mk3/c/1/changed.md`]: "original\n",
        [`${C}/cache/mk3/c/1/other.md`]: "other\n",
        "unrelated.md": "unrelated\n",
      },
      disk_links: { [`${C}/cache/mk/a/1/link`]: "plugin.json", [`${C}/cache/free/f/1/link`]: "x" },
    })),
    op("revert", "glob-reg-0001", { dryRun: true }),
    op("revert", "glob-reg-0001"),
  ],
});
scenarios.push({
  name: "blocked plugin with a writable registry",
  ops: [
    RES,
    W(`${HOME}/${C}/cache/mk3/c/1/changed.md`, "user changed\n"),
    OWN(`${C}/cache/mk3/c/1/changed.md`, "original\n", HOME),
    GLOBAL("glob-reg-0002", state({
      disk_files: {
        [`${C}/installed_plugins.json`]: j({ version: 2, plugins: { "c@mk3": [htRecord("mk3", "c")], "e@mk": [htRecord("mk", "e")] } }),
        ".claude/settings.json": j({ enabledPlugins: { "c@mk3": true, "e@mk": true } }),
        [`${C}/cache/mk3/c/1/changed.md`]: "original\n",
        [`${C}/cache/mk3/c/1/other.md`]: "other\n",
        [`${C}/cache/mk/e/1/plugin.json`]: "{}\n",
      },
    })),
    op("revert", "glob-reg-0002"),
  ],
});
scenarios.push({
  name: "blocked plugin and nothing left to register",
  ops: [
    RES,
    W(`${HOME}/${C}/cache/mk3/c/1/changed.md`, "user changed\n"),
    OWN(`${C}/cache/mk3/c/1/changed.md`, "original\n", HOME),
    GLOBAL("glob-reg-0003", state({
      disk_files: {
        [`${C}/installed_plugins.json`]: j({ version: 2, plugins: { "c@mk3": [htRecord("mk3", "c")] } }),
        [`${C}/cache/mk3/c/1/changed.md`]: "original\n",
      },
    })),
    op("revert", "glob-reg-0003"),
    W(`${HOME}/${C}/installed_plugins.json`, j({ version: 2, plugins: { "c@mk3": [claudeRecord("mk3", "c")], "z@z": [] } }, null, 4) + "\n"),
    OWN(`${C}/installed_plugins.json`, j({ version: 2, plugins: { "c@mk3": [claudeRecord("mk3", "c")], "z@z": [] } }, null, 4) + "\n", HOME),
    op("revert", "glob-reg-0003", { applyId: "again" }),
  ],
});

scenarios.push({
  name: "a link that cannot be put back holds its plugin back",
  ops: [
    W(`${HOME}/${C}/cache/mk/a/1/link`, "the user's file\n"),
    GLOBAL("glob-reg-0004", state({
      disk_files: {
        [`${C}/installed_plugins.json`]: j({ version: 2, plugins: { "a@mk": [htRecord("mk", "a")], "b@mk": [htRecord("mk", "b")] } }),
        [`${C}/cache/mk/a/1/f.md`]: "a\n",
        [`${C}/cache/mk/b/1/f.md`]: "b\n",
      },
      disk_links: { [`${C}/cache/mk/a/1/link`]: "f.md", [`${C}/cache/mk/b/1/link`]: "f.md" },
    })),
    op("revert", "glob-reg-0004"),
  ],
});

// 5. A changed settings.json gets the snapshot's keys it lacks, key by key.
const settingsWanted = j({ enabledPlugins: { "a@mk": true, "b@mk": true }, extraKnownMarketplaces: { mk: { source: "./mk" } }, other: "snapshot" }) + "\n";
const settingsCase = (live: string, name: string) => ({
  name,
  ops: [
    RES,
    W(`${HOME}/.claude/settings.json`, live),
    OWN(".claude/settings.json", "what harnesstap wrote\n", HOME),
    W(`${HOME}/notes.md`, "user notes\n"),
    OWN("notes.md", "what harnesstap wrote\n", HOME),
    GLOBAL("glob-set-0001", state({ disk_files: { ".claude/settings.json": settingsWanted, "notes.md": "snapshot notes\n" } })),
    op("revert", "glob-set-0001"),
  ],
});
scenarios.push(settingsCase(`{\n    "enabledPlugins": {\n        "b@mk": false,\n        "mine@x": true\n    },\n    "theme": "dark"\n}\n`, "settings merge, four spaces"));
scenarios.push(settingsCase(`{\n            "enabledPlugins": { "a@mk": false }}`, "settings merge, wide indent and no newline"));
scenarios.push(settingsCase(j({ enabledPlugins: { "a@mk": 1, "b@mk": 2 }, extraKnownMarketplaces: { mk: 0 } }), "settings merge, nothing to add"));
scenarios.push(settingsCase("not json\n", "settings merge, live not json"));
scenarios.push(settingsCase(j({ enabledPlugins: null, extraKnownMarketplaces: [] }), "settings merge, fields not objects"));
scenarios.push(settingsCase(j(["array"]), "settings merge, live an array"));
scenarios.push({
  name: "settings key records come back",
  ops: [
    op("keysRecordAdded", `${HOME}/.claude/settings.json`, null, j({ enabledPlugins: { "a@mk": true } })),
    op("mktRecordAdded", `${HOME}/.claude/settings.json`, null, j({ extraKnownMarketplaces: { mk: { source: { source: "directory", path: `${HOME}/${C}/marketplaces/mk` } } } })),
    W(`${HOME}/.claude/settings.json`, j({})),
    op("keysForget", `${HOME}/.claude/settings.json`, "glob-key-0001"),
    op("mktForget", `${HOME}/.claude/settings.json`, "glob-key-0001"),
    RM(`${HOME}/.claude/settings.json`),
    GLOBAL("glob-key-0001", state({ disk_files: { ".claude/settings.json": j({ enabledPlugins: { "a@mk": true }, extraKnownMarketplaces: { mk: { source: { source: "directory", path: `${HOME}/${C}/marketplaces/mk` } } } }) } })),
    op("revert", "glob-key-0001"),
  ],
});
scenarios.push({
  name: "ownership comes back",
  ops: [
    RES,
    PROJECT("p1"),
    W(`${R}/a.md`, "a\n"),
    OWN("a.md", "a\n"),
    W(`${R}/.claude/settings.json`, "{}\n"),
    OWN(".claude/settings.json", "{\"x\":1}\n"),
    op("ownSave", "snapown-00001", R, ["a.md", ".claude/settings.json"]),
    SQL("DELETE FROM resource_materializations;"),
    RM(`${R}/a.md`),
    RM(`${R}/.claude/settings.json`),
    SNAP("snapown-00001", "p1", state({ disk_files: { "a.md": "a\n", ".claude/settings.json": "{\"y\":2}\n" } })),
    op("revert", "snapown-00001"),
  ],
});
scenarios.push({
  name: "host plugin folder records come back",
  ops: [
    RES,
    W(`${HOME}/${C}/cache/mk/p/1/f.md`, "f\n"),
    op("viewRecordFiles", `${HOME}/${C}/cache/mk/p/1`, true, { "f.md": hashGeneratedContent("f\n") }),
    op("viewsSave", "glob-view-0001", HOME, [`${C}/cache/mk/p/1/f.md`]),
    RM(`${HT}/cache/host-plugin-views.json`),
    RM(`${HOME}/${C}/cache/mk/p/1/f.md`),
    GLOBAL("glob-view-0001", state({ disk_files: { [`${C}/cache/mk/p/1/f.md`]: "f\n" } })),
    op("revert", "glob-view-0001"),
  ],
});

// 6. The marketplace plugin trees.
const MP = `${HOME}/${C}/marketplaces`;
const CACHE = `${HOME}/${C}/cache`;
const manifest = (mp: string, plugins: unknown[], ownerName = "HarnessTap") =>
  W(`${MP}/${mp}/.claude-plugin/marketplace.json`, j({ name: mp, owner: { name: ownerName }, plugins }));
const entry = (name: string, version: string, source = `./plugins/${name}`) => ({ name, version, source });
const RECORDS = `${HT}/cache/marketplace-plugin-trees.json`;
scenarios.push({
  name: "marketplace trees",
  ops: [
    op("reconcile", HOME),
    manifest("mk", [entry("p", "1.0"), entry("q", "a/b\\c"), entry("missing", "1"), entry("bad/name", "1", "./plugins/bad/name"), entry("..", "1", "./plugins/.."), entry("wrong", "1", "./elsewhere"), { name: "n" }, "x", entry("", "1", "./plugins/"), entry(".", "1", "./plugins/."), entry("b\\s", "1", "./plugins/b\\s")]),
    W(`${CACHE}/mk/1/dot.md`, "dot\n"),
    W(`${CACHE}/1/up.md`, "up\n"),
    W(`${CACHE}/mk/bad/name/1/bad.md`, "bad\n"),
    W(`${CACHE}/mk/b\\s/1/bs.md`, "bs\n"),
    W(`${CACHE}/mk/p/1.0/plugin.json`, "{\"name\":\"p\"}\n"),
    W(`${CACHE}/mk/p/1.0/skills/s/SKILL.md`, "skill\n", 0o755),
    L("plugin.json", `${CACHE}/mk/p/1.0/link.json`),
    W(`${CACHE}/mk/p/1.0/.in_use`, "x"),
    W(`${CACHE}/mk/p/1.0/.orphaned_at`, "x"),
    W(`${CACHE}/mk/p/1.0/.git/HEAD`, "x"),
    W(`${CACHE}/mk/p/1.0/node_modules/m/i.js`, "x"),
    W(`${CACHE}/mk/p/1.0/sub/node_modules/kept.js`, "kept\n"),
    W(`${CACHE}/mk/q/a-b-c/q.md`, "q\n"),
    W(`${CACHE}/mk/wrong/1/w.md`, "w\n"),
    manifest("theirs", [entry("t", "1")], "Someone"),
    W(`${CACHE}/theirs/t/1/t.md`, "t\n"),
    L(`${MP}/mk`, `${MP}/linked`),
    op("reconcile", HOME),
    op("reconcile", HOME),
    RM(RECORDS),
    op("reconcile", HOME),
    // The cache file replaced (a new inode): the twin follows.
    RM(`${CACHE}/mk/p/1.0/plugin.json`),
    W(`${CACHE}/mk/p/1.0/plugin.json`, "{\"name\":\"p\",\"v\":2}\n"),
    // A twin the user replaced, and a file the user added.
    RM(`${MP}/mk/plugins/q/q.md`),
    W(`${MP}/mk/plugins/q/q.md`, "user q\n"),
    W(`${MP}/mk/plugins/p/user-added.md`, "mine\n"),
    op("reconcile", HOME),
    // A cache file gone: its unchanged twin goes, empty folders with it.
    RM(`${CACHE}/mk/p/1.0/skills`),
    op("reconcile", HOME),
    // The plugins leave the manifest: unchanged twins go, the user's files stay.
    manifest("mk", []),
    op("reconcile", HOME),
    RM(`${MP}/mk/plugins/p/user-added.md`),
    op("reconcile", HOME),
  ],
});
scenarios.push({
  name: "marketplace folder cloned over",
  ops: [
    manifest("mk", [entry("p", "1")]),
    W(`${CACHE}/mk/p/1/a.md`, "a\n"),
    op("reconcile", HOME),
    manifest("mk", [entry("p", "1")], "Claude clone"),
    op("reconcile", HOME),
    op("reconcile", HOME),
  ],
});
scenarios.push({
  name: "marketplace manifest gone",
  ops: [
    manifest("mk", [entry("p", "1")]),
    W(`${CACHE}/mk/p/1/a.md`, "a\n"),
    W(`${CACHE}/mk/p/1/d/b.md`, "b\n"),
    op("reconcile", HOME),
    RM(`${MP}/mk/plugins/p/a.md`),
    W(`${MP}/mk/plugins/p/a.md`, "user a\n"),
    RM(`${MP}/mk/.claude-plugin`),
    op("reconcile", HOME),
  ],
});
scenarios.push({
  name: "marketplace tree records",
  ops: [
    manifest("mk", [entry("p", "1"), entry("arr", "1")]),
    W(`${CACHE}/mk/p/1/a.md`, "a\n"),
    W(`${CACHE}/mk/arr/1/0`, "zero\n"),
    W(`${MP}/mk/plugins/arr/0`, "zero\n"),
    W(`${MP}/old/plugins/y/0`, "y0\n"),
    W(`${MP}/old/plugins/y/2`, "y2\n"),
    W(`${MP}/mk/plugins/p/a.md`, "a\n"),
    W(`${MP}/mk/plugins/p/b.md`, "b\n"),
    W(`${HOME}/outside.md`, "outside\n"),
    W(`${HOME}/outside2.md`, "outside two\n"),
    W(`${MP}/old/plugins/x/0`, "zero\n"),
    W(`${MP}/old/plugins/y/f.md`, "y\n"),
    // A recorded file already at the path with the recorded hash, one the
    // cache no longer has, a path out of the tree, an array and a string record.
    W(RECORDS, j({ version: 1, trees: {
      [`${MP}/mk/plugins/p`]: { "a.md": hashGeneratedContent("a\n"), "b.md": hashGeneratedContent("b\n"), "../../../../../../outside.md": hashGeneratedContent("outside\n"), "../../../../../../outside2.md": hashGeneratedContent("not what is there\n"), "c.md": 5 },
      [`${MP}/old/plugins/x`]: [hashGeneratedContent("zero\n")],
      [`${MP}/mk/plugins/arr`]: [hashGeneratedContent("zero\n")],
      [`${MP}/old/plugins/y`]: "f.md",
      [`${MP}/old/plugins/z`]: 7,
    } })),
    op("reconcile", HOME),
    W(RECORDS, j({ version: 1, trees: { [`${MP}/gone/plugins/n`]: null } })),
    op("reconcile", HOME),
    W(RECORDS, j({ version: 2, trees: { [`${MP}/mk/plugins/p`]: { "a.md": hashGeneratedContent("a\n") } } })),
    op("reconcile", HOME),
    W(RECORDS, "not json"),
    op("reconcile", HOME),
    W(RECORDS, j({ version: 1, trees: [] })),
    op("reconcile", HOME),
  ],
});
scenarios.push({
  name: "a dropped tree never takes the folders it stops at",
  ops: [
    // Only the recorded tree under .claude/plugins: removing it empties every
    // folder up to .claude/plugins, which stays, as does an emptied tree folder
    // of a listed plugin.
    W(`${MP}/gone/plugins/x/f.md`, "f\n"),
    W(RECORDS, j({ version: 1, trees: { [`${MP}/gone/plugins/x`]: { "f.md": hashGeneratedContent("f\n") } } })),
    op("reconcile", HOME),
    manifest("mk", [entry("p", "1")]),
    W(`${CACHE}/mk/p/1/a.md`, "a\n"),
    op("reconcile", HOME),
    W(`${CACHE}/mk/p/1/b.md`, "b\n"),
    RM(`${CACHE}/mk/p/1/a.md`),
    op("reconcile", HOME),
    RM(`${CACHE}/mk/p/1/b.md`),
    op("reconcile", HOME),
  ],
});

scenarios.push({
  name: "tree removals are backed up and paths out of the tree are never touched",
  ops: [
    manifest("mk", [entry("p", "1")]),
    W(`${CACHE}/mk/p/1/a.md`, "a\n"),
    W(`${CACHE}/mk/p/1/gone.md`, "gone\n"),
    op("__symlink", "a.md", `${CACHE}/mk/p/1/l.md`),
    op("reconcile", HOME),
    // A refresh that replaces a.md (new inode) and drops gone.md and the link.
    RM(`${CACHE}/mk/p/1/a.md`),
    W(`${CACHE}/mk/p/1/a.md`, "a2\n"),
    RM(`${CACHE}/mk/p/1/gone.md`),
    RM(`${CACHE}/mk/p/1/l.md`),
    op("reconcile", HOME, { applyId: "apply-tree", snapshotId: "snap-tree" }),
    // Paths out of the tree in every shape, and trees outside the marketplace folders.
    W(`${HOME}/abs.md`, "abs\n"),
    W(`${HOME}/up.md`, "up\n"),
    W(`${MP}/mk/plugins/up.md`, "near\n"),
    W(`${MP}/mk/plugins/p/sub/x.md`, "x\n"),
    // Inside the tree once joined, but named by an absolute or a `..` path: still never touched.
    W(`${MP}/mk/plugins/p/keep.md`, "keep\n"),
    W(`${MP}/mk/plugins/p/abs/k.md`, "k\n"),
    W(`${HOME}/elsewhere/f.md`, "f\n"),
    W(`${MP}/f.md`, "mp\n"),
    W(RECORDS, j({ version: 1, trees: {
      [`${MP}/mk/plugins/p`]: {
        [`${HOME}/abs.md`]: hashGeneratedContent("abs\n"),
        "sub/../../../../../../../up.md": hashGeneratedContent("up\n"),
        "../up.md": hashGeneratedContent("near\n"),
        "sub\\..\\x.md": hashGeneratedContent("x\n"),
        "": hashGeneratedContent("x\n"),
        ".": hashGeneratedContent("x\n"),
        "sub/./x.md": hashGeneratedContent("x\n"),
        "sub/../keep.md": hashGeneratedContent("keep\n"),
        "/abs/k.md": hashGeneratedContent("k\n"),
      },
      [`${HOME}/elsewhere`]: { "f.md": hashGeneratedContent("f\n") },
      [MP]: { "f.md": hashGeneratedContent("mp\n") },
      "relative/plugins/q": { "f.md": hashGeneratedContent("f\n") },
    } })),
    op("reconcile", HOME, { applyId: "apply-escape" }),
    // A drop with no apply id given: one id made for the whole run.
    W(`${MP}/gone/plugins/y/f.md`, "f\n"),
    W(`${MP}/gone/plugins/y/g.md`, "g\n"),
    W(RECORDS, j({ version: 1, trees: { [`${MP}/gone/plugins/y`]: { "f.md": hashGeneratedContent("f\n"), "g.md": hashGeneratedContent("g\n") } } })),
    op("reconcile", HOME),
    // A link whose backup cannot reach the trash: the row is written, the link stays recorded.
    manifest("mk2", [entry("q", "1")]),
    op("__symlink", "nowhere", `${CACHE}/mk2/q/1/l`),
    op("reconcile", HOME),
    RM(`${CACHE}/mk2/q/1/l`),
    W(`${CACHE}/mk2/q/1/keep.md`, "k\n"),
    RM(`${HT}/trash`),
    W(`${HT}/trash`, "not a folder\n"),
    op("reconcile", HOME, { applyId: "apply-blocked" }),
  ],
});

scenarios.push({
  name: "a revert reconciles the trees",
  ops: [
    manifest("mk", [entry("p", "1")]),
    W(`${CACHE}/mk/p/1/a.md`, "a\n"),
    GLOBAL("glob-tree-0001", state({ disk_files: { "x.md": "x\n" } })),
    op("revert", "glob-tree-0001", { dryRun: true }),
    op("revert", "glob-tree-0001"),
  ],
});
scenarios.push({
  name: "prune a kept manifest",
  ops: [
    RES,
    op("pruneManifest", HOME, "mk", { applyId: "a1" }),
    manifest("mk", [entry("p", "1"), entry("gone", "2"), "odd", { name: "noversion" }, entry("v", "x/y")]),
    W(`${CACHE}/mk/p/1/a.md`, "a\n"),
    W(`${CACHE}/mk/v/x-y/a.md`, "a\n"),
    op("pruneManifest", HOME, "mk", { applyId: "a1", dryRun: true }),
    op("pruneManifest", HOME, "mk", { applyId: "a1", snapshotId: "s1" }),
    op("pruneManifest", HOME, "mk", { applyId: "a2" }),
    manifest("mk", [entry("gone", "2")]),
    op("pruneManifest", HOME, "mk", { applyId: "a3" }),
    manifest("theirs", [entry("p", "1"), entry("gone", "2")], "Other"),
    op("pruneManifest", HOME, "theirs", { applyId: "a4" }),
    W(`${MP}/broken/.claude-plugin/marketplace.json`, "{"),
    op("pruneManifest", HOME, "broken", { applyId: "a5" }),
    W(`${MP}/noplugins/.claude-plugin/marketplace.json`, j({ owner: { name: "HarnessTap" }, plugins: {} })),
    op("pruneManifest", HOME, "noplugins", { applyId: "a6" }),
  ],
});

// 7. The registry rules on their own.
const files = (o: Record<string, string>) => Object.entries(o).map(([path, content]) => ({ path, content }));
const inst = (plugins: unknown) => j({ version: 2, plugins });
scenarios.push({
  name: "registry rules",
  ops: [
    op("heldBack", [], []),
    op("heldBack", files({ "r/plugins/installed_plugins.json": inst({ "a@m": [htRecord("m", "a")], "u@m": [claudeRecord("m", "u")], "e@m": [], "n@m": "x", "@m": [], "z@": [], "noat": [], "a@m@x": [] }), "r/plugins/cache/m/a/1/f": "f" }), ["r/plugins/installed_plugins.json"]),
    op("heldBack", files({ "r/plugins/installed_plugins.json": inst({ "a@m": [htRecord("m", "a")] }) }), ["r/plugins/installed_plugins.json"]),
    op("heldBack", files({ "r/plugins/installed_plugins.json": inst({ "p1@m": [], "p2@m": [], "p3@m": [], "p4@m": [], "p5@m": [] }) }), ["r/plugins/installed_plugins.json"]),
    op("heldBack", files({ "plugins/installed_plugins.json": inst({ "a@m": [] }) }), ["plugins/installed_plugins.json", "/plugins/installed_plugins.json"]),
    op("heldBack", files({ "x\ny/plugins/installed_plugins.json": inst({ "a@m": [] }) }), ["x\ny/plugins/installed_plugins.json"]),
    op("heldBack", files({ "r/plugins/known_marketplaces.json": j({ m: {}, n: {} }), "r/plugins/installed_plugins.json": inst({ "a@m": [], "b@n": [], "c@o": [] }), "r/plugins/cache/m/k/1/f": "f", "r/plugins/cache/o/l/1/f": "f" }), ["r/plugins/known_marketplaces.json"]),
    op("heldBack", files({ "r/plugins/known_marketplaces.json": j({ only: {} }) }), ["r/plugins/known_marketplaces.json"]),
    op("heldBack", files({ "r/plugins/known_marketplaces.json": j(["a", "b"]) }), ["r/plugins/known_marketplaces.json"]),
    op("heldBack", files({ "r/plugins/known_marketplaces.json": "\"str\"" }), ["r/plugins/known_marketplaces.json"]),
    op("heldBack", files({ "r/plugins/known_marketplaces.json": "null" }), ["r/plugins/known_marketplaces.json"]),
    op("heldBack", files({ "r/plugins/installed_plugins.json": "null" }), ["r/plugins/installed_plugins.json"]),
    op("heldBack", files({ "r/plugins/installed_plugins.json": j({ plugins: [[htRecord("m", "a")]] }) }), ["r/plugins/installed_plugins.json"]),
    op("heldBack", files({ "r/plugins/installed_plugins.json": inst({ "a@m": [htRecord("m", "a")] }), "r/plugins/cache/m/a/1/x": "x" }), ["r/plugins/cache/m/a/1/x", "r/plugins/cache/m/a/1/y", "r/plugins/cache/m/b/1/x", "r/plugins/cache/m/a"]),
    op("heldBack", files({ "a/plugins/cache/b/plugins/installed_plugins.json": inst({ "c@d": [] }) }), ["a/plugins/cache/b/plugins/cache/d/c/1/f", "a/plugins/cache/d/c/1/f"]),
    op("heldBack", files({ "x/plugins/installed_plugins.json": inst({ "n\nm@d": [] }) }), ["x/plugins/cache/d/n\nm/1/f"]),
    op("heldBack", files({ "y\nx/plugins/installed_plugins.json": inst({ "c@d": [] }) }), ["y\nx/plugins/cache/d/c/1/f"]),
    op("heldBack", files({ "r/plugins/installed_plugins.json": inst({ "a@m": [] }), "r/plugins/installed_plugins.json ": "dup" }), ["r/plugins/cache/m/a/1/f"]),
    op("heldBack", [{ path: "r/plugins/installed_plugins.json", content: inst({ "a@m": [] }) }, { path: "r/plugins/installed_plugins.json", content: inst({}) }], ["r/plugins/cache/m/a/1/f"]),
    op("heldBack", files({ "r/plugins/cache/m/a/1/f": "f" }), ["r/other.json"]),
    op("heldBack", files({ "r/plugins/known_marketplaces.json": j({ m: {} }), "r/plugins/cache/m": "x", "r/plugins/cache//m/1/f": "x" }), ["r/plugins/known_marketplaces.json"]),
    op("heldBack", files({ "r/plugins/installed_plugins.json": inst({ "c@": [], "@m": [] }) }), ["r/plugins/cache//c/1/f", "r/plugins/cache/m//1/f"]),
    op("withoutEnabled", "{}", [], null),
    op("withoutEnabled", j({ a: 1, enabledPlugins: { "x@m": true, "y@m": true, "z@m": true }, b: 2 }) + "\n", ["x@m", "y@m", "q@m"], j({ enabledPlugins: { "y@m": false, "q@m": "live" } })),
    op("withoutEnabled", `{\n    "enabledPlugins": {"x@m": 1, "2": 2, "1": 1}\n}`, ["x@m"], null),
    op("withoutEnabled", `{\n"enabledPlugins": {"x@m": 1}}`, ["x@m"], "not json"),
    op("withoutEnabled", j({ enabledPlugins: ["a", "b"] }), ["0@m"], j({ enabledPlugins: ["live"] })),
    op("withoutEnabled", j({ enabledPlugins: null }), ["x@m"], null),
    op("withoutEnabled", j({ enabledPlugins: "s" }), ["x@m"], null),
    op("withoutEnabled", "null", ["x@m"], null),
    op("withoutEnabled", "[1]", ["x@m"], null),
    op("withoutEnabled", "bad", ["x@m"], null),
    op("withoutEnabled", j({ "__proto__": 1, enabledPlugins: { "x@m": 1, "__proto__": 2 } }), ["x@m"], j({ enabledPlugins: { "x@m": { "__proto__": 3 } } })),
    op("withoutEnabled", j({ enabledPlugins: { "x@m": 1 } }), ["x@m"], "null"),
    op("withSnapshotKeys", j({ enabledPlugins: { "a@m": true, "b@m": true, toString: 1, constructor: 2, "__proto__": 3 }, extraKnownMarketplaces: { m: {} } }), j({ enabledPlugins: { "b@m": false }, x: 1 })),
    op("withSnapshotKeys", j({ enabledPlugins: { "a@m": true } }), "{\"enabledPlugins\":{}}"),
    op("withSnapshotKeys", j({ enabledPlugins: { "a@m": true } }), "{}"),
    op("withSnapshotKeys", j({ extraKnownMarketplaces: { m: 1 } }), j({ extraKnownMarketplaces: null })),
    op("withSnapshotKeys", j({ enabledPlugins: [1] }), "{}"),
    op("withSnapshotKeys", "[]", "{}"),
    op("withSnapshotKeys", "{}", "[]"),
    op("withSnapshotKeys", "{}", "bad"),
    op("withSnapshotKeys", "bad", "{}"),
    op("withSnapshotKeys", j({ enabledPlugins: { "1": true, "a@m": true } }), `{\n "enabledPlugins": {"b": 1}, "2": 0\n}\n`),
    op("withoutRecords", inst({ "a@m": [1], "b@m": [2], "c@m": [3] }), [], null),
    op("withoutRecords", inst({ "a@m": [1], "b@m": [2], "c@m": [3] }) + "\n", ["a@m", "b@m", "q@m"], inst({ "b@m": ["live"], "q@m": ["live q"] })),
    op("withoutRecords", inst({ "a@m": [1] }), ["a@m"], null),
    op("withoutRecords", inst({ "a@m": [1] }), ["a@m"], "bad"),
    op("withoutRecords", inst({ "a@m": [1] }), ["a@m"], "null"),
    op("withoutRecords", inst({ "a@m": [1] }), ["a@m"], "[1]"),
    op("withoutRecords", inst({ "a@m": [1] }), ["a@m"], j({ plugins: [1] })),
    op("withoutRecords", inst([1]), ["a@m"], null),
    op("withoutRecords", "null", ["a@m"], null),
    op("withoutRecords", "bad", ["a@m"], null),
    ...[inst({}), inst({ a: 1 }), inst([]), "null", "bad", "{}", j({ plugins: null })].map((c) => op("registersNone", c)),
  ],
});

// 8. Who wrote an installed_plugins.json record.
scenarios.push({
  name: "record owner",
  ops: [
    ...[htRecord("m", "a"), claudeRecord("m", "a"), { installPath: "rel/p", scope: "user", version: "1" }, { installPath: "../../x", scope: "user", version: "1" },
      { installPath: 1 }, { scope: "user", version: "1", installPath: "/p", extra: null }, { installPath: "/p", scope: "project", version: "1" },
      { installPath: "/p", scope: "user", version: 1 }, { installPath: "/p", scope: "user" }, { scope: "user", version: "1", other: "x" }, { installPath: "/p", scope: "user", version: "1", zzz: 1 }, { installPath: "", scope: "user", version: "" }, [], null, "s"]
      .flatMap((row) => [op("recInstallPath", HOME, row), op("recShape", row), op("recClaudeShape", row), op("recIsHT", HOME, row)]),
    op("recInstallPath", "", { installPath: "x" }),
    op("viewRecordFiles", `${HOME}/${C}/cache/m/a/1`, true, {}),
    op("viewRecordFiles", `${HOME}/${C}/cache/m/b/1`, false, {}),
    op("recIsHT", HOME, htRecord("m", "a")),
    op("recIsHT", HOME, htRecord("m", "b")),
    op("recIsHT", HOME, { installPath: "cache/m/a/1", scope: "user", version: "1" }),
    op("recUserFolder", HOME, `${HOME}/${C}/cache/m/a/1`),
    W(`${HOME}/${C}/installed_plugins.json`, inst({ "a@m": [htRecord("m", "a")], "b@m": [htRecord("m", "b"), "x"], "c@m": [claudeRecord("m", "c")], "d@m": "x" })),
    ...[`${HOME}/${C}/cache/m/a/1`, `${HOME}/${C}/cache/m/b/1`, `${HOME}/${C}/cache/m/b/1/`, `${HOME}/${C}/cache/m/x/../c/1`, `${HOME}/${C}/cache/m/d/1`].map((f) => op("recUserFolder", HOME, f)),
    W(`${HOME}/${C}/installed_plugins.json`, j({ plugins: [[claudeRecord("m", "c")]] })),
    op("recUserFolder", HOME, `${HOME}/${C}/cache/m/c/1`),
    W(`${HOME}/${C}/installed_plugins.json`, "bad"),
    op("recUserFolder", HOME, `${HOME}/${C}/cache/m/c/1`),
    ...["p", "a/b", ""].flatMap((n) => [op("mktSource", n), op("mktDir", n), op("mktManifestPath", n)]),
    op("mktHas", HOME, "mk"),
    manifest("mk", []),
    manifest("theirs", [], "Other"),
    W(`${MP}/arr/.claude-plugin/marketplace.json`, "[]"),
    W(`${MP}/ownerless/.claude-plugin/marketplace.json`, j({ owner: "HarnessTap" })),
    ...["mk", "theirs", "arr", "ownerless", "none"].map((n) => op("mktHas", HOME, n)),
  ],
});

function plain(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

process.env.HARNESSTAP_HOME = HT;
process.env.HOME = HOME;
const out: unknown[] = [];
for (const { name, ops } of scenarios) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HT, { recursive: true });
  initializeSchema(getDb());
  rowN = 0;
  const calls: unknown[] = [];
  for (const [i, o] of ops.entries()) {
    setSystemTime(new Date(BASE + i * 1000));
    const call: Record<string, unknown> = { ...o };
    try {
      call.result = plain(await fns[o.fn]!(...(o.args as never[])));
    } catch (error) {
      call.error = err(error);
    }
    if (!o.fn.startsWith("__") && !PURE.has(o.fn)) {
      call.tree = tree();
      call.rows = plain(rows());
    }
    calls.push(call);
  }
  out.push({ name, calls });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync("rust/fs-layer-rs/tests/fixtures/revert.json", JSON.stringify({ home: HOME, scenarios: out }, null, 1) + "\n");
console.log(`${out.length} scenarios, ${(out as Array<{ calls: unknown[] }>).reduce((n, s) => n + s.calls.length, 0)} calls`);
