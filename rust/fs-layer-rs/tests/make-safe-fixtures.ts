// Records what the original's safe-file-removal.ts (with host-plugin-views,
// removed-ownership, the Claude settings key records, merged-host-config and
// streaming-content-hash) does, as fixtures for tests/safe_fixtures.rs.
// Run from the repository root: bun rust/fs-layer-rs/tests/make-safe-fixtures.ts
//
// Each scenario runs against a fresh database and a fresh HOME (HARNESSTAP_HOME
// is HOME/.ht), with the clock pinned per call. After every call that can
// touch the disk the whole tree under HOME is recorded (every file, folder and
// link with its mode and bytes, the trash included, the database file left
// out) together with the backup, ownership and preexisting rows, so a removal
// that deletes or keeps anything different from the original shows up.
import { mock, setSystemTime } from "bun:test";
import { createHash } from "node:crypto";
import * as realFs from "node:fs";
import { dirname, join } from "node:path";

// HarnessTap ships on Node, whose readdir (libuv scandir) returns names sorted
// by bytes; bun returns them in directory order. Sort like Node so the
// original's folder walks run in the order they run for users. The originals
// are imported after this, so they see the sorted readdirSync.
const { lstatSync, mkdirSync, readFileSync, readdirSync, readlinkSync, rmSync, symlinkSync, utimesSync, writeFileSync } = realFs;
const entryName = (x: unknown) => (typeof x === "string" ? x : Buffer.isBuffer(x) ? x.toString("latin1") : (x as { name: string }).name);
const sortedReaddir = (...args: unknown[]) => {
  const names = (readdirSync as (...a: unknown[]) => unknown)(...args);
  return Array.isArray(names) ? [...names].sort((a, b) => Buffer.compare(Buffer.from(entryName(a)), Buffer.from(entryName(b)))) : names;
};
mock.module("node:fs", () => ({ ...realFs, default: { ...realFs, readdirSync: sortedReaddir }, readdirSync: sortedReaddir }));

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const safe = await import("../../../src/services/safe-file-removal.ts");
const views = await import("../../../src/services/package-cache/host-plugin-views.ts");
const owned = await import("../../../src/services/removed-ownership.ts");
const keys = await import("../../../src/services/claude-enabled-plugin-keys.ts");
const mkts = await import("../../../src/services/claude-settings-marketplaces.ts");
const merged = await import("../../../src/services/merged-host-config.ts");
const managedEntries = await import("../../../src/services/managed-entries.ts");
const { hashGeneratedContent } = await import("../../../src/services/materialization-ownership.ts");
const { hashFileContentStreaming } = await import("../../../src/services/streaming-content-hash.ts");
const { shortenHomePath } = await import("../../../src/utils/home-path.ts");
const { removeFileOrLink } = await import("../../../src/utils/remove-file-or-link.ts");
const ownership = await import("../../../src/services/materialization-ownership.ts");
const { getPlatformSerializer } = await import("../../../src/services/platform-serializers.ts");
type Skip = import("../../../src/services/safe-file-removal.ts").SafeRemovalSkip;

const HOME = "/tmp/ht-fs-safe-fixture";
const HT = `${HOME}/.ht`;
const R = `${HOME}/r`;
// A root on another filesystem than the trash (tmpfs), for the EXDEV copy.
const XDEV = "/dev/shm/ht-fs-safe-xdev";
const BASE = Date.parse("2026-01-01T00:00:00.000Z");
type Op = { fn: string; args: unknown[] };

// bun's chmodSync drops the setuid, setgid and sticky bits; chmod(1) does not.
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
      } else if (st.isFile()) out.push({ path: rel, mode, bytes: readFileSync(full).toString("base64") });
      else out.push({ path: rel, other: true });
    }
  };
  walk(HOME, "");
  if (realFs.existsSync(XDEV)) {
    out.push({ path: "<xdev>", dir: true });
    walk(XDEV, "<xdev>");
  }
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

const skipList = (s: Skip[]) => s;
const fns: Record<string, (...args: never[]) => unknown> = {
  plan: ((root: string, paths: string[], opts?: import("../../../src/services/safe-file-removal.ts").SafeFileRemovalOptions) => safe.planSafeFileRemovals(root, paths, opts)) as never,
  execute: ((root: string, paths: string[], opts?: import("../../../src/services/safe-file-removal.ts").SafeFileRemovalOptions) => safe.executeSafeFileRemovals(root, paths, opts)) as never,
  classify: ((root: string, rel: string) => safe.classifyManagedPathOwnership(root, rel)) as never,
  hasMaterialization: ((root: string, rel: string) => safe.hasHarnessTapMaterialization(root, rel)) as never,
  hasCurrentMaterialization: ((root: string, rel: string) => safe.hasCurrentHarnessTapMaterialization(root, rel)) as never,
  isOwned: ((root: string, rel: string) => safe.isHarnessTapOwnedPath(root, rel)) as never,
  isShared: ((p: string) => safe.isSharedMergedConfigPath(p)) as never,
  isMergeable: ((p: string) => merged.isMergeableHostConfigPath(p)) as never,
  isClaudeSettings: ((p: string) => merged.isClaudeSettingsPath(p)) as never,
  isClaudeUserJson: ((p: string) => merged.isClaudeUserJsonPath(p)) as never,
  isMuseSettings: ((p: string) => merged.isMuseSettingsPath(p)) as never,
  isMinimaxMcp: ((p: string) => merged.isMinimaxMcpPath(p)) as never,
  normalizeHostConfigPath: ((p: string) => merged.normalizeHostConfigPath(p)) as never,
  keysIsSettingsPath: ((p: string) => keys.isClaudeSettingsPath(p)) as never,
  skippedKeeps: ((root: string, files: string[]) => safe.skippedWriteKeepsForOwnership(root, files)) as never,
  mergeSkips: ((lists: Skip[][]) => safe.mergeSafeRemovalSkips(...lists)) as never,
  rewrite: ((root: string, rel: string, b64: string | null, applyId: string, snapshotId: string | null, mode?: number) =>
    safe.backupAndRewriteFile({
      rootPath: root,
      relativePath: rel,
      nextContent: b64 === null ? null : Buffer.from(b64, "base64"),
      applyId,
      snapshotId,
      ...(mode === undefined ? {} : { mode }),
    })) as never,
  restore: ((applyId: string | undefined, snapshotId: string | undefined, root: string) => {
    const skips: Skip[] = [];
    const restored = safe.restoreSafeRemovalBackup({
      ...(applyId ? { applyId } : {}),
      ...(snapshotId ? { snapshotId } : {}),
      rootPath: root,
      onSkip: (s) => skips.push(s),
    });
    return { restored, skips: skipList(skips) };
  }) as never,
  pruneTrash: ((keep?: number) => safe.pruneApplyTrash(keep)) as never,
  pruneAncestors: ((file: string, stop: string) => safe.pruneEmptyAncestors(file, stop)) as never,
  removeFileOrLink: ((p: string) => removeFileOrLink(p)) as never,
  hashOnDisk: ((p: string) => safe.hashOnDiskFile(p) ?? null) as never,
  hashFileOrLink: ((p: string) => safe.hashFileOrLink(p) ?? null) as never,
  isSymlink: ((p: string) => safe.isSymlinkPath(p)) as never,
  leafLeaves: ((root: string, full: string) => safe.leafLinkLeavesRoot(root, full)) as never,
  streamHash: ((p: string, chunk: number) => hashFileContentStreaming(p, chunk) ?? null) as never,
  hashGenerated: ((text: string) => hashGeneratedContent(text)) as never,
  trashTarget: ((p: string) => safe.isApplyTrashTarget(p)) as never,
  trashRoot: (() => safe.applyTrashRoot()) as never,
  group: ((plan: import("../../../src/services/safe-file-removal.ts").SafeRemovalPlan) => safe.groupPlannedRemovals(plan)) as never,
  fromApplyFields: ((input: { removed_files?: string[]; skipped_removals?: Skip[] }) => safe.plannedRemovalsFromApplyFields(input)) as never,
  risky: ((groups: import("../../../src/services/safe-file-removal.ts").PlannedRemovals) => safe.riskyRemovalPaths(groups)) as never,
  notice: ((result: import("../../../src/services/safe-file-removal.ts").SafeFileRemovalResult, home: string) => safe.formatRemovalBackupNotice(result, home) ?? null) as never,
  shorten: ((p: string, home: string) => shortenHomePath(p, home)) as never,
  mergeClaudeSettings: ((existing: string | null, generated: string, record?: Record<string, string[]> | null) => {
    const recorded: Record<string, string[]> = {};
    const text = merged.mergeClaudeSettingsContent(existing, generated, record ?? undefined, recorded);
    return { text, recorded };
  }) as never,
  mergeClaudeUserJson: ((existing: string | null, generated: string) => merged.mergeClaudeUserJsonContent(existing, generated)) as never,
  mergeMuse: ((existing: string | null, generated: string) => merged.mergeMuseSettingsContent(existing, generated)) as never,
  mergeMinimax: ((existing: string | null, generated: string) => merged.mergeMinimaxMcpContent(existing, generated)) as never,
  keysRecordAdded: ((p: string, before: string | null, after: string) => keys.recordAddedEnabledKeys(p, before ?? undefined, after)) as never,
  keysForget: ((p: string, snapshotId?: string) => keys.forgetMissingEnabledKeys(p, snapshotId)) as never,
  keysRestore: ((p: string, snapshotId: string) => keys.restoreForgottenEnabledKeys(p, snapshotId)) as never,
  keysIs: ((p: string, ref: string) => keys.isHarnessTapEnabledKey(p, ref)) as never,
  mktRecordAdded: ((p: string, before: string | null, after: string) => mkts.recordAddedSettingsMarketplaces(p, before ?? undefined, after)) as never,
  mktForget: ((p: string, snapshotId?: string) => mkts.forgetMissingSettingsMarketplaces(p, snapshotId)) as never,
  mktRestore: ((p: string, snapshotId: string) => mkts.restoreForgottenSettingsMarketplaces(p, snapshotId)) as never,
  mktIs: ((p: string, name: string, entry: unknown) => mkts.isHarnessTapSettingsMarketplace(p, name, entry)) as never,
  ownSave: ((snapshotId: string | null, root: string, paths: string[]) => owned.saveRemovedOwnership(snapshotId, root, paths)) as never,
  ownRestore: ((snapshotId: string, root: string, paths: string[], mergedConfig: boolean) =>
    owned.restoreRemovedOwnership({
      snapshotId,
      rootPath: root,
      restoredPaths: paths,
      hashOf: safe.hashFileOrLink,
      ...(mergedConfig ? { isMergedConfig: safe.isSharedMergedConfigPath } : {}),
    })) as never,
  viewsSave: ((snapshotId: string | null, root: string, paths: string[]) => owned.saveRemovedHostPluginViews(snapshotId, root, paths)) as never,
  viewsRestore: ((snapshotId: string, root: string, paths: string[]) =>
    owned.restoreRemovedHostPluginViews({ snapshotId, rootPath: root, restoredPaths: paths, hashOf: safe.hashFileOrLink })) as never,
  viewWritten: ((p: string) => {
    const h = views.hostPluginViewWrittenHash(p);
    return h === undefined ? "undefined" : h;
  }) as never,
  viewRecord: ((p: string) => views.readHostPluginViewRecord(p) ?? null) as never,
  viewRecordFiles: ((view: string, created: boolean, files: Record<string, string>, drop?: string[]) =>
    views.recordHostPluginViewFiles({ hostView: view, created, files, ...(drop ? { dropFiles: drop } : {}) })) as never,
  viewsPrune: ((files: string[]) => views.pruneCreatedHostPluginViews(files)) as never,
  removeEmptyDirsUnder: ((dir: string) => views.removeEmptyDirsUnder(dir)) as never,
  isHostPluginCacheFile: ((p: string) => views.isHostPluginCacheFilePath(p)) as never,
  // The serializer answers ride along in the result: the Rust side replays
  // them through its ResourcePathSerializer and compares the ownership.
  attach: (async (platformId: string, root: string, target: "project" | "global", resources: never[], extra: never[]) => {
    const serializer = getPlatformSerializer(platformId);
    const files = [...(await serializer.serialize(resources, root, { target })), ...extra];
    const paths: string[][] = [];
    for (const r of resources) {
      paths.push((await serializer.serialize([r], root, { target })).map((f) => f.path));
    }
    const owned = await ownership.attachResourceOwnership(files, resources, { platformId, rootPath: root, target });
    return { input: { files, paths }, owned };
  }) as never,
  persist: ((scope: "global" | "project", projectId: string | null, root: string, platformResults: never[]) =>
    ownership.persistWrittenMaterializations({ scope, project_id: projectId, root_path: root, platformResults })) as never,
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
  __mkfifo: ((p: string) => {
    mkdirSync(dirname(p), { recursive: true });
    Bun.spawnSync(["mkfifo", p]);
  }) as never,
  __chmod: ((p: string, mode: number) => chmod(p, mode)) as never,
  __utimes: ((p: string, secs: number) => utimesSync(p, secs, secs)) as never,
};

