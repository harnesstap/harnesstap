// Records src/utils/zip-archive.ts (writeZipArchive, readZipArchive) for
// tests/zip_fixtures.rs. Run from the repo root under Node (the CLI's runtime):
//   TZ=UTC node --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-rs/tests/make-zip-fixtures.mjs
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { deflateRawSync } from "node:zlib";
import { readZipArchive, writeZipArchive } from "../../../src/utils/zip-archive.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

let seed = 0x21b5a7;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const b64 = (b) => Buffer.from(b).toString("base64");
const digest = (b) => (b.length > 64 ? { sha256: createHash("sha256").update(b).digest("hex") } : { data: b64(b) });
const err = (e) => ({ name: e.name, message: String(e.message), code: e.code ?? null });

const segments = [
  "plugin.json", "README.md", "readme.md", "skills", "Skills", "a", "A", "b", "B", "_x", "-y", "z", "10", "9", "2",
  "é", "e", "E", "ß", "ss", "日本", "ä", "a b", "a.b", ".hidden", "..x", "x..", "...", "~tilde", "#h", "+p", "ǅ", "Å", "Å",
  "agents", "commands", "hooks.json", "mcp.json", ".mcp.json", "SKILL.md", "skill.md", "file-1", "file_1", "file1",
];
const oddPaths = [
  "", ".", "./", "./.", "././", "./././", "/", "//", "..", "../a", "a/..", "a/../b", "a/./b", "./a", "././a", ".\\a",
  "a\\b", "a\\..\\b", "\\a", "/abs", "/abs/x", "a/", "a//", "a//b", "a///b/", "C:\\x", "C:/x", "a/.", ".a/..b", "a/...",
  "a/ /b", " ", " a", "a ", "..\\x", "x/..\\y", "\u0000", "a\u0000b",
];
function randomPath() {
  if (rand() < 0.12) return pick(oddPaths);
  const n = 1 + int(4);
  const parts = [];
  for (let i = 0; i < n; i++) parts.push(pick(segments));
  let p = parts.join(rand() < 0.08 ? "\\" : "/");
  if (rand() < 0.05) p = `./${p}`;
  if (rand() < 0.05) p = `${p}/`;
  return p;
}
const words = ["name", "version", "\"plugin\"", "{", "}", ":", ",", "\n", "  ", "skills", "mcp", "servers", "description", "1.0.0", "é", "日本語"];
function randomData() {
  const k = int(7);
  if (k === 0) return Buffer.alloc(0);
  if (k === 1) { const n = int(64); const b = Buffer.alloc(n); for (let i = 0; i < n; i++) b[i] = int(256); return b; }
  if (k === 2) { let s = ""; const n = int(4000); while (s.length < n) s += pick(words); return Buffer.from(s); }
  if (k === 3) return Buffer.alloc(int(3000), int(256));
  if (k === 4) { const n = int(3000); const b = Buffer.alloc(n); for (let i = 0; i < n; i++) b[i] = int(256); return b; }
  if (k === 5) { let s = ""; const n = rand() < 0.15 ? 40000 + int(30000) : 2000 + int(6000); while (s.length < n) s += pick(words); return Buffer.from(s); }
  return Buffer.from(JSON.stringify({ name: pick(segments), version: `${int(5)}.${int(9)}.${int(9)}` }, null, 2));
}

const writes = [];
const archives = [];
function recordWrite(files) {
  let out;
  try {
    const bytes = writeZipArchive(files);
    out = { ok: b64(bytes) };
    archives.push({ bytes, write: writes.length });
  } catch (e) {
    out = { err: err(e) };
  }
  writes.push({ files: files.map((f) => ({ path: f.path, data: b64(f.data) })), out });
}

