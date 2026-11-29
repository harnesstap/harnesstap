// Records what the original's snapshot-capture.ts, file-mode.ts and
// restore-blocker.ts do, as fixtures for tests/fixtures.rs.
// Run from the repository root: bun rust/fs-layer-rs/tests/make-fixtures.ts
//
// Each scenario is a list of calls against a fresh database and a fresh
// folder at HOME (also HARNESSTAP_HOME, so trash files live under it), with
// the clock pinned per call. Files are made by the `__` helpers; restore
// files are recorded with their bytes as base64 and their text view.
import { setSystemTime } from "bun:test";
import { mkdirSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import * as backups from "../../../src/models/apply-removal-backup.ts";
import * as capture from "../../../src/services/snapshot-capture.ts";
import * as fileMode from "../../../src/services/file-mode.ts";
import * as blocker from "../../../src/services/restore-blocker.ts";

const HOME = "/tmp/ht-fs-layer-fixture";
const BASE = Date.parse("2026-01-01T00:00:00.000Z");
type Op = { fn: string; args: unknown[] };

const restoreView = (files: capture.RestoreFile[]) =>
  files.map((file) => {
    const out: Record<string, unknown> = { path: file.path, mode: file.mode ?? null };
    try {
      out.bytes = file.bytes.toString("base64");
      out.content = file.content;
    } catch (error) {
      out.error = error instanceof Error ? error.message : String(error);
    }
    return out;
  });

// bun's chmodSync drops the setuid, setgid and sticky bits (Node keeps them),
// so the helpers set modes with chmod(1).
const chmod = (path: string, mode: number) => void Bun.spawnSync(["chmod", mode.toString(8), path]);

const fns: Record<string, (...args: never[]) => unknown> = {
  capture: ((input: Record<string, unknown>) =>
    capture.captureManagedSnapshotState({
      ...input,
      rootPath: `${HOME}/${input.rootPath as string}`,
      ...(input.createdForApply ? { createdForApply: new Set(input.createdForApply as string[]) } : {}),
    } as never)) as never,
  empty: (() => capture.emptySnapshotState()) as never,
  flatten: ((state: unknown) => capture.flattenSnapshotFiles(state as never)) as never,
  liveRestore: ((state: unknown, snapshotId?: string) =>
    restoreView(capture.flattenLiveRestoreFiles(state as never, snapshotId))) as never,
  asRestore: ((file: unknown) => restoreView([capture.asRestoreFile(file as never)])) as never,
  toBytes: ((file: unknown) => capture.serializedFileToBytes(file as never).toString("base64")) as never,
  absent: ((state: unknown) => capture.snapshotAbsentPaths(state as never)) as never,
  links: ((state: unknown) => capture.snapshotLinks(state as never)) as never,
  permissionBits: ((mode: number) => fileMode.permissionBits(mode)) as never,
  backupFileMode: ((backup: unknown) => fileMode.backupFileMode(backup as never) ?? null) as never,
  restoreFileMode: ((p: string, mode?: number) => {
    fileMode.restoreFileMode(`${HOME}/${p}`, mode);
    return statSync(`${HOME}/${p}`).mode & 0o7777;
  }) as never,
  restoreBlocker: ((root: string, relativePath: string) =>
    blocker.restoreBlocker(root.startsWith("/") ? root : `${HOME}/${root}`, relativePath) ?? null) as never,
  blockedMessage: ((path: string, b: string, kind?: "file" | "link") => blocker.restoreBlockedMessage(path, b, kind)) as never,
  blockedGroupMessage: ((b: string, paths: string[]) => blocker.restoreBlockedGroupMessage(b, paths)) as never,
  backup: ((applyId: string, snapshotId: string | null, relativePath: string, contentB64: string, mode: number) =>
    void backups.recordApplyRemovalBackup({
      apply_id: applyId,
      snapshot_id: snapshotId,
      relative_path: relativePath,
      content: Buffer.from(contentB64, "base64"),
      mode,
    })) as never,
  trashedBackup: ((applyId: string, snapshotId: string | null, relativePath: string, mode: number) =>
    void backups.recordTrashedApplyRemovalBackup({ apply_id: applyId, snapshot_id: snapshotId, relative_path: relativePath, mode })) as never,
  __mkdir: ((p: string) => void mkdirSync(`${HOME}/${p}`, { recursive: true })) as never,
  __writeFile: ((p: string, text: string, mode?: number) => {
    mkdirSync(dirname(`${HOME}/${p}`), { recursive: true });
    writeFileSync(`${HOME}/${p}`, text);
    if (mode !== undefined) chmod(`${HOME}/${p}`, mode);
  }) as never,
  __writeB64: ((p: string, b64: string, mode?: number) => {
    mkdirSync(dirname(`${HOME}/${p}`), { recursive: true });
    writeFileSync(`${HOME}/${p}`, Buffer.from(b64, "base64"));
    if (mode !== undefined) chmod(`${HOME}/${p}`, mode);
  }) as never,
  __symlink: ((target: string, p: string) => {
    mkdirSync(dirname(`${HOME}/${p}`), { recursive: true });
    symlinkSync(target, `${HOME}/${p}`);
  }) as never,
  __mkfifo: ((p: string) => {
    mkdirSync(dirname(`${HOME}/${p}`), { recursive: true });
    Bun.spawnSync(["mkfifo", `${HOME}/${p}`]);
  }) as never,
};

const W = (p: string, text: string, mode?: number): Op => ({ fn: "__writeFile", args: mode === undefined ? [p, text] : [p, text, mode] });
const B = (p: string, b64: string, mode?: number): Op => ({ fn: "__writeB64", args: mode === undefined ? [p, b64] : [p, b64, mode] });
const L = (target: string, p: string): Op => ({ fn: "__symlink", args: [target, p] });
const D = (p: string): Op => ({ fn: "__mkdir", args: [p] });
const C = (input: Record<string, unknown>): Op => ({ fn: "capture", args: [input] });
const LATIN1 = Buffer.from([0x63, 0x61, 0x66, 0xe9, 0x0a]).toString("base64");
const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff, 0xfe]).toString("base64");
const BOM = Buffer.from([0xef, 0xbb, 0xbf, 0x68, 0x69]).toString("base64");
const CESU = Buffer.from([0xed, 0xa0, 0x80, 0x41]).toString("base64");
const TRUNC = Buffer.from([0x41, 0xe2, 0x82]).toString("base64");