// Calls that read only: no tree dump after them.
const PURE = new Set([
  "classify", "hasMaterialization", "hasCurrentMaterialization", "isOwned", "isShared", "isMergeable", "isClaudeSettings",
  "isClaudeUserJson", "isMuseSettings", "isMinimaxMcp", "normalizeHostConfigPath", "keysIsSettingsPath", "mergeSkips", "hashOnDisk", "hashFileOrLink", "isSymlink",
  "leafLeaves", "streamHash", "hashGenerated", "trashTarget", "trashRoot", "group", "fromApplyFields", "risky", "notice",
  "shorten", "mergeClaudeSettings", "mergeClaudeUserJson", "mergeMuse", "mergeMinimax", "keysIs", "mktIs", "viewWritten",
  "viewRecord", "isHostPluginCacheFile", "plan", "skippedKeeps", "attach",
]);

const op = (fn: string, ...args: unknown[]): Op => ({ fn, args });
const W = (p: string, text: string, mode?: number) => op("__write", p, text, ...(mode === undefined ? [] : [mode]));
const L = (target: string, p: string) => op("__symlink", target, p);
const SQL = (sql: string) => op("__sql", sql);
const q = (s: string | null) => (s === null ? "NULL" : `'${s.replaceAll("'", "''")}'`);
let rowN = 0;
const RES = SQL(
  "INSERT INTO resources (id, type, name, created_at, updated_at) VALUES ('res1', 'skill', 's1', 't', 't'), ('res2', 'rule', 'r2', 't', 't');",
);
/** An apply row saying HarnessTap wrote `content` at `path` under `root`. */
const OWN = (path: string, content: string, root = R, extra: { resource?: string; action?: string; managed?: number; key?: string; hash?: string } = {}) =>
  SQL(
    `INSERT INTO resource_materializations (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at) VALUES ('m${++rowN}', '${extra.resource ?? "res1"}', 'project', NULL, ${q(root)}, 'claude', ${q(path)}, '${extra.action ?? "delete-file"}', ${q(extra.key ?? `skill:s1:${rowN}`)}, ${q(extra.hash ?? hashGeneratedContent(content))}, ${extra.managed ?? 0}, 't', 't');`,
  );
const PRE = (path: string, root = R) =>
  SQL(`INSERT INTO preexisting_paths VALUES ('p${++rowN}', ${q(root)}, ${q(path)}, '', 't');`);
const VIEWS = (value: unknown) => W(`${HT}/cache/host-plugin-views.json`, JSON.stringify(value, null, 2));

const scenarios: Array<{ name: string; ops: Op[] }> = [];

// 1. What a removal takes and what it leaves.
const ownershipTree: Op[] = [
  RES,
  W(`${R}/owned.md`, "# owned\n"),
  OWN("owned.md", "# owned\n"),
  W(`${R}/crlf.md`, "a\r\nb\r\n\n\n"),
  OWN("crlf.md", "a\nb"),
  W(`${R}/modified.md`, "# changed by the user\n"),
  OWN("modified.md", "# owned\n"),
  W(`${R}/two-rows.md`, "second\n"),
  OWN("two-rows.md", "first\n"),
  OWN("two-rows.md", "second\n", R, { resource: "res2" }),
  W(`${R}/unmanaged.md`, "mine\n"),
  W(`${R}/other-root.md`, "x\n"),
  OWN("other-root.md", "x\n", `${HOME}/elsewhere`),
  W(`${R}/preexisting.md`, "# owned\n"),
  OWN("preexisting.md", "# owned\n"),
  PRE("preexisting.md"),
  op("__mkdir", `${R}/folder/inside`),
  W(`${R}/folder/inside/f.md`, "f"),
  OWN("folder", ""),
  W(`${R}/exec.sh`, "#!/bin/sh\n", 0o755),
  OWN("exec.sh", "#!/bin/sh\n"),
  W(`${R}/skills/demo/SKILL.md`, "skill\n"),
  OWN("skills/demo/SKILL.md", "skill\n"),
  W(`${R}/deep/a/b/c.md`, "c\n"),
  OWN("deep/a/b/c.md", "c\n"),
  W(`${R}/deep/a/keep.md`, "keep\n"),
  W(`${R}/nested/x/y/z.md`, "z\n"),
  OWN("nested/x/y/z.md", "z\n"),
  W(`${R}/target.md`, "target\n"),
  L("target.md", `${R}/link-in.md`),
  OWN("link-in.md", "target\n"),
  W(`${HOME}/outside.md`, "outside\n"),
  L(`${HOME}/outside.md`, `${R}/link-out.md`),
  OWN("link-out.md", `symlink:${HOME}/outside.md`),
  L(`${HOME}/outside.md`, `${R}/link-out-bytes.md`),
  OWN("link-out-bytes.md", "outside\n"),
  L("gone.md", `${R}/dangling.md`),
  OWN("dangling.md", "symlink:gone.md"),
  L("gone.md", `${R}/dangling-unowned.md`),
  op("__mkdir", `${HOME}/outdir`),
  L(`${HOME}/outdir`, `${R}/link-dir`),
  OWN("link-dir", `symlink:${HOME}/outdir`),
  W(`${R}/bin.dat`, ""),
  op("__writeB64", `${R}/bin.dat`, Buffer.from([0xff, 0xfe, 0x00, 0x41, 0x0d]).toString("base64")),
  OWN("bin.dat", Buffer.from([0xff, 0xfe, 0x00, 0x41, 0x0d]).toString("utf8")),
];
const allPaths = [
  "owned.md", "crlf.md", "modified.md", "two-rows.md", "unmanaged.md", "other-root.md", "preexisting.md", "folder",
  "folder/inside/f.md", "exec.sh", "skills/demo/SKILL.md", "deep/a/b/c.md", "nested/x/y/z.md", "link-in.md", "link-out.md",
  "link-out-bytes.md", "dangling.md", "dangling-unowned.md", "link-dir", "bin.dat", "missing.md", "./owned.md",
  "owned.md", "", "nested\\x\\y\\z.md", "target.md",
];
scenarios.push({
  name: "owned files only",
  ops: [
    ...ownershipTree,
    ...allPaths.filter((p) => p).map((p) => op("classify", R, p)),
    ...["owned.md", "modified.md", "unmanaged.md", "link-out.md"].flatMap((p) => [
      op("hasMaterialization", R, p),
      op("hasCurrentMaterialization", R, p),
      op("isOwned", R, p),
    ]),
    op("plan", R, allPaths),
    op("plan", R, allPaths, { forceRemove: true }),
    op("plan", R, allPaths, { mode: "listed" }),
    op("execute", R, allPaths, { applyId: "apply-dry", dryRun: true }),
    op("execute", R, allPaths, { applyId: "apply-1", snapshotId: "snap-1" }),
    op("execute", R, allPaths, { applyId: "apply-2", snapshotId: "snap-2", forceRemove: true }),
  ],
});

