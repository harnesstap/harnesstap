// Records src/services/apm-bundle.ts and agent-plugins/envelope.ts for
// tests/bundle_fixtures.rs. Run from the repo root under Node:
//   TZ=UTC node --no-warnings --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-bundle-rs/tests/make-bundle-fixtures.mjs
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { parseApEnvelope } from "../../../src/services/agent-plugins/envelope.ts";
import { packageFileFromBytes } from "../../../src/services/agent-plugins/files.ts";
import { isPluginPackageDirectory, loadVerifiedPackageFiles, looksLikeFilesystemPath, verifyPackedBundleBytes } from "../../../src/services/apm-bundle.ts";
import { writeZipArchive } from "../../../src/utils/zip-archive.ts";
import { parse as parseYaml } from "yaml";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

let seed = 0x5bd1e995;
const rand = () => {
  seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0;
  return seed / 0x100000000;
};
const int = (n) => Math.floor(rand() * n);
const pick = (xs) => xs[int(xs.length)];
const sha = (b) => createHash("sha256").update(b).digest("hex");
const err = (e) => ({ name: e.name, message: String(e.message).toWellFormed() });
const PROTO = ["constructor", "__defineGetter__", "__defineSetter__", "hasOwnProperty", "__lookupGetter__",
  "__lookupSetter__", "isPrototypeOf", "propertyIsEnumerable", "toString", "valueOf", "__proto__", "toLocaleString"];
const SCHEMA = "urn:harnesstap:ap-package:v1";
const entries = (files) => Object.entries(files).map(([p, e]) => [p.toWellFormed(), e.encoding, e.content.toWellFormed()]);

// ---------------------------------------------------------------- envelopes
const paths = ["plugin.json", "skills/a/SKILL.md", "a/b/c.txt", "10", "2", "0", "01", "-1", "4294967294", "4294967295",
  "..", "a/../b", "skills/../escape/SKILL.md", "../x", "/abs", "./x", "x/./y", "", ".", "a//b", "a/", "__proto__",
  "constructor", "toString", "valueOf", "é.md", "😀/x", "\uD800", "a\\b", "a\\..\\b", "C:/x", "~/x", "a/..b", "..a", "apm.lock.yaml"];
const values = [
  () => ({ encoding: "utf8", content: pick(["", "hi", "x\ny", "é😀", "\u0000"]) }),
  () => ({ encoding: "base64", content: pick(["", "aGk=", "aGk", "😀aGk", "乡乇乫", "!!", "YQ==YQ"]) }),
  () => ({ encoding: pick(["UTF8", "binary", "", null, 1, 1e400, -0, true, [], ["utf8"], [1, [2, null]], {}]), content: "x" }),
  () => ({ content: "x" }),
  () => ({ encoding: "utf8" }),
  () => ({ encoding: "utf8", content: pick([1, null, [], {}, true]) }),
  () => pick([null, 1, "s", [], [1], true]),
  () => ({ encoding: "utf8", content: "x", extra: 1 }),
];
const schemaValues = [SCHEMA, SCHEMA, SCHEMA, SCHEMA, undefined, null, 1, 1e400, -1e400, -0, 0.1, 1.5e300, 5e-324, 1e21, true,
  [1, [2, null], "x"], [], [null], {}, { a: 1 }, "urn:harnesstap:ap-package:v2", SCHEMA.toUpperCase(), ""];
const numberText = (v) => (Object.is(v, -0) ? "-0" : v === Infinity ? "1e400" : v === -Infinity ? "-1e400" : JSON.stringify(v));
const jsonText = (v) => {
  if (typeof v === "number") return numberText(v);
  if (Array.isArray(v)) return "[" + v.map(jsonText).join(",") + "]";
  if (v && typeof v === "object") return "{" + Object.entries(v).map(([k, x]) => JSON.stringify(k) + ":" + jsonText(x)).join(",") + "}";
  return JSON.stringify(v);
};
const envelopeText = (schema, filesText, extra = "") => {
  const parts = [];
  if (schema !== undefined) parts.push(`"schema":${jsonText(schema)}`);
  if (filesText !== undefined) parts.push(`"files":${filesText}`);
  return "{" + extra + parts.join(",") + "}";
};
const filesText = (list) => "{" + list.map(([p, v]) => JSON.stringify(p) + ":" + jsonText(v)).join(",") + "}";