const scenarios: Array<{ name: string; ops: Op[] }> = [];

// The live files a capture finds, by kind.
const tree: Op[] = [
  W("r/text.md", "# text\n"),
  W("r/exec.sh", "#!/bin/sh\necho hi\n", 0o755),
  W("r/private.json", "{\"a\":1}\n", 0o600),
  W("r/sticky.txt", "s", 0o1644),
  B("r/latin1.txt", LATIN1),
  B("r/image.png", PNG, 0o640),
  B("r/bom.txt", BOM),
  B("r/cesu.txt", CESU),
  B("r/trunc.txt", TRUNC),
  W("r/empty.txt", ""),
  W("r/crlf.txt", "a\r\nb\r\n"),
  W("r/emoji.md", "naïve 🎉\n"),
  W("r/nested/deep/file.toml", "x = 1\n"),
  W("r/__proto__", "proto\n"),
  W("r/1", "one\n"),
  W("r/0", "zero\n"),
  W("r/target.txt", "target\n"),
  L(`${HOME}/r/target.txt`, "r/link-abs"),
  L("target.txt", "r/link-rel"),
  L("nowhere", "r/link-dangling"),
  D("r/folder"),
  L(`${HOME}/r/folder`, "r/link-folder"),
  { fn: "__mkfifo", args: ["r/fifo"] },
  W("outside.txt", "outside\n"),
];