scenarios.push({
  name: "listed mode",
  ops: [
    ...ownershipTree,
    op("execute", R, ["owned.md", "modified.md", "unmanaged.md", "link-out.md", "exec.sh", "skills/demo/SKILL.md", "missing.md"], {
      applyId: "apply-l",
      snapshotId: "snap-l",
      mode: "listed",
    }),
    op("execute", R, ["folder"], { applyId: "apply-f", mode: "listed" }),
  ],
});

scenarios.push({
  name: "generated apply id",
  ops: [RES, W(`${R}/a.md`, "a"), OWN("a.md", "a"), op("execute", R, ["a.md", "b.md"])],
});

// 2. Host plugin folders: the folder's record decides.
const VIEW = `${R}/.claude/plugins/cache/mkt/plug/1.0.0`;
const VIEW2 = `${R}/.claude/plugins/cache/mkt/other/2.0.0`;
const VIEW3 = `${R}/.claude/plugins/cache/mkt/legacy/0.1.0`;
const viewTree: Op[] = [
  RES,
  W(`${VIEW}/skills/a/SKILL.md`, "a\n"),
  W(`${VIEW}/skills/b/SKILL.md`, "b changed\n"),
  W(`${VIEW}/user-file.md`, "mine\n"),
  W(`${VIEW}/README.md`, "readme\n"),
  L("README.md", `${VIEW}/AGENTS.md`),
  L("README.md", `${VIEW}/OLD-LINK.md`),
  W(`${HOME}/outside-view.md`, "outside\n"),
  L(`${HOME}/outside-view.md`, `${VIEW}/OUT-LINK.md`),
  W(`${VIEW2}/rules/r.md`, "r\n"),
  W(`${VIEW2}/extra.md`, "extra\n"),
  W(`${VIEW3}/x.md`, "x\n"),
  OWN(".claude/plugins/cache/mkt/legacy/0.1.0/x.md", "x\n"),
  OWN(".claude/plugins/cache/mkt/plug/1.0.0/user-file.md", "mine\n"),
  VIEWS({
    version: 2,
    views: {
      [VIEW]: {
        created: true,
        files: {
          "skills/a/SKILL.md": hashGeneratedContent("a\n"),
          "skills/b/SKILL.md": hashGeneratedContent("b\n"),
          "README.md": hashGeneratedContent("readme\n"),
          "AGENTS.md": hashGeneratedContent("symlink:README.md"),
          "OLD-LINK.md": hashGeneratedContent("readme\n"),
          "OUT-LINK.md": hashGeneratedContent("outside\n"),
          "1": "",
        },
      },
      [VIEW2]: { created: false, files: { "rules/r.md": hashGeneratedContent("r\n") } },
      [VIEW3]: { created: true, files: {}, legacy: true },
      [`${R}/.claude/plugins/cache/mkt/gone/9`]: { created: true, files: { "a.md": "sha256:x" }, junk: 1 },
      bad: 1,
    },
  }),
];
const viewPaths = [
  ".claude/plugins/cache/mkt/plug/1.0.0/skills/a/SKILL.md",
  ".claude/plugins/cache/mkt/plug/1.0.0/skills/b/SKILL.md",
  ".claude/plugins/cache/mkt/plug/1.0.0/user-file.md",
  ".claude/plugins/cache/mkt/plug/1.0.0/README.md",
  ".claude/plugins/cache/mkt/plug/1.0.0/AGENTS.md",
  ".claude/plugins/cache/mkt/plug/1.0.0/OLD-LINK.md",
  ".claude/plugins/cache/mkt/plug/1.0.0/OUT-LINK.md",
  ".claude/plugins/cache/mkt/other/2.0.0/rules/r.md",
  ".claude/plugins/cache/mkt/other/2.0.0/extra.md",
  ".claude/plugins/cache/mkt/legacy/0.1.0/x.md",
];
scenarios.push({
  name: "host plugin folders",
  ops: [
    ...viewTree,
    ...viewPaths.map((p) => op("classify", R, p)),
    ...viewPaths.map((p) => op("viewWritten", `${R}/${p}`)),
    op("viewWritten", VIEW),
    op("viewWritten", `${R}/elsewhere.md`),
    op("viewRecord", VIEW),
    op("viewRecord", `${VIEW}/`),
    op("viewRecord", `${R}/nothing`),
    op("plan", R, viewPaths),
    op("plan", R, viewPaths, { forceRemove: true }),
    op("execute", R, viewPaths, { applyId: "apply-v", snapshotId: "snap-v" }),
    op("execute", R, viewPaths, { applyId: "apply-v2", snapshotId: "snap-v2", forceRemove: true }),
  ],
});

scenarios.push({
  name: "host plugin folder records",
  ops: [
    VIEWS([`${R}/a/b/../c`, 5, `${R}/legacy`]),
    op("viewRecord", `${R}/a/c`),
    op("viewWritten", `${R}/a/c/x`),
    op("viewRecordFiles", `${R}/a/c`, false, { "x.md": "sha256:1" }),
    op("viewRecordFiles", `${R}/new/view/`, false, {}),
    op("viewRecordFiles", `${R}/new/view`, false, { "b.md": "sha256:b", "a.md": "sha256:a", "10": "sha256:10", "2": "" }),
    op("viewRecordFiles", `${R}/new/view`, true, { "c.md": "sha256:c" }, ["a.md", "zzz"]),
    op("viewRecordFiles", `${R}/new/view`, false, {}, ["b.md", "c.md", "10", "2"]),
    op("viewRecordFiles", `${R}/new/view2`, false, { "a.md": "sha256:a" }),
    op("viewRecordFiles", `${R}/new/view2`, false, {}, ["a.md"]),
    op("viewRecordFiles", `${R}/legacy`, false, { "l.md": "sha256:l" }),
    W(`${HT}/cache/host-plugin-views.json`, "{not json"),
    op("viewRecord", `${R}/a/c`),
    W(`${HT}/cache/host-plugin-views.json`, JSON.stringify({ version: 2, views: [] })),
    op("viewRecord", `${R}/a/c`),
    W(`${HT}/cache/host-plugin-views.json`, "null"),
    op("viewRecordFiles", `${R}/z`, true, {}),
    ...[
      "plugins/cache/a/b/c/d.md", ".claude/plugins/cache/a/b/c/", "x/plugins/cache/a/b/c", "plugins/cache/a/b/c",
      "plugins\\cache\\a\\b\\c\\d", "plugins/cache//b/c/d", "myplugins/cache/a/b/c/d", "",
    ].map((p) => op("isHostPluginCacheFile", p)),
  ],
});