const envelopeTexts = [
  "", "x", "[]", "null", "1", "\"s\"", "{", "\ufeff{}", "{}", `{"schema":"${SCHEMA}"}`, `{"schema":"${SCHEMA}","files":null}`,
  `{"schema":"${SCHEMA}","files":[]}`, `{"schema":"${SCHEMA}","files":"x"}`, `{"schema":"${SCHEMA}","files":{}}`,
  `{"files":{},"schema":"${SCHEMA}"}`, `{"schema":"x","schema":"${SCHEMA}","files":{}}`, `{"schema":"${SCHEMA}","schema":1,"files":{}}`,
  `{"__proto__":{"schema":"${SCHEMA}"},"files":{}}`, `{"schema":"${SCHEMA}","files":{"a":{"encoding":"utf8","content":"1"},"a":{"encoding":"base64","content":"aGk="}}}`,
  `{"schema":"${SCHEMA}","files":{"\\uD800":{"encoding":"utf8","content":"\\uDC00"},"\\uDBFF":{"encoding":"utf8","content":"y"}}}`,
  `{"schema":"${SCHEMA}","files":{"a":{"encoding":"utf8","content":"x","__proto__":{"encoding":"base64"}}}}`,
];
for (const s of schemaValues) envelopeTexts.push(envelopeText(s, "{}"));
for (let i = 0; i < 2500; i++) {
  const list = Array.from({ length: int(5) }, () => [pick(paths), rand() < 0.75 ? values[int(2)]() : pick(values)()]);
  const doc = envelopeText(rand() < 0.9 ? SCHEMA : pick(schemaValues), rand() < 0.95 ? filesText(list) : pick(["null", "[]", "1", "\"\""]));
  envelopeTexts.push(rand() < 0.05 ? doc.slice(0, int(doc.length)) : doc);
}

const envelopeHeld = (text) => {
  // The port holds where the original reaches a `__proto__` entry that passes its checks.
  let doc;
  try { doc = JSON.parse(text); } catch { return false; }
  if (!doc || typeof doc !== "object" || Array.isArray(doc) || doc.schema !== SCHEMA) return false;
  if (!doc.files || typeof doc.files !== "object" || Array.isArray(doc.files)) return false;
  const keys = Object.keys(doc.files);
  const at = keys.indexOf("__proto__");
  if (at < 0) return false;
  const prefix = Object.fromEntries(keys.slice(0, at + 1).map((k) => [k, doc.files[k]]));
  try { parseApEnvelope(JSON.stringify({ schema: SCHEMA, files: prefix }), "LBL"); return true; } catch { return false; }
};

const envelopes = [];
// Envelopes come from files decoded as UTF-8, so the text is always well formed.
for (const text of new Set(envelopeTexts.filter((t) => t.isWellFormed()))) {
  const held = envelopeHeld(text);
  try { envelopes.push({ text, held, files: entries(parseApEnvelope(text, "LBL")) }); }
  catch (e) { envelopes.push({ text, held, error: err(e) }); }
}

// ---------------------------------------------------------------- packageFileFromBytes
const byteCases = [[], [0], [0x61, 0], [0xef, 0xbb, 0xbf, 0x61], [0xef, 0xbf, 0xbd], [0xed, 0xa0, 0x80], [0xc0, 0xaf], [0xe2, 0x82],
  [0xf0, 0x9f, 0x98, 0x80], [0xf4, 0x90, 0x80, 0x80], [0xff], [0x80], [0x7f], [0x0a, 0x0d, 0x09]];