recordWrite([]);
recordWrite([{ path: "plugin.json", data: Buffer.from("{}") }]);
recordWrite([{ path: "root/plugin.json", data: Buffer.from("{}") }, { path: "root/a.md", data: Buffer.from("a") }]);
recordWrite([{ path: "root/plugin.json", data: Buffer.from("{}") }, { path: "other/a.md", data: Buffer.from("a") }]);
recordWrite([{ path: "root/a.md", data: Buffer.from("a") }, { path: "root/b.md", data: Buffer.from("b") }]);
recordWrite([{ path: "root/plugin.json", data: Buffer.from("{}") }]);
recordWrite([{ path: "plugin.json/x", data: Buffer.from("x") }, { path: "plugin.json/plugin.json", data: Buffer.from("y") }]);
for (const p of oddPaths) recordWrite([{ path: p, data: Buffer.from("x") }, { path: "plugin.json", data: Buffer.from("{}") }]);
recordWrite([{ path: "x".repeat(65535), data: Buffer.from("x") }]);
recordWrite([{ path: "x".repeat(65536), data: Buffer.from("x") }]);
recordWrite([{ path: "é".repeat(32768), data: Buffer.from("x") }]);
// Member counts at the end record's 16-bit limit, written as f0, f1, ... with no content.
const many = [];
for (const count of [65535, 65536]) {
  const files = Array.from({ length: count }, (_, i) => ({ path: `f${i}`, data: Buffer.alloc(0) }));
  try {
    many.push({ count, out: { sha256: createHash("sha256").update(writeZipArchive(files)).digest("hex") } });
  } catch (e) {
    many.push({ count, out: { err: err(e) } });
  }
}
recordWrite([{ path: "a", data: Buffer.from("1") }, { path: "a", data: Buffer.from("2") }, { path: "./a", data: Buffer.from("3") }]);
for (let i = 0; i < 700; i++) {
  const n = int(9);
  const files = [];
  for (let j = 0; j < n; j++) files.push({ path: randomPath(), data: randomData() });
  if (rand() < 0.3) {
    const root = pick(["pkg", "my-plugin", "a", "Skills", "é"]);
    const inner = [{ path: `${root}/plugin.json`, data: Buffer.from("{}") }];
    for (let j = 0; j < int(5); j++) inner.push({ path: `${root}/${randomPath()}`, data: randomData() });
    recordWrite(inner);
  } else {
    recordWrite(files);
  }
}

// Hand-built archives with every header field under control.
function u16(n) { const b = Buffer.alloc(2); b.writeUInt16LE(n & 0xffff); return b; }
function u32(n) { const b = Buffer.alloc(4); b.writeUInt32LE(n >>> 0); return b; }
function build(entries, opts = {}) {
  const locals = [];
  const centrals = [];
  let offset = (opts.prefix ?? Buffer.alloc(0)).length;
  for (const e of entries) {
    const name = Buffer.isBuffer(e.name) ? e.name : Buffer.from(e.name, "utf8");
    const raw = e.data ?? Buffer.alloc(0);
    const method = e.method ?? 8;
    const payload = e.payload ?? (method === 8 ? deflateRawSync(raw) : raw);
    const crc = 0;
    const lextra = e.localExtra ?? Buffer.alloc(0);
    const local = Buffer.concat([
      u32(e.localSig ?? 0x04034b50), u16(20), u16(e.flags ?? 0), u16(method), u16(0), u16(0), u32(crc),
      u32(payload.length), u32(raw.length), u16(name.length), u16(lextra.length), name, lextra,
    ]);
    const cextra = e.extra ?? Buffer.alloc(0);
    const comment = e.comment ?? Buffer.alloc(0);
    const central = Buffer.concat([
      u32(e.centralSig ?? 0x02014b50), u16(e.madeBy ?? ((3 << 8) | 20)), u16(20), u16(e.flags ?? 0), u16(method), u16(0), u16(0), u32(crc),
      u32(e.compressedSize ?? payload.length), u32(e.uncompressedSize ?? raw.length), u16(name.length), u16(cextra.length),
      u16(comment.length), u16(0), u16(0), u32(e.external ?? ((0o100644 << 16) >>> 0)), u32(e.localOffset ?? offset),
      name, cextra, comment,
    ]);
    locals.push(local, payload);
    centrals.push(central);
    offset += local.length + payload.length;
  }
  const cd = Buffer.concat(centrals);
  const comment = opts.comment ?? Buffer.alloc(0);
  const eocd = Buffer.concat([
    u32(0x06054b50), u16(0), u16(0), u16(opts.count ?? entries.length), u16(opts.count ?? entries.length),
    u32(opts.cdSize ?? cd.length), u32(opts.cdOffset ?? offset), u16(comment.length), comment,
  ]);
  return Buffer.concat([opts.prefix ?? Buffer.alloc(0), ...locals, cd, eocd, opts.suffix ?? Buffer.alloc(0)]);
}
const reads = [];
function recordRead(bytes, write) {
  let out;
  try {
    out = { ok: readZipArchive(bytes).map((f) => ({ path: f.path, ...digest(f.data) })) };
  } catch (e) {
    out = { err: err(e) };
  }
  reads.push({ ...(write === undefined ? { archive: b64(bytes) } : { write }), out });
}