scenarios.push({
  name: "host plugin folder pruning",
  ops: [
    W(`${HOME}/c/plugins/cache/m/p/1/skills/a/SKILL.md`, "a"),
    op("__mkdir", `${HOME}/c/plugins/cache/m/p/1/skills/empty/deeper`),
    W(`${HOME}/c/plugins/cache/m/q/1/keep.md`, "k"),
    W(`${HOME}/c/plugins/cache/m/q/1/mine.md`, "m"),
    W(`${HOME}/c/plugins/cache/m/u/1/user.md`, "u"),
    W(`${HOME}/c/plugins/cache/n/only/1/f.md`, "f"),
    op("__mkdir", `${HOME}/c/plugins/cache/m/p/1/linked-target`),
    L(`${HOME}/c/plugins/cache/m/p/1/linked-target`, `${HOME}/c/plugins/cache/m/p/1/dirlink`),
    VIEWS({
      version: 2,
      views: {
        [`${HOME}/c/plugins/cache/m/p/1`]: { created: true, files: { "skills/a/SKILL.md": "h" } },
        [`${HOME}/c/plugins/cache/m/q/1`]: { created: false, files: { "keep.md": "k", "mine.md": "m" } },
        [`${HOME}/c/plugins/cache/m/u/1`]: { created: false, files: { "gone.md": "g" } },
        [`${HOME}/c/plugins/cache/n/only/1`]: { created: true, files: { "f.md": "f" } },
      },
    }),
    op("__sql", "SELECT 1"),
    { fn: "removeFileOrLink", args: [`${HOME}/c/plugins/cache/m/p/1/skills/a/SKILL.md`] },
    op("viewsPrune", [`${HOME}/c/plugins/cache/m/p/1/skills/a/SKILL.md`, `${HOME}/c/plugins/cache/m/q/1/mine.md`, `${HOME}/c/plugins/cache/m/u/1/gone.md`, `${HOME}/nowhere.md`]),
    op("removeFileOrLink", `${HOME}/c/plugins/cache/n/only/1/f.md`),
    op("viewsPrune", [`${HOME}/c/plugins/cache/n/only/1/f.md`]),
    op("viewsPrune", []),
    // A folder HarnessTap created keeps its other files; its empty folders go.
    W(`${HOME}/c/plugins/cache/k/keep/1/a.md`, "a"),
    W(`${HOME}/c/plugins/cache/k/keep/1/b.md`, "b"),
    op("__mkdir", `${HOME}/c/plugins/cache/k/keep/1/empty/inner`),
    // The only folder under its own cache: the cache folder itself stays.
    W(`${HOME}/d/plugins/cache/m/p/1/x.md`, "x"),
    W(`${HOME}/d/keep.md`, "keep"),
    VIEWS({
      version: 2,
      views: {
        [`${HOME}/c/plugins/cache/k/keep/1`]: { created: true, files: { "a.md": "a", "b.md": "b" } },
        [`${HOME}/d/plugins/cache/m/p/1`]: { created: true, files: { "x.md": "x" } },
      },
    }),
    op("removeFileOrLink", `${HOME}/c/plugins/cache/k/keep/1/a.md`),
    op("removeFileOrLink", `${HOME}/d/plugins/cache/m/p/1/x.md`),
    op("viewsPrune", [`${HOME}/c/plugins/cache/k/keep/1/a.md`, `${HOME}/d/plugins/cache/m/p/1/x.md`]),
    op("viewsPrune", [`${HOME}/nowhere.md`]),
    op("__mkdir", `${HOME}/e/a/b`),
    op("__mkdir", `${HOME}/e/c`),
    W(`${HOME}/e/d/file.md`, "d"),
    op("removeEmptyDirsUnder", `${HOME}/e`),
    op("__mkdir", `${HOME}/e2/x`),
    op("removeEmptyDirsUnder", `${HOME}/e2`),
    op("removeEmptyDirsUnder", `${HOME}/missing`),
  ],
});

// 3. Folders: only empty ones go, never past a container or the root.
scenarios.push({
  name: "empty folders",
  ops: [
    op("__mkdir", `${R}/a/b/c`),
    op("pruneAncestors", `${R}/a/b/c/file.md`, R),
    op("__mkdir", `${R}/skills/s/x`),
    op("pruneAncestors", `${R}/skills/s/x/file.md`, R),
    op("__mkdir", `${R}/k/l`),
    W(`${R}/k/keep.md`, "keep"),
    op("pruneAncestors", `${R}/k/l/m/file.md`, R),
    op("__mkdir", `${R}/agents`),
    op("pruneAncestors", `${R}/agents/file.md`, R),
    op("__mkdir", `${R}/p/q`),
    op("pruneAncestors", `${R}/p/q/file.md`, `${R}/p/`),
    op("__mkdir", `${HOME}/out/side`),
    op("pruneAncestors", `${HOME}/out/side/file.md`, R),
    op("__mkdir", `${R}/t/target`),
    L(`${R}/t/target`, `${R}/t/linkdir`),
    op("pruneAncestors", `${R}/t/linkdir/file.md`, R),
    op("pruneAncestors", `${R}/file.md`, R),
    op("__mkdir", `${R}/hooks/h/rules/r`),
    op("pruneAncestors", `${R}/hooks/h/rules/r/f`, R),
    op("removeFileOrLink", `${R}/t`),
    op("removeFileOrLink", `${R}/t/linkdir`),
    op("removeFileOrLink", `${R}/t/missing`),
    op("removeFileOrLink", `${R}/t/missing/x`),
    W(`${R}/plain.md`, "p"),
    op("removeFileOrLink", `${R}/plain.md`),
    op("removeFileOrLink", `${R}/plain.md/child`),
    W(`${R}/plain2.md`, "p"),
    op("removeFileOrLink", `${R}/plain2.md/child`),
  ],
});

// 4. Backups and rewrites.
scenarios.push({
  name: "backups",
  ops: [
    RES,
    W(`${R}/pristine.md`, "pristine\n", 0o640),
    OWN("pristine.md", "pristine\n"),
    W(`${R}/already.md`, "already\n"),
    OWN("already.md", "already\n"),
    W(`${HT}/trash/apply-b/already.md`, "older trash copy\n"),
    W(`${R}/forced.md`, "user text\n"),
    OWN("forced.md", "harness text\n"),
    W(`${R}/target.md`, "t"),
    L("target.md", `${R}/link.md`),
    OWN("link.md", "t"),
    L("nowhere", `${R}/dangling.md`),
    OWN("dangling.md", "symlink:nowhere"),
    W(`${HT}/trash/apply-b/x`, "a file where a folder must go"),
    W(`${R}/x/y.md`, "y"),
    OWN("x/y.md", "y"),
    op("execute", R, ["pristine.md", "already.md", "forced.md", "link.md", "dangling.md"], { applyId: "apply-b", snapshotId: "snap-b", forceRemove: true }),
    op("execute", R, ["x/y.md"], { applyId: "apply-b", snapshotId: "snap-b" }),
    W(`${R}/rw.md`, "before\n", 0o600),
    op("rewrite", R, "rw.md", Buffer.from("after\n").toString("base64"), "apply-r", "snap-r"),
    op("rewrite", R, "rw.md", Buffer.from("again\n").toString("base64"), "apply-r", "snap-r", 0o755),
    op("rewrite", R, "new/dir/file.md", Buffer.from("created\n").toString("base64"), "apply-r", null, 0o700),
    op("rewrite", R, "absent.md", null, "apply-r", "snap-r"),
    W(`${R}/del/sub/file.md`, "delete me\n"),
    OWN("del/sub/file.md", "delete me\n"),
    op("rewrite", R, "del/sub/file.md", null, "apply-r2", "snap-r2"),
    L("pointed.md", `${R}/via-dangling.md`),
    op("rewrite", R, "via-dangling.md", Buffer.from("through\n").toString("base64"), "apply-r3", null),
    W(`${R}/target2.md`, "t2"),
    L("target2.md", `${R}/link2.md`),
    op("rewrite", R, "link2.md", null, "apply-r4", "snap-r4"),
    op("__mkdir", `${R}/adir`),
    op("rewrite", R, "adir", Buffer.from("x").toString("base64"), "apply-r5", null),
  ],
});

// 4b. A root on another filesystem than the trash: the move falls back to a copy.
scenarios.push({
  name: "another filesystem",
  ops: [
    RES,
    W(`${XDEV}/owned.md`, "owned\n", 0o640),
    OWN("owned.md", "owned\n", XDEV),
    W(`${XDEV}/sub/two.md`, "two\n"),
    OWN("sub/two.md", "two\n", XDEV),
    W(`${XDEV}/changed.md`, "user\n"),
    OWN("changed.md", "harness\n", XDEV),
    op("execute", XDEV, ["owned.md", "sub/two.md", "changed.md"], { applyId: "apply-x", snapshotId: "snap-x" }),
    op("restore", "apply-x", undefined, XDEV),
    op("execute", XDEV, ["owned.md", "changed.md"], { applyId: "apply-y", forceRemove: true }),
  ],
});

