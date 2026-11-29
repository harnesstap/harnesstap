// Records src/platforms/base-serializer.ts for tests/base_fixtures.rs: every helper of
// BaseSerializer, through a subclass for a few platforms, against trees the test rebuilds
// at the same HOME. Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-base-fixtures.mjs
import { chmodSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import * as path from "node:path";
import { dirname } from "node:path";
import { BaseSerializer } from "../../../src/platforms/base-serializer.ts";
import { getPlatform } from "../../../src/platforms/registry.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-base-serializer-fixture";
const CWD = "/tmp/ht-base-serializer-cwd/deep/er";
const PLATFORMS = ["claude-code", "codex", "cursor", "opencode"];

class TestSerializer extends BaseSerializer {
  constructor(platformId) {
    super();
    this.platformId = platformId;
    this.platform = getPlatform(platformId);
  }
  async scan() { return []; }
  async serialize() { return []; }
}

let seed = 0xba5e5e;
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

const UNDEF = { $undefined: true };
const decode = (v) => (v && typeof v === "object" && !Array.isArray(v) && v.$undefined ? undefined : v);
const capture = (fn) => {
  try {
    const result = fn();
    return { result: result === undefined ? null : JSON.parse(JSON.stringify(result)) };
  } catch (error) {
    return { error: `${error.name}: ${error.message}` };
  }
};

// ---- trees ----
function buildTree(ops) {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  return ops.filter((op) => {
    try {
      const path = `${HOME}/${op[1]}`;
      if (op[0] === "dir") mkdirSync(path, { recursive: true });
      else if (op[0] === "file" || op[0] === "bytes") {
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, op[0] === "file" ? op[2] : Buffer.from(op[2], "base64"));
        if (op[3] !== undefined) chmodSync(path, op[3]);
      } else if (op[0] === "link") {
        mkdirSync(dirname(path), { recursive: true });
        symlinkSync(op[2], path);
      } else throw new Error(op[0]);
      return true;
    } catch {
      return false;
    }
  });
}

const FRONTMATTERS = [
  (n) => `---\nname: ${n}\ndescription: Does ${n}\n---\n# ${n}\n\nBody.\n`,
  (n) => `---\nname: ${n}\n---\nNo description.\n`,
  () => "---\ndescription: nameless\n---\nbody\n",
  () => "---\nname: 42\ndescription: 7\n---\nnumeric\n",
  () => "---\nname: [a, b]\n---\narray name\n",
  () => "---\nname: {x: 1}\n---\nobject name\n",
  () => "---\nname: ''\ndescription: ''\n---\nempty strings\n",
  () => "---\nname: 2024-03-01\n---\ndate name\n",
  () => "---\nname: [bad\n---\nbroken yaml\n",
  () => "---\nname: unclosed\n",
  () => "# Just markdown\n",
  () => "",
  () => "---\n---\nempty block\n",
  () => "---json\n{\"name\": \"j\", \"description\": \"json fm\"}\n---\nbody\n",
  () => "\ufeff---\nname: bom\n---\nbom body\n",
  () => "---\r\nname: crlf\r\n---\r\nCRLF body\r\n",
  () => "---\n- a\n- b\n---\nlist data\n",
  () => "---\nname: .nan\n---\nNaN name\n",
  () => "---\nname: .inf\n---\nInfinity name\n",
  () => "---\nname: -.inf\n---\n-Infinity name\n",
  () => "---\nname: [.nan, null, 1, ~, -.inf]\n---\nlist with holes\n",
  () => "---\nname: true\n---\nbool name\n",
  () => "----\nname: four dashes\n----\nbody\n",
];
const NAMES = ["alpha", "beta", "Gamma", "é-skill", "x", "dup"];