const t = (s) => Buffer.from(s);
const hand = [
  build([]),
  build([{ name: "a.txt", data: t("hello") }]),
  build([{ name: "a.txt", data: t("hello"), method: 0 }]),
  build([{ name: "a.txt", data: t("hello"), method: 12 }]),
  build([{ name: "a.txt", data: t("hello"), method: 14 }]),
  build([{ name: "dir/", method: 0 }, { name: "dir/a", data: t("x") }]),
  build([{ name: "dir\\", method: 0 }, { name: "dir\\a", data: t("x") }]),
  build([{ name: "link", data: t("target"), method: 0, external: (0o120777 << 16) >>> 0 }]),
  build([{ name: "link", data: t("target"), method: 0, external: (0o120777 << 16) >>> 0, madeBy: 20 }]),
  build([{ name: "link", data: t("target"), method: 0, external: (0o120777 << 16) >>> 0, madeBy: (19 << 8) | 20 }]),
  build([{ name: "../evil", data: t("x") }]),
  build([{ name: "/etc/passwd", data: t("x") }]),
  build([{ name: "a/../../b", data: t("x") }]),
  build([{ name: "..\\evil", data: t("x") }]),
  build([{ name: "./plugin.json", data: t("{}") }]),
  build([{ name: "././", data: t("x") }]),
  build([{ name: "./././", data: t("x") }]),
  build([{ name: "./.", data: t("x") }]),
  build([{ name: ".", data: t("x") }]),
  build([{ name: "", data: t("x") }]),
  build([{ name: "a", data: t("x"), uncompressedSize: 2 }]),
  build([{ name: "a", data: t("xyz"), method: 0, uncompressedSize: 2 }]),
  build([{ name: "a", data: t("xyz"), method: 0, compressedSize: 2, uncompressedSize: 2 }]),
  build([{ name: "a", data: t("hello"), payload: Buffer.from([0xff, 0xff, 0xff]) }]),
  build([{ name: "a", data: t("hello"), payload: Buffer.alloc(0) }]),
  build([{ name: "a", data: t("hello"), payload: Buffer.from([0x07]) }]),
  build([{ name: "a", data: t("hello"), payload: Buffer.concat([deflateRawSync(t("hello")), t("trailing")]) }]),
  build([{ name: "a", data: t("hello"), payload: deflateRawSync(t("hello")).subarray(0, 3) }]),
  build([{ name: "a", data: Buffer.alloc(0), payload: Buffer.from([3, 0]) }]),
  build([{ name: "a", data: t("hi"), extra: t("EXTRA"), comment: t("comment") }]),
  build([{ name: "a", data: t("hi"), localExtra: t("LOCALXTRA") }]),
  build([{ name: "a", data: t("hi"), flags: 8 }]),
  build([{ name: "a", data: t("hi") }], { comment: t("archive comment") }),
  build([{ name: "a", data: t("hi") }], { prefix: t("#!/bin/sh\nexit 0\n") }),
  build([{ name: "a", data: t("hi") }], { suffix: t("junk") }),
  build([{ name: "a", data: t("hi") }], { count: 2 }),
  build([{ name: "a", data: t("hi") }, { name: "b", data: t("ho") }], { count: 1 }),
  build([{ name: "a", data: t("hi") }], { count: 0 }),
  build([{ name: "a", data: t("hi") }], { cdSize: 1000 }),
  build([{ name: "a", data: t("hi") }], { cdOffset: 0xffffffff }),
  build([{ name: "a", data: t("hi"), localOffset: 0xffffff00 }]),
  build([{ name: "a", data: t("hi"), localOffset: 5 }]),
  build([{ name: "a", data: t("hi"), localSig: 0x12345678 }]),
  build([{ name: "a", data: t("hi"), centralSig: 0x12345678 }]),
  build([{ name: Buffer.from([0x61, 0xff, 0xfe, 0x62]), data: t("x") }]),
  build([{ name: Buffer.from([0xe6, 0x97, 0xa5, 0xe6]), data: t("x") }]),
  build([{ name: Buffer.from([0xed, 0xa0, 0x80]), data: t("x") }]),
  build([{ name: "p/plugin.json", data: t("{}") }, { name: "p/a", data: t("a") }]),
  build([{ name: "p/", method: 0 }, { name: "p/plugin.json", data: t("{}") }, { name: "p/a", data: t("a") }]),
  build([{ name: "p/plugin.json", data: t("{}") }, { name: "q/a", data: t("a") }]),
  build([{ name: "p/a", data: t("a") }, { name: "p/b", data: t("b") }]),
  build([{ name: "plugin.json", data: t("{}") }]),
  build([{ name: "p\\plugin.json", data: t("{}") }, { name: "p\\a", data: t("a") }]),
  build([{ name: "./p/plugin.json", data: t("{}") }, { name: "./p/a", data: t("a") }]),
  build([{ name: "a", data: t("1") }, { name: "a", data: t("2") }]),
  Buffer.alloc(0), Buffer.alloc(21), Buffer.alloc(22), Buffer.alloc(23), u32(0x06054b50), Buffer.concat([u32(0x06054b50), Buffer.alloc(18)]),
  Buffer.concat([Buffer.alloc(3), u32(0x06054b50), Buffer.alloc(18)]),
  Buffer.concat([u32(0x06054b50), Buffer.alloc(18), Buffer.alloc(0x10010)]),
  Buffer.concat([u32(0x06054b50), Buffer.alloc(18), Buffer.alloc(0xffff)]),
  Buffer.concat([u32(0x06054b50), Buffer.alloc(18), Buffer.alloc(0xffff - 1)]),
];
// Reads that end exactly at the end of the buffer: a local header after the end
// record, a central entry after it, and a central directory that runs to the end.
const localAt = (offset) => Buffer.concat([u32(0x04034b50), u16(20), u16(0), u16(0), u16(0), u16(0), u32(0), u32(0), u32(0), u16(0), u16(0)]);
const centralFor = (name, offset) => Buffer.concat([
  u32(0x02014b50), u16((3 << 8) | 20), u16(20), u16(0), u16(0), u16(0), u16(0), u32(0), u32(0), u32(0),
  u16(name.length), u16(0), u16(0), u16(0), u16(0), u32((0o100644 << 16) >>> 0), u32(offset), name,
]);
const eocdFor = (count, size, offset) => Buffer.concat([u32(0x06054b50), u16(0), u16(0), u16(count), u16(count), u32(size), u32(offset), u16(0)]);
{
  const central = centralFor(t("a"), 47 + 22);
  hand.push(Buffer.concat([central, eocdFor(1, central.length, 0), localAt()]));
  const local = Buffer.concat([localAt(), t("")]);
  hand.push(Buffer.concat([local, eocdFor(1, 46, local.length + 22), centralFor(t(""), 0)]));
  const plain = build([{ name: "a", data: t("hi") }]);
  const eocd = plain.length - 22;
  plain.writeUInt32LE(plain.length - plain.readUInt32LE(eocd + 16), eocd + 12);
  hand.push(plain);
}
for (const h of hand) recordRead(h);