// 5. Restoring a removal.
scenarios.push({
  name: "restore removals",
  ops: [
    RES,
    W(`${R}/a.md`, "a\n", 0o750),
    OWN("a.md", "a\n"),
    W(`${R}/b/c.md`, "c\n"),
    OWN("b/c.md", "c\n"),
    W(`${R}/t.md`, "t"),
    L("t.md", `${R}/l.md`),
    OWN("l.md", "t"),
    W(`${R}/blocked/d.md`, "d\n"),
    OWN("blocked/d.md", "d\n"),
    W(`${R}/taken.md`, "taken\n"),
    OWN("taken.md", "taken\n"),
    op("execute", R, ["a.md", "b/c.md", "l.md", "blocked/d.md", "taken.md"], { applyId: "apply-x", snapshotId: "snap-x" }),
    W(`${R}/blocked`, "a file where the folder was"),
    W(`${R}/taken.md`, "new owner\n"),
    op("restore", undefined, "snap-x", R),
    op("restore", "apply-x", undefined, R),
    op("restore", undefined, undefined, R),
    op("restore", "apply-none", undefined, R),
    // A trash folder with no rows: walked.
    W(`${HT}/trash/apply-walk/w.md`, "walked\n", 0o711),
    W(`${HT}/trash/apply-walk/sub/deeper/z.md`, "z\n"),
    L("w.md", `${HT}/trash/apply-walk/wl.md`),
    W(`${HT}/trash/apply-walk/blocked/inner.md`, "i"),
    W(`${HT}/trash/apply-walk/B.md`, "upper"),
    op("restore", "apply-walk", undefined, R),
    op("restore", "apply-walk", undefined, R),
  ],
});

// 6. Trash pruning keeps the newest folders and any folder holding a backup's only copy.
const trashOps: Op[] = [];
for (let i = 0; i < 14; i++) {
  trashOps.push(W(`${HT}/trash/t${String(i).padStart(2, "0")}/f.md`, `f${i}`));
  trashOps.push(op("__utimes", `${HT}/trash/t${String(i).padStart(2, "0")}`, 1_700_000_000 + ((i * 5) % 14) * 100));
}
scenarios.push({
  name: "trash pruning",
  ops: [
    op("pruneTrash"),
    ...trashOps,
    W(`${HT}/trash/a-file`, "not a folder"),
    op("__mkdir", `${HOME}/linked-trash`),
    L(`${HOME}/linked-trash`, `${HT}/trash/zlink`),
    op("__utimes", `${HOME}/linked-trash`, 1_600_000_000),
    SQL("INSERT INTO apply_removal_backups (id, apply_id, snapshot_id, relative_path, content, mode, in_trash, created_at) VALUES ('b1', 't03', NULL, 'f.md', X'', 0, 1, 't');"),
    SQL("INSERT INTO apply_removal_backups (id, apply_id, snapshot_id, relative_path, content, mode, created_at) VALUES ('b2', 't04', NULL, 'f.md', X'00', 0, 't');"),
    op("pruneTrash", 12),
    op("pruneTrash"),
    op("pruneTrash", 3),
    op("pruneTrash", 0),
    op("trashRoot"),
    ...[`${HT}/trash`, `${HT}/trash/x`, `${HT}/trash/../trash/y`, `${HT}/trashy`, `${HT}`, "relative"].map((p) => op("trashTarget", p)),
  ],
});

// 7. Shared configs are merged key by key, never removed for a hash mismatch.
const settingsLive = JSON.stringify(
  {
    model: "opus",
    env: { KEEP: "1", SHARED: "old" },
    permissions: { allow: ["Read"], defaultMode: "plan" },
    enabledPlugins: { "user@m": true },
    hooks: { Stop: [{ hooks: [{ type: "command", command: "user-hook" }] }] },
  },
  null,
  2,
);
const settingsGen = JSON.stringify({
  env: { SHARED: "new", ADDED: "2" },
  permissions: { allow: ["Write"], deny: ["Bash"] },
  enabledPlugins: { "ht@m": true },
  hooks: { PreToolUse: [{ hooks: [{ type: "command", command: "${CLAUDE_PLUGIN_ROOT}/x.sh" }] }] },
});
scenarios.push({
  name: "shared configs",
  ops: [
    ...[
      ".claude/settings.json", "./.claude/settings.json", "~/.claude/settings.json", "x\\.claude\\settings.json", ".claude.json",
      "proj/.claude.json", ".config/muse/settings.json", ".minimax/mcp.json", ".mcp.json", "MCP.JSON", "a/mcp-config.json",
      ".mcp-config.json", "mcp_config.json", "hooks.json", "x/config.toml", "Config.TOML", "opencode.json", "settings.json",
      "CLAUDE.md", "docs/AGENTS.md", "agent.md", "GEMINI.md", ".windsurfrules", ".cursorrules", ".goosehints", ".rules",
      ".github/copilot-instructions.md", "copilot-instructions.MD", ".cursor/rules/x.mdc", "readme.md", "skills/a/SKILL.md",
      ".codex/config.toml", ".gemini/settings.json", "notmcp.json", "mcp.jsonx", ".vscode/mcp.json", "AGENTS.mdc", "",
      "a/.claude/settings.json", ".claude/settings.json/", ".github/instructions/x.instructions.md", "CONVENTIONS.md",
      "gemini-extension.json", "x/gemini-extension.json", "xgemini-extension.json", ".config/goose/config.yaml", "proj/.aider.conf.yml",
      "AGENTS.local.md", "agents.local.md", ".kiro/hooks/", ".kiro/hooks/x.json", ".minimax/config.yaml", "a/.dsh/settings.yaml", "cody.json",
      "hoo\u212As.json", "CLAUDE.MD", "Claude.md", "\u212Aonfig.toml", "SETTINGS.JSON", ".config/muse/settings.json/", "x/.minimax/mcp.json",
      ".config/muse", ".minimaxx/mcp.json", "a/.claude.json/x",
    ].flatMap((p) => [op("isMuseSettings", p), op("isMinimaxMcp", p), op("isMergeable", p), op("isShared", p), op("isClaudeSettings", p), op("isClaudeUserJson", p), op("normalizeHostConfigPath", p), op("keysIsSettingsPath", p)]),
    op("mergeClaudeSettings", settingsLive, settingsGen),
    ...claudeRecordCases(),
    op("mergeClaudeSettings", null, settingsGen),
    op("mergeClaudeSettings", "", settingsGen),
    op("mergeClaudeSettings", "{broken", settingsGen),
    op("mergeClaudeSettings", settingsLive, "not json"),
    op("mergeClaudeSettings", settingsLive, JSON.stringify({ hooks: { X: [{ hooks: [{ type: "command", command: "${CLAUDE_PLUGIN_ROOT}/only" }] }] } })),
    op("mergeClaudeSettings", "{\r\n\t\"env\": {\"A\": 1}\r\n}\r\n", JSON.stringify({ env: { B: 2 } })),
    op("mergeClaudeSettings", "// c\n{\n  \"env\": {}, // trailing\n}\n", JSON.stringify({ env: { B: 2 }, model: "x" })),
    op("mergeClaudeUserJson", JSON.stringify({ oauthAccount: { id: 1 }, projects: { "/p": { mcpServers: { local: {} } } }, mcpServers: { user: { command: "u" } } }, null, 2), JSON.stringify({ mcpServers: { ht: { command: "h" } } })),
    op("mergeClaudeUserJson", "{broken", JSON.stringify({ mcpServers: { ht: {} } })),
    op("mergeClaudeUserJson", null, JSON.stringify({ mcpServers: { ht: {} } })),
    op("mergeClaudeUserJson", "{\"a\":1}", "[1]"),
    op("mergeClaudeUserJson", null, "nope"),
    op("mergeMuse", JSON.stringify({ model: "m", mcp_servers: { a: {} }, telemetry: false }), JSON.stringify({ mcp_servers: { b: {} }, schema_version: 3 })),
    op("mergeMuse", null, JSON.stringify({ mcp_servers: { b: {} } })),
    op("mergeMuse", null, "x"),
    op("mergeMinimax", JSON.stringify({ mcpServers: { a: { c: 1 } }, other: true }), JSON.stringify({ mcpServers: { a: { c: 2 }, b: {} } })),
    op("mergeMinimax", "{broken", JSON.stringify({ mcpServers: {} })),
    op("mergeMinimax", JSON.stringify({ mcpServers: { a: { command: "x", env: { K: "v" }, timeout: 9 } } }, null, 2), JSON.stringify({ mcpServers: { a: { command: "y" } } })),
    op("mergeMinimax", "   \n", JSON.stringify({ mcpServers: { a: {} } })),
    op("mergeClaudeUserJson", JSON.stringify({ mcpServers: { ht: { command: "old", args: ["a"], userKey: 1 } } }), JSON.stringify({ mcpServers: { ht: { command: "new" } } })),
    op("mergeClaudeSettings", "{broken", JSON.stringify({ env: { A: "1" } })),
    op("mergeMuse", "not json", JSON.stringify({ mcp_servers: { a: {} } })),
    RES,
    W(`${R}/.claude/settings.json`, "{\"changed\": true}\n"),
    OWN(".claude/settings.json", "{}", R, { action: "edit-file" }),
    W(`${R}/.mcp.json`, "{\"changed\": true}\n"),
    OWN(".mcp.json", "{}"),
    W(`${R}/CLAUDE.md`, "changed\n"),
    OWN("CLAUDE.md", "original\n"),
    W(`${R}/skill.md`, "changed\n"),
    OWN("skill.md", "original\n"),
    W(`${R}/same.md`, "same\n"),
    OWN("same.md", "same\n"),
    op("skippedKeeps", R, [".claude/settings.json", ".mcp.json", "CLAUDE.md", "skill.md", "same.md", "unmanaged.md", "./skill.md", "", "skill.md"]),
    op("plan", R, [".claude/settings.json", ".mcp.json", "CLAUDE.md"]),
  ],
});