scenarios.push({
  name: "capture generated",
  ops: [
    ...tree,
    C({
      rootPath: "r",
      generated: [
        {
          platformId: "claude",
          files: [
            { path: "text.md", content: "# generated\n" },
            { path: "exec.sh" },
            { path: "private.json", content: "{}" },
            { path: "latin1.txt" },
            { path: "image.png", content: PNG, encoding: "base64" },
            { path: "bom.txt", content: "aGk=", encoding: "base64" },
            { path: "missing.md", content: "new\n" },
            { path: "missing-nocontent.md" },
            { path: "link-abs", content: "via link" },
            { path: "link-rel" },
            { path: "link-dangling", content: "QUJD", encoding: "base64" },
            { path: "link-folder" },
            { path: "folder", content: "where a folder is" },
            { path: "fifo" },
            { path: "nested/deep/file.toml", content: "x = 2\n", encoding: "utf8" },
            { path: "__proto__", content: "p" },
            { path: "1", content: "1" },
            { path: "0" },
            { path: "../outside.txt" },
            { path: "nested/../text.md" },
            { path: "./sticky.txt" },
          ],
        },
        {
          platformId: "cursor",
          files: [
            { path: "text.md", content: "dup across platforms" },
            { path: "emoji.md" },
            { path: "crlf.txt", content: "a\nb\n" },
          ],
        },
        { platformId: "claude", files: [{ path: "empty.txt" }, { path: "exec.sh", content: "dup in same platform" }] },
        { platformId: "codex", files: [] },
        { platformId: "gemini", files: [{ path: "missing-two.md" }] },
      ],
    }),
  ],
});

scenarios.push({
  name: "capture extra, removal and created",
  ops: [
    ...tree,
    C({
      rootPath: "r",
      plugins: [{ id: "p1", name: "alpha" }],
      resources: [{ id: "r1", type: "skill", name: "s" }],
      generated: [
        { platformId: "claude", files: [{ path: "text.md", content: "gen" }, { path: "created.md", content: "made" }, { path: "created-nocontent.md" }, { path: "emoji.md", content: "on disk but created" }, { path: "image.png", content: "QUJD", encoding: "base64" }, { path: "link-rel" }] },
      ],
      createdForApply: ["created.md", "created-nocontent.md", "emoji.md", "image.png", "link-rel", "created-only.md", "exec.sh", "created-only.md"],
      extraPaths: ["", "text.md", "exec.sh", "image.png", "cesu.txt", "link-rel", "link-folder", "folder", "fifo", "gone.md", "crlf.txt", "crlf.txt", "1", "__proto__"],
      removalBackedPaths: ["", "text.md", "emoji.md", "trunc.txt", "link-dangling", "link-abs", "folder", "fifo", "nope.md", "nested/deep/file.toml", "0", "emoji.md", "created-only.md"],
    }),
    C({ rootPath: "r", generated: [], removalBackedPaths: ["private.json"] }),
    C({ rootPath: "r", generated: [] }),
    C({ rootPath: "missing-root", generated: [{ platformId: "x", files: [{ path: "a.md", content: "a" }, { path: "b.md" }] }], extraPaths: ["c.md"], removalBackedPaths: ["d.md"] }),
    C({ rootPath: "r/nested", generated: [{ platformId: "x", files: [{ path: "deep/file.toml" }, { path: "../text.md" }] }], extraPaths: ["../../outside.txt"] }),
  ],
});

// States as the database holds them, read back for revert.
const legacy = {
  plugins: [],
  resources: [],
  platform_files: {
    claude: { "CLAUDE.md": "# c\n", "2": "two", ".claude/settings.json": "{}" },
    cursor: { "CLAUDE.md": "dup", "AGENTS.md": "a", "10": "ten" },
  },
  harness_files: { codex: { "AGENTS.md": "dup harness", "codex.toml": "x" } },
};
const live = {
  plugins: [],
  resources: [],
  platform_files: { claude: { "a.md": "generated a" } },
  disk_files: { "a.md": "live a", "exec.sh": "#!/bin/sh\n", "5": "five" },
  disk_files_base64: { "img.png": PNG, "bad.bin": "QQ" },
  disk_modes: { "exec.sh": 493, "img.png": 420, "5": 384 },
  absent_paths: ["gone.md", "x/y.md", "gone.md"],
  disk_links: { "link.md": "target.md", "3": "/abs/target" },
};
scenarios.push({
  name: "restore files",
  ops: [
    { fn: "empty", args: [] },
    { fn: "flatten", args: [legacy] },
    { fn: "flatten", args: [live] },
    { fn: "flatten", args: [{ plugins: [], resources: [], platform_files: {} }] },
    { fn: "liveRestore", args: [legacy] },
    { fn: "liveRestore", args: [legacy, "snap1"] },
    { fn: "liveRestore", args: [live] },
    { fn: "liveRestore", args: [live, "snap1"] },
    { fn: "liveRestore", args: [{ ...legacy, disk_files: {} }] },
    { fn: "liveRestore", args: [{ ...legacy, absent_paths: ["only.md"] }] },
    { fn: "liveRestore", args: [{ ...legacy, disk_links: { l: "t" } }] },
    { fn: "liveRestore", args: [{ ...legacy, disk_files_base64: { "b.bin": "AAEC" } }] },
    { fn: "absent", args: [live] },
    { fn: "absent", args: [legacy] },
    { fn: "links", args: [live] },
    { fn: "links", args: [legacy] },
  ],
});