function skillOps(root, ops) {
  const n = int(5);
  for (let i = 0; i < n; i++) {
    const entry = pick([...NAMES, ".hidden", "node_modules"]) + (chance(0.4) ? i : "");
    const dir = `${root}/${entry}`;
    const kind = rand();
    if (kind < 0.05) { ops.push(["file", dir, "not a folder"]); continue; }
    if (kind < 0.08) { ops.push(["dir", dir]); continue; }
    if (kind < 0.1) { ops.push(["dir", `${dir}/SKILL.md`]); continue; }
    ops.push(["file", `${dir}/SKILL.md`, pick(FRONTMATTERS)(entry)]);
    if (chance(0.3)) ops.push(["file", `${dir}/scripts/run.sh`, "#!/bin/sh\necho hi\n", 0o755]);
    if (chance(0.3)) ops.push(["file", `${dir}/references/guide.md`, "# Guide\n"]);
    if (chance(0.15)) ops.push(["bytes", `${dir}/assets/logo.bin`, Buffer.from([0, 255, 128, 10]).toString("base64")]);
    if (chance(0.1)) ops.push(["file", `${dir}/.secret`, "hidden"]);
    if (chance(0.25)) {
      const meta = chance(0.85)
        ? pick([
          JSON.stringify({ run: { description: " Runs it ", argumentHint: "[file]" } }),
          JSON.stringify({ check: { description: "Checks" }, other: 5 }),
          JSON.stringify({}),
        ])
        : pick(["{ bad json", JSON.stringify([1, 2]), JSON.stringify({ "bad/name": { description: "x" } })]);
      ops.push(["file", `${dir}/scripts/command-metadata.json`, meta]);
      if (chance(0.5)) ops.push(["file", `${dir}/reference/run.md`, "---\ndescription: ref\n---\nReference flow.\n"]);
    }
  }
  if (chance(0.1)) ops.push(["link", `${root}/linked`, `${HOME}/elsewhere/skill`]);
  if (chance(0.1)) {
    ops.push(["file", "elsewhere/skill/SKILL.md", "---\nname: linked\n---\nvia link\n"]);
  }
}

const AGENTS = [
  (n) => `---\nname: ${n}\ndescription: Agent ${n}\nmodel: sonnet\n---\nYou are ${n}.\n`,
  () => "---\ndescription: no name\n---\nInstructions.\n",
  () => "Plain instructions without frontmatter.\n",
  () => "---\nname: [bad\n---\nbroken\n",
  () => "",
  (n) => `name = "${n}"\ndescription = "toml agent"\ndeveloper_instructions = "Do it."\n`,
  () => "name = \nbroken toml",
  () => "description = \"no name\"\n",
  () => "---\nname: ro\nreadonly: true\n---\nReadonly.\n",
];
function agentOps(root, ops) {
  const n = int(5);
  for (let i = 0; i < n; i++) {
    const base = pick(["helper", "Reviewer", "x", "é"]) + i;
    const file = base + pick([".md", ".agent.md", ".toml", ".agent.toml", ".txt", ".md.md", ".MD"]);
    if (chance(0.05)) { ops.push(["dir", `${root}/${file}`]); continue; }
    ops.push(["file", `${root}/${file}`, pick(AGENTS)(base)]);
  }
}

// ---- calls ----
function treeCalls(s) {
  const calls = [];
  const push = (fn, args, run) => calls.push({ fn, args, ...capture(run) });
  for (const [dir, slash] of [[".claude/skills", true], [".agents/skills", false], ["skills", true], ["missing", true]]) {
    const d = slash ? `${dir}/` : dir;
    push("scanSkillsDir", [HOME, d], () => s.scanSkillsDir(HOME, d));
    push("scanSkillsDirAt", [`${HOME}/${dir}`, pick([d, "~/.claude/skills/", ""])], function () { return null; });
    const prefix = calls[calls.length - 1].args[1];
    calls[calls.length - 1] = { fn: "scanSkillsDirAt", args: [`${HOME}/${dir}`, prefix], ...capture(() => s.scanSkillsDirAt(`${HOME}/${dir}`, prefix)) };
  }
  for (const [dir, display] of [[".claude/agents", ".claude/agents/"], [".codex/agents", "~/.codex/agents/"], [".claude/agents", ".claude/agents"]]) {
    const exts = pick([[".md"], [".toml"], [".md", ".toml"], [".agent.md"]]);
    push("scanAgentFilesAt", [`${HOME}/${dir}`, display, exts], () => s.scanAgentFilesAt(`${HOME}/${dir}`, display, exts));
  }
  for (let i = 0; i < 4; i++) {
    const name = pick([...NAMES, "", 5, null]);
    const resource = {
      id: `r${i}`,
      type: "skill",
      name,
      description: pick(["A skill", "", null, "  spaced  "]),
      content: pick(["Body only.\n", "---\nname: own\n---\nOwn frontmatter.\n", "", "# Title\n", "---\nname: [bad\n---\n"]),
      source: pick([`.claude/skills/${name}/SKILL.md`, `~/.claude/skills/${name}/SKILL.md`, `.claude\\skills\\${name}\\SKILL.md`, "elsewhere/skill/SKILL.md", "SKILL.md", ""]),
      metadata: {},
    };
    const skillMdPath = pick([`.claude/skills/${name}/SKILL.md`, `.agents/skills/${name}/SKILL.md`, "skills/x/SKILL.md", "SKILL.md"]);
    const options = {};
    if (chance(0.7)) options.projectRoot = pick([HOME, "", `${HOME}/missing`]);
    if (chance(0.4)) options.skillSourceRoot = pick([HOME, `${HOME}/elsewhere`, ""]);
    if (chance(0.5)) options.mergeLiveSkillMarkdown = pick([true, false]);
    push("emitSkillWithAuxiliary", [resource, skillMdPath, options], () => s.emitSkillWithAuxiliary(resource, skillMdPath, options));
    push("resolveSkillSourceDir", [resource.source, HOME], () => s.resolveSkillSourceDir(resource, HOME) ?? null);
  }
  for (const p of [".claude/skills", ".claude/skills/alpha/SKILL.md", "missing", ".claude/agents", "elsewhere/skill", ".claude/skills/linked"]) {
    const full = `${HOME}/${p}`;
    push("readFile", [full], () => s.readFile(full) ?? null);
    push("fileExists", [full], () => s.fileExists(full));
    push("listDir", [full], () => s.listDir(full));
    push("isDirectory", [full], () => s.isDirectory(full));
  }
  return calls;
}