// 8. The Claude settings key records.
const SETTINGS = `${R}/.claude/settings.json`;
scenarios.push({
  name: "claude settings records",
  ops: [
    op("keysRecordAdded", SETTINGS, null, JSON.stringify({ enabledPlugins: { "b@m": true, "a@m": false, constructor: true } })),
    op("keysRecordAdded", SETTINGS, JSON.stringify({ enabledPlugins: { "b@m": true } }), JSON.stringify({ enabledPlugins: { "b@m": true, "c@m": true, toString: 1 } })),
    op("keysRecordAdded", SETTINGS, "{bad", "{bad"),
    op("keysRecordAdded", SETTINGS, null, JSON.stringify({ enabledPlugins: [1] })),
    op("keysRecordAdded", `${R}/./x/../.claude/settings.json`, null, JSON.stringify({ enabledPlugins: { "d@m": true } })),
    op("keysIs", SETTINGS, "a@m"),
    op("keysIs", SETTINGS, "zz"),
    W(SETTINGS, JSON.stringify({ enabledPlugins: { "a@m": true, "d@m": true } })),
    op("keysForget", SETTINGS, "snap-k"),
    op("keysForget", SETTINGS, "snap-k"),
    W(SETTINGS, JSON.stringify({ enabledPlugins: { "a@m": true } })),
    op("keysForget", SETTINGS, "bad id!"),
    W(SETTINGS, "null"),
    op("keysForget", SETTINGS, "snap-k"),
    W(SETTINGS, JSON.stringify({ other: 1 })),
    op("keysForget", SETTINGS, "snap-k"),
    W(SETTINGS, JSON.stringify({ enabledPlugins: { "b@m": true, "c@m": true, "zz@m": true } })),
    op("keysRestore", SETTINGS, "snap-k"),
    op("keysRestore", SETTINGS, "missing-snap"),
    op("keysRestore", SETTINGS, "../escape"),
    W(`${HT}/cache/claude-enabled-plugins.json`, JSON.stringify({ version: 1, files: [] })),
    op("keysRecordAdded", SETTINGS, null, JSON.stringify({ enabledPlugins: { "q@m": true } })),
    W(`${HT}/cache/claude-enabled-plugins.json`, JSON.stringify({ version: 2, files: { x: ["a"] } })),
    op("keysRecordAdded", SETTINGS, null, JSON.stringify({ enabledPlugins: { "q@m": true } })),
    op("mktRecordAdded", SETTINGS, null, JSON.stringify({ extraKnownMarketplaces: { m1: { source: { source: "github", repo: "a/b" } }, m2: { b: 2, a: 1 } } })),
    op("mktRecordAdded", SETTINGS, JSON.stringify({ extraKnownMarketplaces: { m1: {} } }), JSON.stringify({ extraKnownMarketplaces: { m1: {}, m3: [1, { z: 1, y: 2 }], valueOf: 1 } })),
    op("mktRecordAdded", SETTINGS, null, "{bad"),
    op("mktIs", SETTINGS, "m2", { a: 1, b: 2 }),
    op("mktIs", SETTINGS, "m2", { a: 1, b: 3 }),
    op("mktIs", SETTINGS, "nope", {}),
    W(SETTINGS, JSON.stringify({ extraKnownMarketplaces: { m1: { source: { repo: "a/b", source: "github" } }, m2: { a: 1, b: "changed" } } })),
    op("mktForget", SETTINGS, "snap-m"),
    op("mktForget", SETTINGS, "snap-m"),
    W(SETTINGS, JSON.stringify({ extraKnownMarketplaces: {} })),
    op("mktForget", SETTINGS),
    W(SETTINGS, JSON.stringify({ extraKnownMarketplaces: { m3: [1, { y: 2, z: 1 }] } })),
    op("mktRestore", SETTINGS, "snap-m"),
    op("mktRestore", SETTINGS, "nothing"),
    W(`${HT}/cache/claude-settings-marketplaces.json`, JSON.stringify({ version: 1, files: { [SETTINGS]: { legacy: createHash("sha256").update(JSON.stringify({ b: 1, a: 2 })).digest("hex") } } })),
    op("mktIs", SETTINGS, "legacy", { b: 1, a: 2 }),
    op("mktIs", SETTINGS, "legacy", { a: 2, b: 1 }),
    W(SETTINGS, "null"),
    op("mktForget", SETTINGS, "snap-m"),
    // A forgotten entry comes back only when it is again what HarnessTap wrote.
    W(`${HT}/cache/claude-settings-marketplaces.json`, JSON.stringify({ version: 1, files: {} })),
    W(SETTINGS, JSON.stringify({ extraKnownMarketplaces: { m1: { source: { source: "github", repo: "a/b" } }, m2: { a: 1, b: 2 } } })),
    op("mktRecordAdded", SETTINGS, null, JSON.stringify({ extraKnownMarketplaces: { m1: { source: { source: "github", repo: "a/b" } }, m2: { a: 1, b: 2 } } })),
    W(SETTINGS, JSON.stringify({ extraKnownMarketplaces: {} })),
    op("mktForget", SETTINGS, "snap-n"),
    W(SETTINGS, JSON.stringify({ extraKnownMarketplaces: { m1: { source: { repo: "a/b", source: "github" } }, m2: { a: 1, b: "user" } } })),
    op("mktRestore", SETTINGS, "snap-n"),
    op("mktIs", SETTINGS, "m1", { source: { source: "github", repo: "a/b" } }),
    op("mktIs", SETTINGS, "m2", { a: 1, b: "user" }),
    W(`${HT}/cache/claude-settings-marketplaces.json`, JSON.stringify({ version: 2, files: { [SETTINGS]: { m9: createHash("sha256").update("{}").digest("hex") } } })),
    op("mktIs", SETTINGS, "m9", {}),
    W(`${HT}/cache/claude-settings-marketplaces.json`, JSON.stringify({ version: 1, files: { [SETTINGS]: { m9: createHash("sha256").update("{}").digest("hex") } } })),
    op("mktIs", SETTINGS, "m9", {}),
  ],
});

// 9. Removed ownership and folder records, saved and put back.
scenarios.push({
  name: "removed ownership",
  ops: [
    RES,
    W(`${R}/a.md`, "a\n"),
    OWN("a.md", "a\n"),
    OWN("a.md", "a\n", R, { resource: "res2", managed: 1, action: "edit-file" }),
    W(`${R}/.claude/settings.json`, "{}"),
    OWN(".claude/settings.json", "{\"old\":1}", R, { action: "edit-file" }),
    W(`${R}/gone-res.md`, "g\n"),
    OWN("gone-res.md", "g\n", R, { resource: "res2" }),
    op("ownSave", "snap-o", R, ["a.md", ".claude/settings.json", "gone-res.md", "none.md"]),
    op("ownSave", "snap-o", R, ["a.md"]),
    op("ownSave", null, R, ["a.md"]),
    op("ownSave", "bad/id", R, ["a.md"]),
    op("ownSave", "snap-empty", R, ["none.md"]),
    SQL("DELETE FROM resource_materializations;"),
    W(`${R}/a.md`, "a\r\n"),
    op("ownRestore", "snap-o", R, ["a.md", ".claude/settings.json"], false),
    op("ownRestore", "snap-o", R, ["a.md", ".claude/settings.json"], true),
    SQL("DELETE FROM resource_materializations; DELETE FROM resources WHERE id = 'res2';"),
    op("ownRestore", "snap-o", `${R}/`, ["a.md", "gone-res.md"], false),
    op("ownRestore", "snap-o", `${HOME}/other`, ["a.md"], false),
    op("ownRestore", "nothing", R, ["a.md"], false),
    W(`${VIEW}/f.md`, "f\n"),
    W(`${VIEW}/g.md`, "g changed\n"),
    VIEWS({
      version: 2,
      views: {
        [VIEW]: { created: true, files: { "f.md": hashGeneratedContent("f\n"), "g.md": hashGeneratedContent("g\n") } },
        [VIEW2]: { created: false, files: { "r.md": "h" } },
        [VIEW3]: { created: true, files: {}, legacy: true },
      },
    }),
    op("viewsSave", "snap-o", R, [".claude/plugins/cache/mkt/plug/1.0.0/f.md", ".claude/plugins/cache/mkt/plug/1.0.0/g.md", ".claude/plugins/cache/mkt/legacy/0.1.0/x", "a.md"]),
    op("viewsSave", "snap-o", R, [".claude/plugins/cache/mkt/other/2.0.0/r.md", ".claude/plugins/cache/mkt/plug/1.0.0/f.md"]),
    op("viewsSave", "snap-o", R, []),
    VIEWS({ version: 2, views: {} }),
    op("viewsRestore", "snap-o", R, [".claude/plugins/cache/mkt/plug/1.0.0/f.md", ".claude/plugins/cache/mkt/plug/1.0.0/g.md"]),
    W(`${VIEW}/stray.md`, "s"),
    op("viewsRestore", "snap-o", R, [".claude/plugins/cache/mkt/plug/1.0.0/f.md"]),
    op("viewsRestore", "missing", R, ["a.md"]),
    // A folder holding only restored files (one in a subfolder) is HarnessTap's again.
    W(`${HOME}/v/plugins/cache/m/p/1/top.md`, "top\n"),
    W(`${HOME}/v/plugins/cache/m/p/1/sub/deep.md`, "deep\n"),
    W(`${HOME}/v/plugins/cache/m/q/1/top.md`, "top\n"),
    W(`${HOME}/v/plugins/cache/m/q/1/sub/user.md`, "user\n"),
    VIEWS({
      version: 2,
      views: {
        [`${HOME}/v/plugins/cache/m/p/1`]: { created: true, files: { "top.md": hashGeneratedContent("top\n"), "sub/deep.md": hashGeneratedContent("deep\n") } },
        [`${HOME}/v/plugins/cache/m/q/1`]: { created: true, files: { "top.md": hashGeneratedContent("top\n") } },
      },
    }),
    op("viewsSave", "snap-v", HOME, ["v/plugins/cache/m/p/1/top.md", "v/plugins/cache/m/q/1/top.md"]),
    VIEWS({ version: 2, views: {} }),
    op("viewsRestore", "snap-v", HOME, ["v/plugins/cache/m/p/1/top.md", "v/plugins/cache/m/p/1/sub/deep.md", "v/plugins/cache/m/q/1/top.md"]),
    op("viewRecord", `${HOME}/v/plugins/cache/m/p/1`),
    op("viewRecord", `${HOME}/v/plugins/cache/m/q/1`),
  ],
});

