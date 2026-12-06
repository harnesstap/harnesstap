// Records src/services/deploy-gate.ts for tests/deploy_gate_fixtures.rs: gateDeployFiles
// (findings, or the error it throws), printUnicodeGateWarnings (its ui.warn messages) and
// isPluginProgramFile. Run from the repo root under Node, on Linux, as a non-root user:
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 sh -c 'unset SHELL; \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-rs/tests/make-deploy-gate-fixtures.mjs'
// (from the main checkout, whose node_modules is linked as ./node_modules in the worktree).
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

// Importing deploy-gate.ts (or lockfile.ts) first trips a module cycle; applier.ts loads them in
// an order that works.
await import("../../../src/services/applier.ts");
const { gateDeployFiles, isPluginProgramFile, printUnicodeGateWarnings } = await import("../../../src/services/deploy-gate.ts");
const { sha256Envelope } = await import("../../../src/services/lockfile.ts");
const { clearUnicodeScanCache } = await import("../../../src/services/unicode-scan.ts");
const { ui } = await import("../../../src/ui/index.ts");

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

let seed = 0xde9107;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);

const dirs = [
  ".claude/plugins/cache/acme/tool/1.0.0/",
  ".claude/plugins/cache/",
  ".claude\\plugins\\cache\\acme\\",
  ".claude/plugins/",
  ".claude/skills/demo/",
  ".agents/skills/demo/",
  "",
  "src/",
  "x/.claude/plugins/cache/",
];
const FOLDER_OK = ".claude/plugins/cache/acme/tool/1.0.0";
const names = ["index", "run", "hook", "SKILL", "README", "a.b", "noext", ".hidden", "js", "ſ"];
const exts = [".js", ".JS", ".cjs", ".mjs", ".jsx", ".ts", ".cts", ".mts", ".TSX", ".py", ".rb", ".pl", ".php", ".lua",
  ".sh", ".bash", ".zsh", ".fish", ".ps1", ".bat", ".Cmd", ".md", ".json", ".txt", ".yaml", ".jss", ".j", "", ".ſh", ".tſ", ".cs"];
const pieces = ["a", "b", " ", "\n", "\r\n", "é", "日本", "x", "😀", "‮", "⁦", "​", "‍", "­", "﻿",
  "⁠", "1", "\u{e0041}", "\u{e0100}", " ", "　", "️", "؜", "￺", "⁪", "console.log(1)"];

const text = () => Array.from({ length: int(12) }, () => pick(pieces)).join("");
const path = () => `${pick(dirs)}${pick(names)}${pick(exts)}`;

const programPaths = [];
for (const dir of dirs) for (const name of names) for (const ext of exts) programPaths.push(`${dir}${name}${ext}`);

function capture(fn) {
  const warns = [];
  const original = ui.warn;
  ui.warn = (message) => warns.push(String(message));
  try {
    fn();
  } finally {
    ui.warn = original;
  }
  return warns;
}

const cases = [];
const root = mkdtempSync(join(tmpdir(), "deploy-gate-"));
for (let i = 0; i < 260; i++) {
  clearUnicodeScanCache();
  const files = Array.from({ length: 1 + int(4) }, () => {
    const file = { path: path(), content: text() };
    if (rand() < 0.1) file.managedKeys = { mcpServers: ["a"] };
    return file;
  });
  const options = {};
  if (rand() < 0.3) options.forceUnicode = true;
  if (rand() < 0.1) options.forceUnicode = false;
  const tree = join(root, `t${i}`);
  if (rand() < 0.5) {
    options.verifyHashes = rand() < 0.85;
    const expected = {};
    for (const file of files) {
      const roll = rand();
      if (roll < 0.6) expected[file.path] = sha256Envelope(file.content.replace(/\r\n/g, "\n"));
      else if (roll < 0.75) expected[file.path] = `sha256:${"0".repeat(64)}`;
      else if (roll < 0.8) expected[file.path] = "";
    }
    if (rand() < 0.3) expected[`gone-${i}.md`] = `sha256:${"1".repeat(64)}`;
    if (rand() < 0.15) expected["../escape.md"] = `sha256:${"2".repeat(64)}`;
    if (rand() < 0.2) {
      mkdirSync(join(tree, "kept"), { recursive: true });
      writeFileSync(join(tree, "kept", "on-disk.md"), "kept\n");
      expected["kept/on-disk.md"] = `sha256:${"3".repeat(64)}`;
    }
    if (rand() < 0.1 && files[0]) {
      options.expectedManagedHashes = { [files[0].path]: pick([`sha256:${"4".repeat(64)}`, ""]) };
    }
    if (rand() < 0.9) options.expectedHashes = expected;
    const rootRoll = rand();
    if (rootRoll < 0.5) {
      mkdirSync(tree, { recursive: true });
      options.rootPath = tree;
    } else if (rootRoll < 0.6) {
      options.rootPath = "";
    }
  }
  let result;
  let warns;
  try {
    const out = gateDeployFiles(files, options);
    warns = capture(() => printUnicodeGateWarnings(out.findings, options.forceUnicode === true));
    result = { findings: out.findings };
  } catch (error) {
    result = { error: { name: error.name, message: error.message } };
  }
  const recordedOptions = { ...options };
  if (recordedOptions.rootPath) recordedOptions.rootPath = `<root>/t${i}`;
  cases.push({ files, options: recordedOptions, result, warns });
}
// Fixed cases where the root decides the outcome: a lock path the plan no longer writes but that
// is still on disk passes with the root and fails without it (or with an empty one).
for (const rootForm of ["root", "empty", "none", "root-gone"]) {
  const i = cases.length;
  clearUnicodeScanCache();
  const files = [{ path: "AGENTS.md", content: "plain\n" }, { path: `${FOLDER_OK}/run.js`, content: "x" }];
  const expected = Object.fromEntries(files.map((f) => [f.path, sha256Envelope(f.content)]));
  const tree = join(root, `t${i}`);
  mkdirSync(join(tree, "kept"), { recursive: true });
  if (rootForm !== "root-gone") writeFileSync(join(tree, "kept", "on-disk.md"), "kept\n");
  expected["kept/on-disk.md"] = `sha256:${"3".repeat(64)}`;
  const options = { verifyHashes: true, expectedHashes: expected };
  if (rootForm === "root" || rootForm === "root-gone") options.rootPath = tree;
  if (rootForm === "empty") options.rootPath = "";
  let result;
  let warns = [];
  try {
    const out = gateDeployFiles(files, options);
    warns = capture(() => printUnicodeGateWarnings(out.findings, false));
    result = { findings: out.findings };
  } catch (error) {
    result = { error: { name: error.name, message: error.message } };
  }
  const recordedOptions = { ...options };
  if (recordedOptions.rootPath) recordedOptions.rootPath = `<root>/t${i}`;
  cases.push({ files, options: recordedOptions, result, warns, keptOnDisk: rootForm !== "root-gone" });
}
// Write the trees again under the replay's own root: the recorded rootPath is relative.
const trees = cases
  .map((c, i) => (c.options.rootPath ? i : -1))
  .filter((i) => i >= 0)
  .map((i) => ({ index: i, kept: cases[i].keptOnDisk ?? cases[i].options.expectedHashes?.["kept/on-disk.md"] !== undefined }));
rmSync(root, { recursive: true, force: true });

const out = join(dirname(new URL(import.meta.url).pathname), "fixtures", "deploy-gate.json");
writeFileSync(out, `${JSON.stringify({
  cases,
  trees,
  program: programPaths.map((p) => [p, isPluginProgramFile(p)]),
})}\n`);
console.log(`wrote ${cases.length} cases to ${out}`);