// Archives from Python's zipfile (stored, deflated, directories, comments, extras).
const tmp = mkdtempSync(join(tmpdir(), "zipfx-"));
const py = `
import zipfile, sys, os, stat
out = sys.argv[1]
def mk(name, fn, method=zipfile.ZIP_DEFLATED, comment=b""):
    with zipfile.ZipFile(os.path.join(out, name), "w", method) as z:
        fn(z)
        z.comment = comment
def a(z):
    z.writestr("plugin.json", '{"name":"p"}')
    z.writestr("skills/x/SKILL.md", "# x\\n" * 50)
mk("a.zip", a)
mk("stored.zip", a, zipfile.ZIP_STORED)
def d(z):
    z.writestr("pkg/", "")
    z.writestr("pkg/plugin.json", "{}")
    z.writestr("pkg/README.md", "hi")
mk("dir.zip", d, comment=b"made by python")
def l(z):
    i = zipfile.ZipInfo("link"); i.create_system = 3; i.external_attr = (stat.S_IFLNK | 0o777) << 16
    z.writestr(i, "target")
mk("link.zip", l)
def w(z):
    i = zipfile.ZipInfo("win.txt"); i.create_system = 0; i.external_attr = 0x20
    z.writestr(i, "dos")
    i = zipfile.ZipInfo("lvl9.txt"); i.compress_type = zipfile.ZIP_DEFLATED
    z.writestr(i, "a" * 5000, compresslevel=9)
    i = zipfile.ZipInfo("lvl1.txt"); i.compress_type = zipfile.ZIP_DEFLATED
    z.writestr(i, "abc" * 5000, compresslevel=1)
mk("mixed.zip", w)
def u(z):
    z.writestr("\u00e9t\u00e9/\u65e5\u672c.txt", "unicode")
    z.writestr("empty.txt", "")
mk("unicode.zip", u)
def b(z):
    z.writestr("bz.txt", "b" * 100, compress_type=zipfile.ZIP_BZIP2)
mk("bzip2.zip", b)
def x(z):
    z.writestr("lz.txt", "c" * 100, compress_type=zipfile.ZIP_LZMA)
mk("lzma.zip", x)
`;
execFileSync("python3", ["-c", py, tmp]);
for (const f of readdirSync(tmp).sort()) recordRead(readFileSync(join(tmp, f)));
rmSync(tmp, { recursive: true, force: true });