// Many snapshots: the oldest saves are pruned past 50.
const many: Op[] = [RES, W(`${R}/m.md`, "m"), OWN("m.md", "m")];
for (let i = 0; i < 52; i++) {
  many.push(op("ownSave", `s${String(i).padStart(2, "0")}`, R, ["m.md"]));
  many.push(op("__utimes", `${HT}/cache/removed-ownership/s${String(i).padStart(2, "0")}.json`, 1_700_000_000 + ((i * 11) % 52) * 10));
}
many.push(op("ownSave", "s99", R, ["m.md"]));
scenarios.push({ name: "removed ownership pruning", ops: many });

// 10. Hashes.
const tricky: Array<[string, number[]]> = [
  ["crlf", [...Buffer.from("a\r\nb\r\n\r\n")]],
  ["split-crlf", [...Buffer.from("ab\r"), ...Buffer.from("\ncd")]],
  ["trailing-cr", [...Buffer.from("x\r")]],
  ["cr-then-lf-lines", [...Buffer.from("x\r\n\n\r")]],
  ["only-newlines", [...Buffer.from("\n\n\n")]],
  ["empty", []],
  ["utf8", [...Buffer.from("é🎉中\n")]],
  ["invalid", [0x61, 0xff, 0xe2, 0x82, 0x41, 0xf0, 0x9f, 0x98, 0x0a, 0x0a]],
  ["truncated", [0x61, 0xe2, 0x82]],
  ["bom", [0xef, 0xbb, 0xbf, 0x61, 0x0d, 0x0a]],
  ["mid-newlines", [...Buffer.from("a\n\nb\n\n\nc\n")]],
  ["cesu", [0xed, 0xa0, 0x80, 0x0a]],
];
scenarios.push({
  name: "hashes",
  ops: [
    ...tricky.flatMap(([name, bytes]) => [
      op("__writeB64", `${HOME}/h/${name}`, Buffer.from(bytes).toString("base64")),
      op("hashOnDisk", `${HOME}/h/${name}`),
      ...[1, 2, 3, 4, 5, 7].map((c) => op("streamHash", `${HOME}/h/${name}`, c)),
    ]),
    ...["", "a", "a\n", "a\r\n", "a\r\n\n", "a\r", "\n", "x\ry\r\nz", "é", "\uFEFF"].map((t) => op("hashGenerated", t)),
    op("hashOnDisk", `${HOME}/h/missing`),
    op("__mkdir", `${HOME}/h/dir`),
    op("hashOnDisk", `${HOME}/h/dir`),
    W(`${HOME}/h/noread`, "x", 0o000),
    op("hashOnDisk", `${HOME}/h/noread`),
    L("crlf", `${HOME}/h/link`),
    L("missing", `${HOME}/h/dangling`),
    ...["link", "dangling", "crlf", "missing", "dir"].flatMap((n) => [op("hashFileOrLink", `${HOME}/h/${n}`), op("isSymlink", `${HOME}/h/${n}`)]),
    W(`${HOME}/root/in.md`, "in"),
    L("in.md", `${HOME}/root/l-in`),
    L(`${HOME}/h/crlf`, `${HOME}/root/l-out`),
    L("../root/in.md", `${HOME}/root/l-up-in`),
    L("missing-in", `${HOME}/root/l-dangle-in`),
    L("../missing-out", `${HOME}/root/l-dangle-out`),
    L(`${HOME}/root`, `${HOME}/root/l-self`),
    L(`${HOME}/rootish/x`, `${HOME}/root/l-prefix`),
    ...["l-in", "l-out", "l-up-in", "l-dangle-in", "l-dangle-out", "l-self", "l-prefix", "in.md", "missing"].map((n) => op("leafLeaves", `${HOME}/root`, `${HOME}/root/${n}`)),
    op("leafLeaves", `${HOME}/no-root`, `${HOME}/root/l-in`),
  ],
});

// 11. Plans, groups and notices.
const sk = (path: string, reason: string, extra: Record<string, unknown> = {}) => ({ path, reason, message: `m ${path}`, ...extra });
scenarios.push({
  name: "plans and notices",
  ops: [
    op("mergeSkips", [[sk("a", "modified"), sk("a", "unmanaged"), sk("b", "missing")], [sk("a", "modified", { forceable: false }), sk("c", "preexisting")], []]),
    op("group", { remove: ["x", "y"], skip: [sk("a", "modified"), sk("b", "unmanaged"), sk("c", "preexisting"), sk("d", "missing")] }),
    op("fromApplyFields", {}),
    op("fromApplyFields", { removed_files: ["r"], skipped_removals: [sk("m", "modified")] }),
    op("risky", { owned_unmodified: ["a"], owned_modified: ["b", "c"], unmanaged: ["d"] }),
    ...[
      { removed: [], forced: [] },
      { removed: ["a"] },
      { removed: ["a", "b"], forced: [] },
      { removed: ["a", "b", "c"], forced: [{ path: "b", reason: "modified" }, { path: "c", reason: "unmanaged" }] },
    ].map((r) => op("notice", { applyId: "x", backupDir: `${HOME}/.ht/trash/x`, skipped: [], warnings: [], ...r }, HOME)),
    op("notice", { applyId: "x", backupDir: "/elsewhere/trash/x", removed: ["a"], skipped: [], warnings: [] }, HOME),
    ...[
      ["/home/me/x", "/home/me"], ["/home/me", "/home/me/"], ["/home/me-other/x", "/home/me"], [" ~/a ", "/home/me"], ["~\\a\\b", "/h"],
      ["", "/h"], ["/x", "/"], ["C:\\Users\\Me\\x", "c:\\users\\me"], ["c:/users/me", "C:\\Users\\Me"], ["\\\\srv\\share\\x", "\\\\SRV\\share"],
      ["/home/me/x", "  /home/me  "], ["/a/b", "a"], ["~", "/h"], ["/h/x", "/h"], ["/h", "/h"], ["~/a/b", "~/a"],
      ["//SRV/share/x", "\\\\srv\\Share"], ["\\\\SRV\\share\\x", "//srv/share"], ["/Home/Me/x", "/home/me"],
      ["1:/Home/x", "1:/home"], ["C;/Home/x", "c;/home"], ["C:Home/x", "c:home"], ["C:/Home/x", "c:"], ["C:", "c:"],
      ["Ca/Home/x", "ca/home"], ["C:\\Home\\x", "c:\\home"], ["c:/k/x", "C:/\u212A"], ["C:/\u212A/x", "c:/k"], ["C:/\u212A", "c:/k"],
    ].map(([p, h]) => op("shorten", p, h)),
  ],
});