function treeOps() {
  const ops = [];
  for (const root of [".claude/skills", ".agents/skills", "skills"]) if (chance(0.6)) skillOps(root, ops);
  if (chance(0.05)) ops.push(["file", ".claude/skills", "file in the folder's place"]);
  for (const root of [".claude/agents", ".codex/agents"]) if (chance(0.6)) agentOps(root, ops);
  // A live SKILL.md for the emit merge.
  for (const name of NAMES) {
    if (chance(0.15)) ops.push(["file", `.claude/skills/${name}/SKILL.md`, pick(FRONTMATTERS)(name)]);
  }
  return ops;
}

function pureCalls() {
  const calls = [];
  for (const id of PLATFORMS) {
    const s = new TestSerializer(id);
    const push = (fn, args, run) => calls.push({ fn, platform: id, args, ...capture(run) });
    for (const t of ["project", "global", UNDEF]) push("getTargetPaths", [t], () => s.getTargetPaths(decode(t)));
    for (const p of ["~/.claude/skills/", ".claude/skills/", "~/", "~", "/abs/x", "", "~/../x", "a/../../b"]) {
      push("resolveHomePath", ["/home/u", p], () => s.resolveHomePath("/home/u", p));
      for (const t of ["project", "global"]) push("toTargetRelativePath", [p, t], () => s.toTargetRelativePath(p, t) ?? null);
    }
    push("toTargetRelativePath", [UNDEF, "global"], () => s.toTargetRelativePath(undefined, "global") ?? null);
    for (const [a, b] of [["/a/b", "/a/b/c/d"], ["/a/b", "/a/b"], ["/a/b/c", "/a/x"], ["/", "/a"], ["/a/", "/a/b/"], ["/a//b", "/a/b/./c"], ["/a", "/"], ["/a/b", "/a/bc"]]) {
      push("relativePath", [a, b], () => s.relativePath(a, b));
      for (const prefix of ["p", "p/", "p//", "", "~/.claude/skills/"]) push("prefixedRelativePath", [a, b, prefix], () => s.prefixedRelativePath(a, b, prefix));
    }
    for (const text of FRONTMATTERS.map((f) => f("n")).concat(["---\nname: x\n---", "--- \nname: y\n---\n", "---\na: 1\n---\n---\nb: 2\n---\n"])) {
      push("parseFrontmatter", [text], () => s.parseFrontmatter(text));
      push("tryParseFrontmatter", [text], () => s.tryParseFrontmatter(text) ?? null);
    }
    for (let i = 0; i < 30; i++) {
      const entries = [];
      for (const key of ["name", "description", "model", "tools", "10", "2", "__proto__x"]) {
        if (!chance(0.5)) continue;
        entries.push([key, pick(["v", "", null, UNDEF, 0, false, 3.5, ["a"], { k: "v" }, "multi\nline", "yes", "2024-01-01", ": colon"])]);
      }
      // Each text once: gray-matter's process-wide cache changes a repeated `---json` text's
      // stringify (the port reads fresh, as the original does the first time).
      const content = pick(["Body\n", "", "---\nname: inner\n---\ninner\n", "---json\n{\"a\": 1}\n---\nj\n"]) + `${id}-${i}\n`;
      push("emitFrontmatter", [entries, content], () => s.emitFrontmatter(Object.fromEntries(entries.map(([k, v]) => [k, decode(v)])), content));
    }
    const mcps = [
      { id: "m1", type: "mcp_server", name: "one", metadata: { transport: "stdio", command: "x" } },
      { id: "m2", type: "mcp_server", name: "two", metadata: { transport: "stdio", command: "y", harness_scope: ["claude-code"] } },
      { id: "m3", type: "mcp_server", name: "three", metadata: { transport: "http", url: "https://x", claude_mcp_scope: "local" } },
      { id: "s1", type: "skill", name: "skill", metadata: {} },
      { id: "m4", type: "mcp_server", name: "four", metadata: { transport: "stdio", command: "z", env: { CURSOR_TOKEN: "1" } } },
    ];
    for (const target of [UNDEF, "", ".mcp.json", ".cursor/mcp.json", ".codex/config.toml", "~/.claude.json", "other.json"]) {
      push("mcpServersForTarget", [mcps, target], () => s.mcpServersForTarget(mcps, decode(target)).map((r) => r.id));
    }
    for (let i = 0; i < 80; i++) {
      const incoming = Array.from({ length: int(6) }, (_, j) => ({ type: pick(["skill", "skill", "agent"]), name: pick(["a", "b", "A", 1, "1", null, true, false, "true"]), tag: j }));
      const seen = Array.from({ length: int(3) }, () => pick(["a", "c", 1, true, false]));
      push("appendUniqueSkills", [seen, incoming], () => {
        const resources = [{ type: "skill", name: "pre", tag: -1 }];
        const set = new Set(seen);
        s.appendUniqueSkills(resources, set, incoming);
        return { resources, seen: [...set] };
      });
    }
    // Node's POSIX path functions and `String()`, at their edges. `resolve` runs against a
    // fixed working folder the test also moves to.
    mkdirSync(CWD, { recursive: true });
    process.chdir(CWD);
    const PATHS = ["", ".", "..", "/", "//", "///", "a", "a/", "a/..", "a/../..", "../a", "/..", "/a/..", "/a/b/../../..",
      "./a/./b/", "a//b", "//a", "//a//", "/a/b/", "/a/b", "a/b/c", "..//..", "~/x", "/a/./", "a/b/../c/.."];
    for (const a of PATHS) {
      for (const fn of ["normalize", "dirname"]) push("path", [fn, a], () => path[fn](a));
      push("path", ["resolve", a], () => path.resolve(a));
      for (const b of ["", "x", "/x", "../y", "/a/b/c"]) {
        push("path", ["join", a, b], () => path.join(a, b));
        push("path", ["resolve", a, b], () => path.resolve(a, b));
        push("path", ["relative", a, b], () => path.relative(a, b));
        push("path", ["relative", b, a], () => path.relative(b, a));
      }
    }
    push("makeResource", ["skill", "n", "c", "s"], () => s.makeResource("skill", "n", "c", "s"));
    push("makeResource", ["agent", "n", "c", "s", { a: 1 }, "d"], () => s.makeResource("agent", "n", "c", "s", { a: 1 }, "d"));
  }
  return calls;
}

