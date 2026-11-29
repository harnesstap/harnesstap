// Records the emitting half of src/services/skill-auxiliary.ts for
// tests/skill_auxiliary_fixtures.rs: emitSkillAuxiliaryFiles, listRelativeFiles,
// listSkillCompanionTree and serializedContentFromBytes on generated skill trees, which the Rust
// test rebuilds in a temporary directory. Run from the repo root under Node, not as root (one
// file is made unreadable):
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-rs/tests/make-skill-auxiliary-fixtures.mjs
import { chmodSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import * as aux from "../../../src/services/skill-auxiliary.ts";

if (process.getuid?.() === 0) throw new Error("run as a normal user");

let seed = 0x5a11c;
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

const NAMES = ["run.sh", "notes.md", "SKILL.md", ".hidden", "Ölig.txt", "a b.txt", "Z.md", "z.md", "10.md", "2.md", "data.bin", "é.md", "_x", "-dash"];
const DIRS = ["scripts", "references", "reference", "assets", "node_modules", ".git", ".cache", "deep/er", "Scripts", "sub"];
const CONTENTS = [
  Buffer.from("echo hi\n"), Buffer.from(""), Buffer.from("\ufeffbom text\n"), Buffer.from([0xff, 0xfe, 0x00, 0x01]), Buffer.from([0xc3, 0x28]),
  Buffer.from([0xed, 0xa0, 0x80]), Buffer.from("é😀 text\n"), Buffer.from([0x00, 0x00]), Buffer.from("a\r\nb\r\n"), Buffer.from([0xe2, 0x82]),
  Buffer.from(Array.from({ length: 70 }, (_, i) => (i * 37) & 255)),
];
const MODES = [0o644, 0o755, 0o600, 0o640, 0o700, 0o444];

function tree() {
  const entries = [];
  const used = new Set();
  const n = int(9);
  for (let i = 0; i < n; i++) {
    const dir = chance(0.6) ? pick(DIRS) : "";
    const rel = dir ? `${dir}/${pick(NAMES)}` : pick(NAMES);
    if (used.has(rel) || [...used].some((u) => u.startsWith(`${rel}/`) || rel.startsWith(`${u}/`))) continue;
    used.add(rel);
    const r = rand();
    if (r < 0.08) entries.push({ path: rel, kind: "symlink", target: pick(["SKILL.md", "../outside.txt", "nowhere", "scripts", "notes.md"]) });
    else if (r < 0.12) entries.push({ path: rel, kind: "dir" });
    else entries.push({ path: rel, kind: "file", b64: pick(CONTENTS).toString("base64"), mode: pick(MODES) });
  }
  if (chance(0.05)) entries.push({ path: "locked.txt", kind: "file", b64: Buffer.from("x").toString("base64"), mode: 0o000 });
  return entries;
}

function build(root, entries) {
  mkdirSync(join(root, "skill"), { recursive: true });
  writeFileSync(join(root, "outside.txt"), "outside\n");
  for (const e of entries) {
    const full = join(root, "skill", e.path);
    mkdirSync(dirname(full), { recursive: true });
    if (e.kind === "dir") mkdirSync(full, { recursive: true });
    else if (e.kind === "symlink") symlinkSync(e.target, full);
    else {
      writeFileSync(full, Buffer.from(e.b64, "base64"));
      chmodSync(full, e.mode);
    }
  }
}

const base = mkdtempSync(join(tmpdir(), "skill-aux-"));
const cases = [];
for (let i = 0; i < 500; i++) {
  const root = join(base, String(i));
  const r = rand();
  // The skill folder: a tree, missing, or a file.
  const shape = r < 0.04 ? "missing" : r < 0.07 ? "file" : "tree";
  const entries = shape === "tree" ? tree() : [];
  if (shape === "tree") build(root, entries);
  else if (shape === "file") {
    mkdirSync(root, { recursive: true });
    writeFileSync(join(root, "skill"), "not a folder\n");
  }
  const skill = join(root, "skill");
  const listDir = pick(["", "scripts", "references", "deep", "sub", "missing", "SKILL.md"]);
  const prefix = pick(["skills/x", "skills/x/", "skills/x//", "", "/", ".claude/skills/é"]);
  aux.clearSkillCompanionCache();
  cases.push({
    shape,
    entries,
    prefix,
    listDir,
    emitted: aux.emitSkillAuxiliaryFiles({ sourceSkillDir: skill, targetPrefix: prefix }),
    // A second emit reads through the companion cache.
    emittedAgain: aux.emitSkillAuxiliaryFiles({ sourceSkillDir: skill, targetPrefix: prefix }),
    tree: aux.listSkillCompanionTree(skill),
    relativeFiles: aux.listRelativeFiles(listDir ? join(skill, listDir) : skill),
  });
}
for (const e of cases) for (const x of e.entries) if (x.mode === 0) chmodSync(join(base, String(cases.indexOf(e)), "skill", x.path), 0o600);
rmSync(base, { recursive: true, force: true });

const bytes = CONTENTS.map((b) => ({ b64: b.toString("base64"), out: aux.serializedContentFromBytes(b) }));
for (let i = 0; i < 200; i++) {
  const b = Buffer.from(Array.from({ length: int(12) }, () => (chance(0.7) ? 0x20 + int(0x5f) : int(256))));
  bytes.push({ b64: b.toString("base64"), out: aux.serializedContentFromBytes(b) });
}

writeFileSync(new URL("./fixtures/skill-auxiliary.json", import.meta.url), `${JSON.stringify({ cases, bytes }, null, 1)}\n`);
console.log(`${cases.length} trees, ${cases.reduce((n, c) => n + c.emitted.length, 0)} emitted files, ${bytes.length} byte strings (${bytes.filter((b) => b.out.encoding).length} base64)`);