// 12. Ownership rows: who owns each written file, and the hash recorded for it.
const resource = (id: string, type: string, name: string, extra: Record<string, unknown> = {}) => ({
  id, type, name, description: `${name} description`, content: `${name} content\n`, metadata: {}, source: "manual", namespace: "",
  origin_kind: "manual", origin_ref: "", content_hash: "", content_blob_ref: "", created_at: "t", updated_at: "t", ...extra,
});
const RESOURCES = [
  resource("i1", "instruction", "first"),
  resource("i2", "instruction", "second", { namespace: "team" }),
  resource("s1", "skill", "demo", { content: "---\nname: demo\ndescription: d\n---\nbody\n" }),
  resource("m1", "mcp_server", "srv", { content: JSON.stringify({ command: "node", args: ["x"] }) }),
  resource("m2", "mcp_server", "srv2", { content: JSON.stringify({ command: "py" }) }),
  resource("e1", "env_var", "KEY", { content: "value" }),
  resource("p1", "permission", "Read", { metadata: { action: "allow", pattern: "Read(*)" } }),
  resource("a1", "agent", "helper", { content: "---\nname: helper\ndescription: h\n---\nhelp\n" }),
  resource("c1", "command", "go", { content: "do it\n" }),
  resource("r1", "rule", "style", { content: "be nice\n", metadata: { globs: ["src/**"], always_apply: false } }),
  resource("r2", "rule", "always", { content: "always\n", metadata: { globs: [], always_apply: true } }),
  resource("s9", "skill", "demo", { content: "---\nname: demo\ndescription: other\n---\nother body\n" }),
  resource("s1", "skill", "dup-id", { content: "---\nname: dup-id\ndescription: d\n---\nx\n" }),
];
/** mergeClaudeSettings with a record of what HarnessTap added before (question 3). */
function claudeRecordCases() {
  const h = (v: unknown) => managedEntries.entryHash(v);
  const hook = (command: string) => ({ hooks: [{ type: "command", command }] });
  const live = JSON.stringify({
    permissions: { allow: ["Read", "Write", "Old", "Old"], deny: ["Bash"], defaultMode: "plan" },
    hooks: { Stop: [hook("user.sh"), hook("ht-old.sh")], PreToolUse: [hook("ht-only.sh")] },
    other: 1,
  }, null, 2);
  const gen = (g: unknown) => JSON.stringify(g);
  const rec = {
    "permissions.allow": [h("Old"), h("Write")],
    "permissions.deny": [h("Bash")],
    "hooks.Stop": [h(hook("ht-old.sh"))],
    "hooks.PreToolUse": [h(hook("ht-only.sh"))],
  };
  return [
    op("mergeClaudeSettings", live, gen({ permissions: { allow: ["Write"] } }), rec),
    op("mergeClaudeSettings", live, gen({ permissions: { allow: ["Write", "New"], ask: ["Edit"] } }), rec),
    op("mergeClaudeSettings", live, gen({ permissions: { allow: ["Old"] }, hooks: { Stop: [hook("ht-old.sh")] } }), rec),
    op("mergeClaudeSettings", live, gen({ env: { A: "1" } }), rec),
    op("mergeClaudeSettings", live, gen({ env: { A: "1" } }), { ...rec, "permissions.allow": [h("Old"), h("Old"), h("Read")] }),
    op("mergeClaudeSettings", live, gen({ hooks: { Stop: [hook("new.sh")], SessionStart: [hook("s.sh")] } }), rec),
    op("mergeClaudeSettings", live, gen({ hooks: { Stop: [hook("${CLAUDE_PLUGIN_ROOT}/x.sh")] } }), rec),
    op("mergeClaudeSettings", live, gen({ permissions: "x", hooks: [1] }), rec),
    op("mergeClaudeSettings", live, gen({ permissions: { allow: ["Read"], defaultMode: "auto" } }), {}),
    op("mergeClaudeSettings", live, gen({ permissions: { allow: ["Write"] } }), { "permissions.allow": "bad", "hooks.Stop": [5] }),
    op("mergeClaudeSettings", null, gen({ permissions: { allow: ["Write"] }, hooks: { Stop: [hook("a.sh")] } }), rec),
    op("mergeClaudeSettings", "{broken", gen({ permissions: { allow: ["Write"] } }), rec),
    op("mergeClaudeSettings", JSON.stringify({ permissions: { allow: "notalist" }, hooks: { Stop: "x" } }), gen({ permissions: { allow: ["Write"] }, hooks: { Stop: [hook("a.sh")] } }), rec),
  ];
}

const persistFiles = [
  { path: "a.md", content: "a\r\n\n", managedEntries: { "permissions.allow": ["h2", "h1", "h1"], "hooks.Stop": [], "b.list": ["x"] }, ownership: [{ resource_id: "res1", action: "delete-file", ownership_key: "skill:s1", managed_container: false }] },
  { path: "bin.dat", content: Buffer.from([0xff, 0x41, 0x0d, 0x0a]).toString("base64"), encoding: "base64", ownership: [{ resource_id: "res1", action: "delete-file", ownership_key: "skill:s1", managed_container: false }] },
  { path: "skipped.md", content: "user kept\n", managedEntries: { k: ["never"] }, ownership: [{ resource_id: "res1", action: "delete-file", ownership_key: "skill:s1", managed_container: false }] },
  { path: "shared.md", content: "both\n", managedEntries: {}, ownership: [
    { resource_id: "res1", action: "edit-file", ownership_key: "skill:s1", managed_container: false },
    { resource_id: "gone", action: "edit-file", ownership_key: "rule:x", managed_container: false },
    { resource_id: "res2", action: "edit-file", ownership_key: "rule:r2", managed_container: true },
  ] },
  { path: "none.md", content: "n\n", managedEntries: { k: ["no-row"] }, ownership: [] },
  { path: "plain.md", content: "p\n" },
  { path: "utf8.md", content: "é\n", encoding: "utf8", ownership: [{ resource_id: "res2", action: "delete-directory", ownership_key: "rule:r2", managed_container: true }] },
];
scenarios.push({
  name: "ownership rows",
  ops: [
    ...["claude-code", "cursor", "codex", "goose"].flatMap((platform) => [
      op("attach", platform, R, "project", RESOURCES, [{ path: "uncovered.md", content: "u" }]),
      op("attach", platform, `${HOME}`, "global", RESOURCES.slice(0, 6), []),
    ]),
    op("attach", "claude-code", R, "project", [], [{ path: "x", content: "" }]),
    op("attach", "claude-code", R, "project", RESOURCES.slice(0, 2), []),
    RES,
    op("persist", "project", null, R, [
      { platformId: "claude-code", files: persistFiles, writtenPaths: ["a.md", "bin.dat", "shared.md", "none.md", "plain.md", "utf8.md", "ghost.md"] },
      { platformId: "cursor", files: persistFiles.slice(0, 1), writtenPaths: ["a.md"] },
    ]),
    op("persist", "project", null, R, [
      { platformId: "claude-code", files: [{ ...persistFiles[0], content: "a changed\n" }], writtenPaths: ["a.md"] },
    ]),
    op("persist", "global", null, HOME, [{ platformId: "codex", files: persistFiles.slice(0, 2), writtenPaths: [] }]),
    op("persist", "global", null, HOME, [{ platformId: "codex", files: persistFiles.slice(0, 2), writtenPaths: ["bin.dat"] }]),
    op("persist", "project", "no-such-project", R, [{ platformId: "codex", files: persistFiles.slice(0, 1), writtenPaths: ["a.md"] }]),
    op("persist", "project", null, R, []),
    // Files that already held the generated bytes: the record is saved for them too.
    op("persist", "project", null, R, [
      { platformId: "claude-code", files: [{ ...persistFiles[0], managedEntries: { "permissions.allow": ["h3"] } }, persistFiles[2], persistFiles[4]], writtenPaths: [], unchangedPaths: ["a.md", "skipped.md", "none.md", "ghost.md"] },
      { platformId: "cursor", files: [{ ...persistFiles[0], managedEntries: {} }], writtenPaths: [], unchangedPaths: ["a.md"] },
    ]),
    op("persist", "project", null, R, [
      { platformId: "claude-code", files: [{ ...persistFiles[0], managedEntries: { "hooks.Stop": ["h4"] } }], writtenPaths: [], unchangedPaths: ["other.md"] },
      { platformId: "claude-code", files: [{ ...persistFiles[2], managedEntries: { k: ["again"] } }], writtenPaths: ["skipped.md"], unchangedPaths: ["skipped.md"] },
    ]),
    op("persist", "global", null, HOME, [{ platformId: "codex", files: [{ ...persistFiles[0], managedEntries: { "mcp_servers.one.command": ["c1"] } }], writtenPaths: [], unchangedPaths: ["a.md"] }]),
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
  rmSync(XDEV, { recursive: true, force: true });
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
rmSync(XDEV, { recursive: true, force: true });
writeFileSync("rust/fs-layer-rs/tests/fixtures/safe-removal.json", JSON.stringify({ home: HOME, scenarios: out }, null, 1) + "\n");
console.log(`${out.length} scenarios, ${(out as Array<{ calls: unknown[] }>).reduce((n, s) => n + s.calls.length, 0)} calls`);