const chunks = [[0x61], [0x0a], [0x00], [0xc3, 0xa9], [0xf0, 0x9f, 0x98, 0x80], [0xef, 0xbf, 0xbd], [0xc3], [0x80], [0xed, 0xa0, 0x80], [0xe0, 0x80, 0x80], [0xf8]];
for (let i = 0; i < 2000; i++) byteCases.push(Array.from({ length: int(12) }, () => pick(chunks)).flat());
const packaged = [];
for (const bytes of new Set(byteCases.map((b) => Buffer.from(b).toString("hex")))) {
  const f = packageFileFromBytes(Buffer.from(bytes, "hex"));
  packaged.push([bytes, f.encoding, f.content]);
}

// ---------------------------------------------------------------- verifyPackedBundleBytes
const bundlePaths = ["plugin.json", "skills/a/SKILL.md", "a/b.txt", "10", "2", "é", "😀", "\uE000", "Z", "constructor", "toString", "__proto__",
  "../x", "a/../b", "/abs", "a/..b"];
const lockFor = (listed, style) => {
  const line = ([p, h]) => `    ${JSON.stringify(p)}: ${h}`;
  switch (style) {
    case 0: return "lockfile_version: 1\npack:\n  bundle_files:\n" + listed.map(line).join("\n") + "\n";
    case 1: return "pack:\n  bundle_files: {}\n";
    case 2: return "pack: 1\n";
    case 3: return "- 1\n";
    case 4: return "other: 1\n";
    case 5: return "pack:\n  bundle_files: [a]\n";
    case 6: return "pack: [\n";
    case 7: return "a: 1\na: 2\n";
    default: return "";
  }
};
const verifyCases = [];
for (let i = 0; i < 3000; i++) {
  const present = Array.from({ length: int(5) }, () => [rand() < 0.85 ? pick(bundlePaths.slice(0, 9)) : pick(bundlePaths), Buffer.from(pick(["", "a", "hello", "é", "\u0000x"]))]);
  const listed = [];
  for (const [p, b] of present) {
    if (rand() < 0.85) {
      const h = sha(b);
      listed.push([p, pick([h, h, h, `sha256:${h}`, `SHA256:${h.toUpperCase()}`, h.toUpperCase(), `"${h}"`, "''", "deadbeef", "null", "~", "1", "1e400", ".inf", "-.inf", ".nan", "true", "[a, b]", "[]", "{}", "sha256:"])]);
    }
  }
  if (rand() < 0.2) listed.push([pick(bundlePaths), pick([sha(Buffer.from("a")), "''", "x"])]);
  const style = rand() < 0.85 ? 0 : int(9);
  const files = {};
  const order = [];
  for (const [p, b] of present) { files[p] = b; order.push([p, b.toString("hex")]); }
  if (style !== 8 || rand() < 0.5) {
    const lock = Buffer.from(lockFor(listed, style));
    files["apm.lock.yaml"] = lock;
    order.push(["apm.lock.yaml", lock.toString("hex")]);
  }
  verifyCases.push({ order, files });
}
const isRecord = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
const verifyHeld = (order) => {
  // The port's holds, by the rule in src/lib.rs: a hash yaml-rs reads as null (it reads
  // .inf, .nan and overflowing numbers as null too), and
  // Object.prototype names among the listed or present paths.
  const lock = order.findLast(([p]) => p === "apm.lock.yaml");
  if (!lock) return false;
  const text = Buffer.from(lock[1], "hex").toString("utf8");
  let parsed;
  try { parsed = parseYaml(text); } catch { return false; }
  const pack = isRecord(parsed) ? parsed.pack : undefined;
  if (!isRecord(pack) || !isRecord(pack.bundle_files)) return false;
  const listed = Object.entries(pack.bundle_files);
  if (listed.some(([, h]) => h === null || (typeof h === "number" && !Number.isFinite(h)))) return true;
  return [...listed.map(([p]) => p), ...order.map(([p]) => p)].some((p) => PROTO.includes(p));
};
const verified = [];
for (const { order, files } of verifyCases) {
  let result;
  try { verifyPackedBundleBytes(files); result = { ok: true }; } catch (e) { result = { error: err(e) }; }
  verified.push({ files: order, held: verifyHeld(order), ...result });
}