scenarios.push({
  name: "trashed files",
  ops: [
    W("trash/a1/keep.md", "trashed keep\n", 0o640),
    W("trash/a1/old.md", "old mode from trash\n", 0o750),
    W("trash/a1/zero.md", "zero mode trash\n", 0o000),
    W("trash/a2/keep.md", "later trash\n", 0o644),
    { fn: "backup", args: ["a0", "snap1", "inline.md", Buffer.from("inline bytes\n").toString("base64"), 0o100644] },
    { fn: "backup", args: ["a0", "snap1", "binary.bin", PNG, 0o100755] },
    { fn: "trashedBackup", args: ["a1", "snap1", "keep.md", 0o100640] },
    { fn: "trashedBackup", args: ["a2", "snap1", "keep.md", 0o100600] },
    { fn: "trashedBackup", args: ["a1", "snap1", "old.md", 0] },
    { fn: "trashedBackup", args: ["a1", "snap1", "zero.md", 0] },
    { fn: "trashedBackup", args: ["a1", "snap1", "lost.md", 0o100644] },
    { fn: "backup", args: ["a0", "snap1", "link.md", Buffer.from("target.md").toString("base64"), 0o120777] },
    { fn: "backup", args: ["a0", "snap1", "nomode.md", Buffer.from("no mode\n").toString("base64"), 0] },
    { fn: "backup", args: ["a0", "snap1", "a.md", Buffer.from("backup a\n").toString("base64"), 0o100644] },
    { fn: "backup", args: ["a0", "snap2", "other.md", Buffer.from("other snapshot\n").toString("base64"), 0o100644] },
    { fn: "backup", args: ["a0", null, "unlinked.md", Buffer.from("no snapshot\n").toString("base64"), 0o100644] },
    ...[undefined, "snap1", "snap2", "", "missing"].map((id) => ({
      fn: "liveRestore",
      args: [
        {
          plugins: [],
          resources: [],
          platform_files: {},
          disk_files: { "a.md": "live a wins" },
          trashed_files: ["inline.md", "binary.bin", "keep.md", "old.md", "lost.md", "link.md", "nomode.md", "a.md", "other.md", "unlinked.md", "never.md"],
        },
        ...(id === undefined ? [] : [id]),
      ],
    })),
    { fn: "liveRestore", args: [{ plugins: [], resources: [], platform_files: { c: { "inline.md": "gen" } }, trashed_files: ["inline.md"] }, "snap1"] },
    { fn: "liveRestore", args: [{ plugins: [], resources: [], platform_files: { c: { "inline.md": "gen" } }, trashed_files: [] }, "snap1"] },
    ...[
      { mode: 0o100644 },
      { mode: 0o100755 },
      { mode: 0o104755 },
      { mode: 0o120777 },
      { mode: 0o040755 },
      { mode: 0 },
      { mode: 0, apply_id: "a1", relative_path: "old.md" },
      { mode: 0, apply_id: "a1", relative_path: "zero.md" },
      { mode: 0, apply_id: "a1", relative_path: "nowhere.md" },
      { mode: 0o120000, apply_id: "a1", relative_path: "old.md" },
      { mode: 0o170000 },
      { mode: 0o7777 },
      { mode: 0o10000 },
    ].map((b) => ({ fn: "backupFileMode", args: [{ in_trash: true, apply_id: "a9", relative_path: "x.md", ...b }] })),
  ],
});