const scenarios = [{ name: "pure", tree: [], calls: pureCalls() }];
// Every non-string skill name, each with commands: `String(name)` in the command text,
// the value itself in `metadata.skill_name`.
{
  const names = [".nan", ".inf", "-.inf", "[.nan, null, 1, ~, -.inf]", "true", "0", "2024-03-01", "[a, b]", "{x: 1}", "-0.0", "1e21"];
  const ops = names.flatMap((n, i) => [
    ["file", `.claude/skills/s${i}/SKILL.md`, `---\nname: ${n}\n---\nbody\n`],
    ["file", `.claude/skills/s${i}/scripts/command-metadata.json`, JSON.stringify({ run: { description: "Runs" } })],
  ]);
  const tree = buildTree(ops);
  for (const id of PLATFORMS) {
    scenarios.push({ name: `names-${id}`, tree, calls: treeCalls(new TestSerializer(id)).map((c) => ({ ...c, platform: id })) });
  }
}
for (let i = 0; i < 250; i++) {
  const tree = buildTree(treeOps());
  const id = pick(PLATFORMS);
  const calls = treeCalls(new TestSerializer(id)).map((c) => ({ ...c, platform: id }));
  scenarios.push({ name: `tree-${i}`, tree, calls });
}
rmSync(HOME, { recursive: true, force: true });
const total = scenarios.reduce((n, s) => n + s.calls.length, 0);
writeFileSync(new URL("./fixtures/base-serializer.json", import.meta.url), `${JSON.stringify({ home: HOME, cwd: CWD, total, scenarios })}\n`);
const errs = {};
for (const s of scenarios) for (const c of s.calls) { const k = `${c.fn}: ${c.error ? c.error.slice(0, 40) : "ok"}`; errs[k] = (errs[k] ?? 0) + 1; }
console.log(`${scenarios.length} scenarios, ${total} calls`);
console.log(errs);