// Every archive the writer made, then seeded mutations of every kind of archive.
for (const a of archives) recordRead(a.bytes, a.write);
const bases = [...hand.filter((h) => h.length >= 22), ...archives.map((a) => a.bytes).filter((a) => a.length < 6000)];
function mutate(src) {
  const b = Buffer.from(src);
  const k = int(6);
  if (k === 0 && b.length > 0) { const n = 1 + int(4); for (let i = 0; i < n; i++) b[int(b.length)] = int(256); return b; }
  if (k === 1) return b.subarray(0, int(b.length + 1));
  if (k === 2 && b.length >= 4) {
    const at = int(b.length - 3);
    const v = pick([0, 1, 0xffff, 0xffffffff, 0x7fffffff, 0x80000000, int(0x100000000), b.length, b.length - 1, int(b.length + 50)]);
    rand() < 0.5 ? b.writeUInt16LE(v & 0xffff, Math.min(at, b.length - 2)) : b.writeUInt32LE(v >>> 0, at);
    return b;
  }
  if (k === 3) {
    // Rewrite one EOCD or central directory field.
    const eocd = b.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
    const cen = b.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
    const base = rand() < 0.5 && cen >= 0 ? cen : eocd;
    if (base < 0) return b;
    const off = base + pick(base === cen ? [4, 6, 8, 10, 20, 24, 28, 30, 32, 38, 40, 42, 44] : [8, 10, 12, 16, 20]);
    const v = pick([0, 1, 2, 3, 8, 9, 12, 0x31, 0xffff, 0x7fff, 0x8000, 0x0314, 0x0014, int(0x10000)]);
    if (off + 2 <= b.length) b.writeUInt16LE(v, off);
    return b;
  }
  if (k === 4) return Buffer.concat([b, Buffer.from([int(256), int(256)])]);
  return Buffer.concat([Buffer.alloc(int(40), int(256)), b]);
}
for (let i = 0; i < 2500; i++) recordRead(mutate(pick(bases)));

writeFileSync(
  new URL("./fixtures/zip.json", import.meta.url),
  `${JSON.stringify({ writes, many, reads })}\n`,
);
console.log(`writes ${writes.length} (${writes.filter((w) => w.out.err).length} errors), reads ${reads.length} (${reads.filter((r) => r.out.err).length} errors)`);