// ---------------------------------------------------------------- loadVerifiedPackageFiles
const root = mkdtempSync(join(tmpdir(), "apm-bundle-fx-"));
const tree = [];
const put = (path, bytes) => { mkdirSync(join(root, path, ".."), { recursive: true }); writeFileSync(join(root, path), bytes); tree.push({ path, kind: "file", data: Buffer.from(bytes).toString("hex") }); };
const dir = (path) => { mkdirSync(join(root, path), { recursive: true }); tree.push({ path, kind: "dir" }); };
const link = (path, target) => { mkdirSync(join(root, path, ".."), { recursive: true }); symlinkSync(target, join(root, path)); tree.push({ path, kind: "symlink", target }); };
const lockText = (map) => "pack:\n  bundle_files:\n" + Object.entries(map).map(([p, b]) => `    ${JSON.stringify(p)}: ${sha(Buffer.from(b))}`).join("\n") + "\n";
const env = (files) => JSON.stringify({ schema: SCHEMA, files }, null, 2);

const loadPaths = [];
const add = (p) => loadPaths.push(p);
put("ok.ap.json", env({ "plugin.json": { encoding: "utf8", content: "{}" }, "10": { encoding: "utf8", content: "a" }, "2": { encoding: "base64", content: "aGk=" } })); add("ok.ap.json");
put("UP.AP.JSON", env({ "b": { encoding: "utf8", content: "b" }, "a": { encoding: "utf8", content: "a" } })); add("UP.AP.JSON");
put("bom.ap.json", "\ufeff" + env({})); add("bom.ap.json");
put("bad.ap.json", Buffer.from([0x7b, 0xff, 0x7d])); add("bad.ap.json");
put("notjson.ap.json", "{\n  \"schema\": 1,\n"); add("notjson.ap.json");
put("proto.ap.json", `{"schema":"${SCHEMA}","files":{"__proto__":{"encoding":"utf8","content":"x"}}}`); add("proto.ap.json");
{
  const files = { "plugin.json": "{}", "skills/a/SKILL.md": "# a" };
  const lock = lockText(files);
  put("locked.ap.json", env({ ...Object.fromEntries(Object.entries(files).map(([p, c]) => [p, { encoding: "utf8", content: c }])), "apm.lock.yaml": { encoding: "utf8", content: lock } })); add("locked.ap.json");
  put("tampered.ap.json", env({ "plugin.json": { encoding: "utf8", content: "{ }" }, "skills/a/SKILL.md": { encoding: "utf8", content: "# a" }, "apm.lock.yaml": { encoding: "utf8", content: lock } })); add("tampered.ap.json");
  put("extra.ap.json", env({ "plugin.json": { encoding: "utf8", content: "{}" }, "skills/a/SKILL.md": { encoding: "utf8", content: "# a" }, "x": { encoding: "base64", content: "😀aGk" }, "apm.lock.yaml": { encoding: "utf8", content: lock } })); add("extra.ap.json");
  put("b64lock.ap.json", env({ "plugin.json": { encoding: "base64", content: Buffer.from("{}").toString("base64") }, "skills/a/SKILL.md": { encoding: "utf8", content: "# a" }, "apm.lock.yaml": { encoding: "base64", content: Buffer.from(lock).toString("base64") } })); add("b64lock.ap.json");
  const zipPairs = (pairs) => writeZipArchive(pairs.map(([path, data]) => ({ path, data: Buffer.from(data) })));
  const zipFiles = (map) => zipPairs(Object.entries(map));
  put("ok.zip", zipFiles({ ...files, "apm.lock.yaml": lock, "bin.dat": Buffer.from([0, 1, 2]) })); add("ok.zip");
  put("plain.zip", zipFiles({ "plugin.json": "{}", "10": "x", "2": "y", "é": "z", "😀": "w", "\uE000": "v" })); add("plain.zip");
  put("bad.zip", zipFiles({ ...files, "apm.lock.yaml": lock, "x": "extra" })); add("bad.zip");
  put("UPPER.ZIP", zipFiles({ "a": "b" })); add("UPPER.ZIP");
  put("proto.zip", zipPairs([["__proto__", "x"], ["plugin.json", "{}"]])); add("proto.zip");
  put("corrupt.zip", Buffer.from("PK not a zip at all, really")); add("corrupt.zip");
  put("short.zip", Buffer.from("PK")); add("short.zip");
  put("pkg/plugin.json", "{}"); put("pkg/skills/a/SKILL.md", "# a"); put("pkg/10", "x"); put("pkg/2", Buffer.from([0xff, 0])); put("pkg/é/😀", "e"); put("pkg/apm.lock.yaml", lockText({ "plugin.json": "{}", "skills/a/SKILL.md": "# a", "10": "x", "2": Buffer.from([0xff, 0]), "é/😀": "e" }));
  add("pkg"); add("pkg/"); add("pkg/./"); add("pkg/../pkg");
  put("pkgextra/plugin.json", "{}"); put("pkgextra/apm.lock.yaml", lockText({ "plugin.json": "{}" })); put("pkgextra/more.txt", "m"); add("pkgextra");
  put("pkgproto/plugin.json", "{}"); put("pkgproto/constructor", "c"); put("pkgproto/apm.lock.yaml", lockText({ "plugin.json": "{}", "constructor": "c" })); add("pkgproto");
  put("pkgplain/plugin.json", "{}"); put("pkgplain/constructor", "c"); add("pkgplain");
  put("pkglink/plugin.json", "{}"); link("pkglink/l", "plugin.json"); add("pkglink");
  dir("pkgdirlink/real"); put("pkgdirlink/plugin.json", "{}"); link("pkgdirlink/sub", "real"); add("pkgdirlink");
  link("pkgsym", "pkg"); add("pkgsym");
  put("noplugin/readme.md", "x"); add("noplugin");
  dir("dir.ap.json"); add("dir.ap.json");
  dir("dir.zip"); add("dir.zip");
  put("x.harnesstap.toml", "a=1"); add("x.harnesstap.toml");
  add("Y.ENVIRONMENT.TOML"); add("missing.ap.json"); add("missing.zip"); add("missing"); add("ok.ap.json/"); add("plain.txt");
  put("plain.txt", "hello");
}
const predicates = [];
for (const p of ["pkg", "pkg/", "pkgsym", "pkglink", "noplugin", "plain.txt", "ok.zip", "missing", "dir.zip", "pkg/plugin.json"]) {
  predicates.push({ path: p, isPluginPackageDirectory: isPluginPackageDirectory(join(root, p)) });
}
const sources = ["", "a", "a/b", "a\\b", ".", "./x", "..", ".hidden", "x.", "plugin@1", "@scope/p", "C:x", "~"].map((s) => [s, looksLikeFilesystemPath(s)]);
const loads = [];
for (const p of loadPaths) {
  const abs = join(root, p) + (p.endsWith("/") ? "/" : "");
  let result;
  try { result = { files: entries(loadVerifiedPackageFiles(abs)) }; } catch (e) { result = { error: err(e) }; }
  const scrub = (s) => s.split(root).join("<ROOT>");
  if (result.error) result.error.message = scrub(result.error.message);
  loads.push({ path: p, ...result });
}
rmSync(root, { recursive: true, force: true });

writeFileSync(new URL("./fixtures/bundle.json", import.meta.url), JSON.stringify({ envelopes, packaged, verified, tree, loads, predicates, sources }) + "\n");
console.log(envelopes.length, packaged.length, verified.length, tree.length, loads.length,
  envelopes.filter((e) => e.held).length, verified.filter((v) => v.ok).length, verified.filter((v) => v.held).length);