scenarios.push({
  name: "bytes and modes",
  ops: [
    ...[
      { path: "a", content: "plain é" },
      { path: "a", content: "plain", encoding: "utf8" },
      { path: "b", content: "QUJD", encoding: "base64" },
      { path: "b", content: "QQ==", encoding: "base64" },
      { path: "b", content: "QQ", encoding: "base64" },
      { path: "b", content: "QUI", encoding: "base64" },
      { path: "b", content: "Q", encoding: "base64" },
      { path: "b", content: "", encoding: "base64" },
      { path: "b", content: "QU\nJD\n", encoding: "base64" },
      { path: "b", content: "-_8", encoding: "base64" },
      { path: "b", content: "QQ==QUJD", encoding: "base64" },
      { path: "b", content: "QUJD=QUJD", encoding: "base64" },
      { path: "b", content: "Q!U*J D", encoding: "base64" },
      { path: "b", content: PNG, encoding: "base64" },
    ].flatMap((file) => [
      { fn: "toBytes", args: [file] },
      { fn: "asRestore", args: [file] },
    ]),
    ...[0, 0o644, 0o100644, 0o104755, 0o177777, 0o7777, 0o10000, 493].map((m) => ({ fn: "permissionBits", args: [m] })),
    W("m/file.sh", "x", 0o644),
    { fn: "restoreFileMode", args: ["m/file.sh", 0o755] },
    { fn: "restoreFileMode", args: ["m/file.sh"] },
    { fn: "restoreFileMode", args: ["m/file.sh", 0o100600] },
    { fn: "restoreFileMode", args: ["m/file.sh", 0] },
    { fn: "restoreFileMode", args: ["m/file.sh", 0o644] },
  ],
});

scenarios.push({
  name: "restore blockers",
  ops: [
    W("b/file", "f"),
    D("b/dir/sub"),
    W("b/dir/sub/leaf.md", "l"),
    L(`${HOME}/b/dir`, "b/dirlink"),
    L(`${HOME}/b/file`, "b/filelink"),
    L("nowhere", "b/dangling"),
    D("outer"),
    ...[
      ["b", "free.md"],
      ["b", "new/deep/free.md"],
      ["b", "file"],
      ["b", "file/child.md"],
      ["b", "file/a/b.md"],
      ["b", "dir"],
      ["b", "dir/sub"],
      ["b", "dir/sub/leaf.md"],
      ["b", "dir/sub/new.md"],
      ["b", "dir/sub/leaf.md/x"],
      ["b", "dirlink/sub/new.md"],
      ["b", "dirlink"],
      ["b", "filelink/x.md"],
      ["b", "filelink"],
      ["b", "dangling/x.md"],
      ["b", "dangling"],
      ["b", "../outer"],
      ["b", "../b/file/x"],
      ["b", "./dir/../file/y"],
      ["b", ""],
      ["b/", "dir/sub/"],
      ["missing", "a/b.md"],
      ["b/file", "x.md"],
      ["/", "tmp"],
    ].map(([root, p]) => ({ fn: "restoreBlocker", args: [root, p] })),
    { fn: "blockedMessage", args: ["a.md", "a.md"] },
    { fn: "blockedMessage", args: ["a/b.md", "a"] },
    { fn: "blockedMessage", args: ["a/b.md", "a", "link"] },
    { fn: "blockedMessage", args: ["a.md", "a.md", "link"] },
    { fn: "blockedMessage", args: ["a.md", "a.md", "file"] },
    { fn: "blockedGroupMessage", args: ["x", ["x/a", "x/b"]] },
    { fn: "blockedGroupMessage", args: ["x", []] },
  ],
});

function plain(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

process.env.HARNESSTAP_HOME = HOME;
process.env.HOME = HOME;
const out: unknown[] = [];
for (const { name, ops } of scenarios) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  initializeSchema(getDb());
  const calls: unknown[] = [];
  for (const [i, op] of ops.entries()) {
    setSystemTime(new Date(BASE + i * 1000));
    try {
      const result = await fns[op.fn]!(...(op.args as never[]));
      calls.push({ ...op, result: plain(result) });
    } catch (error) {
      calls.push({ ...op, error: error instanceof Error ? error.message : String(error) });
    }
  }
  out.push({ name, calls });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync("rust/fs-layer-rs/tests/fixtures/fs-layer.json", JSON.stringify({ home: HOME, scenarios: out }, null, 1) + "\n");
console.log(`${out.length} scenarios, ${(out as Array<{ calls: unknown[] }>).reduce((n, s) => n + s.calls.length, 0)} calls`);
