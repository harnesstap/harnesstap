// Records src/services/apm-pack.ts (packProject) for tests/pack_fixtures.rs. Each case is a
// project tree under <base>/proj (with <base>/outside/secret.md beside it, and <base>/projlink, a
// symlink to proj that a case packs from when it sets root), the pack options,
// and what the original returned or threw, with what it wrote (an archive as its members' paths
// and content hashes). The clock is pinned.
// Run from the repo root under Node:
//   TZ=UTC node --no-warnings --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-bundle-rs/tests/make-pack-fixtures.mjs
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";
// Loaded first: spec-mcp.ts reaches manifest.ts through a cycle that needs this order.
import "../../../src/services/agent-plugins/files.ts";
import { packProject } from "../../../src/services/apm-pack.ts";
import { readZipArchive } from "../../../src/utils/zip-archive.ts";
import { AP_LEGACY_SCHEMA_URLS, AP_MCP_SCHEMA_URL, AP_SCHEMA_URL } from "../../../src/services/agent-plugins/schema-registry.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const FIXED = Date.UTC(2026, 0, 2, 3, 4, 5, 678);
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) { super(...(args.length ? args : [FIXED])); }
  static now() { return FIXED; }
};

let seed = 0x7ac4;
const rand = () => {
  seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0;
  return seed / 0x100000000;
};
const int = (n) => Math.floor(rand() * n);
const pick = (xs) => xs[int(xs.length)];
const chance = (p) => rand() < p;
const sha = (b) => createHash("sha256").update(b).digest("hex");

const TEXTS = ["plain\n", "# Title\n\nBody.\n", "zero\u200Bwidth\n", "é😀\n", "soft\u00ADhyphen\n", "line\n\u2063two\n", "", "lrm\u200Eok\n"];
const CRITICAL = ["bidi\u202Eoverride\n", "tag\u{E0041}x\n"];
const BYTES = () => {
  if (chance(0.04)) return Buffer.from([0xff, 0xfe, 0x41]);
  return Buffer.from(chance(0.015) ? pick(CRITICAL) : pick(TEXTS));
};

const LEGACY = AP_LEGACY_SCHEMA_URLS[0];
const PLUGIN_JSONS = [
  () => JSON.stringify({ name: "authored", version: "2.0.0" }),
  () => JSON.stringify({ $schema: AP_SCHEMA_URL, name: "authored", version: "2.0.0", description: "From plugin.json" }),
  () => JSON.stringify({ $schema: LEGACY, name: "authored", version: "2.0.0" }),
  () => JSON.stringify({ $schema: "", name: "authored", version: "2.0.0" }),
  () => JSON.stringify({ $schema: 5, version: "2.0.0", name: "authored" }),
  () => JSON.stringify({ $schema: "https://example.com/other.json", name: "authored", version: "2.0.0" }),
  () => JSON.stringify({ name: "authored", version: "2.0.0", foo: 1 }),
  () => JSON.stringify({ name: "Bad Name", version: "2.0.0" }),
  () => JSON.stringify({ name: "authored" }),
  () => JSON.stringify({ name: "authored", version: "2.0.0", keywords: ["a", "b"], author: { name: "A", email: "a@x.io" } }),
  () => "{",
  () => "[]",
  () => "null",
  () => "{\"name\":\"authored\",\"version\":\"2.0.0\",\"name\":\"again\"}",
];
const MCP_JSONS = [
  () => JSON.stringify({ $schema: AP_MCP_SCHEMA_URL, mcpServers: { s: { command: "npx" } } }),
  () => JSON.stringify({ mcpServers: { s: { command: "npx", args: ["-y", "x"], env: { API_KEY: "k", PATH: "/bin" } } } }),
  () => JSON.stringify({ mcpServers: { r: { url: "https://mcp.example/x", headers: { Authorization: "Bearer t", Accept: "x" } } } }),
  () => JSON.stringify({ mcpServers: { e: { command: "node", env_file: ".env", enabled: false } } }),
  () => JSON.stringify({ servers: { "10": { command: "a" }, "2": { url: "http://h/sse", type: "sse" } } }),
  () => JSON.stringify({}),
  () => "{",
  () => "[1]",
];

function manifest(c) {
  const lines = [];
  if (chance(0.97)) lines.push(`name: ${pick(["demo-pack", "demo-pack", "\"Demo Pack!\"", "x", "ab--c", "\"émoji😀\""])}`);
  if (chance(0.97)) lines.push(`version: ${pick(["\"1.2.0\"", "0.1.0", "\"1.2.0\""])}`);
  if (chance(0.5)) lines.push(`description: ${pick(["Packed demo", "\"\"", "\"  \""])}`);
  if (chance(0.5)) lines.push(`author: ${pick(["Jane Doe", "\"  \"", "\"\\uFEFF Jane \\u0085\"", "{name: Jane, email: j@x.io, url: https://j.io}", "{email: j@x.io}", "{name: \"\"}", "[a]", "{name: Jane, email: 5}"])}`);
  if (chance(0.4)) lines.push(`keywords: ${pick(["[demo]", "[]", "[1]", "[a, b]"])}`);
  if (chance(0.3)) lines.push(`homepage: ${pick(["https://example.com", "\"\"", "5"])}`);
  if (chance(0.3)) lines.push(`repository: ${pick(["https://github.com/acme/demo", "{url: https://x.io/r}", "{url: \"\"}", "{type: git}", "\"\""])}`);
  if (chance(0.3)) lines.push(`license: ${pick(["MIT", "\"\""])}`);
  if (chance(0.3)) {
    lines.push(`includes: ${pick(["auto", "null", "[agents, .mcp.json]", "[./skills]", "[missing]", "[../outside/secret.md]",
      "[../outside]", "[agents/../agents/r.md]", "5", "[a, 1]", "[\"\"]", "[/abs]", "[deps/agents/z.md]", "[deps]",
      "[agents/r.md, .apm/agents/a.md]", "[mcp.json]", "[\".\\\\agents\"]", "[]", "agents", "\"\""])}`);
  }
  const deps = [];
  if (chance(0.35)) deps.push(...pick([["acme/other"], ["./local-dep"], ["plain"], ["https://github.com/acme/other-skill.git"], ["acme/other", "./local-dep"]]));
  if (deps.length) lines.push("dependencies:", "  apm:", ...deps.map((d) => `    - ${d}`));
  c.file("apm.yml", Buffer.from(`${lines.join("\n")}\n`));
}

function lockfile(c) {
  if (chance(0.05)) return c.file("apm.lock.yaml", Buffer.from(pick(["- a\n- b\n", "", "x: [\n", "just text\n"])));
  const entries = [];
  for (let i = int(3); i > 0; i--) {
    const name = pick(["other", "other-skill", "local-dep", "plain", "zzz", "5"]);
    const files = [];
    for (let j = int(4); j > 0; j--) files.push(pick([".apm/skills/s/SKILL.md", "agents/r.md", ".mcp.json", "deps/agents/z.md", ".claude/x.md", "missing.md", "agents/../../x", "../outside/secret.md", "deps\\agents\\z.md", "mcp.json"]));
    const hashes = files.filter(() => chance(0.7)).map((f) => {
      const data = c.data(f.split("\\").join("/"));
      const good = data ? sha(data) : "0".repeat(64);
      return `      ${JSON.stringify(f.split("\\").join("/"))}: ${pick([good, good, `sha256:${good.toUpperCase()}`, "0".repeat(64), "\"\""])}`;
    });
    const key = chance(0.85) ? `name: ${name}` : `repo_url: https://github.com/acme/${name}.git`;
    entries.push([`  - ${key}`, ...(chance(0.9) ? ["    deployed_files:", ...files.map((f) => `      - ${JSON.stringify(f)}`)] : []),
      ...(hashes.length ? ["    deployed_file_hashes:", ...hashes] : [])].join("\n"));
  }
  const top = ["lockfile_version: \"1\"", ...(chance(0.2) ? ["pack:\n  old: 1"] : []), ...(chance(0.1) ? ["\"10\": ten"] : []), "# comment"];
  c.file("apm.lock.yaml", Buffer.from(`${top.join("\n")}\n${entries.length ? `dependencies:\n${entries.join("\n")}\n` : ""}`));
}

function randomCase() {
  const c = newCase();
  manifest(c);
  const apm = chance(0.5);
  if (apm) {
    for (const p of [".apm/agents/a.md", ".apm/skills/s/SKILL.md", ".apm/commands/c.md", ".apm/hooks/hooks.json", ".apm/other/x.md", ".apm/agents/.hidden.md", ".apm/agents/sub/.dot/x.md", ".apm/agents/deep/er/d.md", ".apm/agents/10.md", ".apm/agents/2.md"]) {
      if (chance(0.5)) c.file(p, BYTES());
    }
  }
  for (const p of ["agents/r.md", "skills/r/SKILL.md", "commands/k.md", "hooks/h.json", "deps/agents/z.md", "notes.md", ".claude/x.md"]) {
    if (chance(0.4)) c.file(p, BYTES());
  }
  if (chance(0.25)) c.file(pick(["plugin.json", ".github/plugin/plugin.json", ".claude-plugin/plugin.json", ".cursor-plugin/plugin.json"]), Buffer.from(pick(PLUGIN_JSONS)()));
  if (chance(0.03)) c.dir(pick(["plugin.json", ".claude-plugin/plugin.json"]));
  if (chance(0.3)) c.file(pick([".mcp.json", "mcp.json"]), Buffer.from(pick(MCP_JSONS)()));
  if (chance(0.05)) c.file(".mcp.json", Buffer.from(pick(MCP_JSONS)()));
  if (chance(0.02)) c.dir("mcp.json");
  if (chance(0.35)) lockfile(c);
  if (chance(0.02)) c.dir("apm.lock.yaml");
  if (chance(0.2)) c.file("apm_modules/x/SKILL.md", Buffer.from("cache\n"));
  if (chance(0.03)) c.file("agents", Buffer.from("not a folder\n"));
  if (chance(0.06)) {
    pick([
      () => c.link("agents/link.md", "r.md"),
      () => c.link(".apm/agents/linkdir", "../skills"),
      () => c.link("agents", "skills"),
      () => c.link(".apm", "deps"),
      () => c.link("plugin.json", "notes.md"),
      () => c.link("apm.lock.yaml", "notes.md"),
      () => c.link(".mcp.json", "notes.md"),
      () => c.link("deps/agents/z.md", "../../notes.md"),
      () => c.link("dangling.md", "nowhere.md"),
    ])();
  }
  c.options = {
    ...(chance(0.4) ? { archive: true } : {}),
    ...(chance(0.3) ? { dryRun: true } : {}),
    ...(chance(0.25) ? { outputDir: pick(["dist", "out/nested", "../outbuild", "build/"]) } : {}),
  };
  c.preexist = chance(0.1) ? pick(["dir", "file"]) : undefined;
  return c;
}

const base = realpathSync(mkdtempSync(join(tmpdir(), "apm-pack-fx-")));
const norm = (s) => String(s).split(base).join("<base>");

function newCase() {
  const c = {
    tree: [],
    file: (path, bytes) => { c.tree.push({ path, kind: "file", data: Buffer.from(bytes).toString("hex") }); },
    dir: (path) => { c.tree.push({ path, kind: "dir" }); },
    link: (path, target) => { c.tree.push({ path, kind: "symlink", target }); },
    data: (path) => { const e = c.tree.findLast((n) => n.path === path && n.kind === "file"); return e && Buffer.from(e.data, "hex"); },
    options: {},
  };
  return c;
}

function build(tree) {
  rmSync(base, { recursive: true, force: true });
  mkdirSync(join(base, "proj"), { recursive: true });
  mkdirSync(join(base, "outside"), { recursive: true });
  writeFileSync(join(base, "outside", "secret.md"), "secret\n");
  symlinkSync("proj", join(base, "projlink"));
  for (const node of tree) {
    const abs = join(base, "proj", node.path);
    try {
      mkdirSync(join(abs, ".."), { recursive: true });
      if (node.kind === "file") writeFileSync(abs, Buffer.from(node.data, "hex"));
      else if (node.kind === "dir") mkdirSync(abs, { recursive: true });
      else symlinkSync(node.target, abs);
      node.ok = true;
    } catch {
      node.ok = false;
    }
  }
}

function listTree(root) {
  const out = [];
  const walk = (dir) => {
    for (const name of readdirSync(dir).sort()) {
      const abs = join(dir, name);
      const st = lstatSync(abs);
      if (st.isDirectory()) walk(abs);
      else out.push([relative(root, abs), st.isSymbolicLink() ? "link" : sha(readFileSync(abs))]);
    }
  };
  walk(root);
  return out;
}

function run(c) {
  // Nodes the file system refused (a file under a file, say) are left out of the recording.
  build(c.tree);
  c.tree = c.tree.filter((n) => n.ok).map(({ ok, ...n }) => n);
  build(c.tree);
  const options = { projectRoot: join(base, c.root ?? "proj"), ...c.options };
  if (c.preexist) {
    try {
      const probe = packProject({ ...options, dryRun: true });
      const rel = relative(join(base, "proj"), probe.outputPath);
      if (!rel.startsWith("..")) {
        if (c.options.archive || c.preexist === "file") c.file(rel, Buffer.from("old\n"));
        else c.file(`${rel}/old.txt`, Buffer.from("old\n"));
        c.tree.at(-1).ok = true;
        build(c.tree);
      }
    } catch {}
  }
  const out = { tree: c.tree.map(({ ok, ...n }) => n), options: c.options };
  if (c.held) out.held = c.held;
  if (c.root) out.root = c.root;
  let result;
  try {
    result = packProject(options);
  } catch (e) {
    out.err = { name: e.name, message: norm(e.message) };
    return out;
  }
  out.result = {
    ...result,
    outputPath: relative(base, result.outputPath),
    warnings: result.warnings.map(norm),
  };
  const existed = c.tree.some((n) => join(base, "proj", n.path) === result.outputPath || join(base, "proj", n.path).startsWith(`${result.outputPath}/`));
  if (!result.dryRun && existed) out.held ??= "output exists";
  if (!result.dryRun && !out.held) {
    // An archive as its members: the deflate bytes come from Node's zlib (see apm-rs zip_fixtures.rs).
    out.written = result.archive
      ? readZipArchive(readFileSync(result.outputPath)).map((m) => [m.path, sha(m.data)])
      : listTree(result.outputPath);
  }
  return out;
}

const cases = [];
for (let i = 0; i < 2000; i++) cases.push(run(randomCase()));

// Fixed cases for the held branches and the write errors.
const minimal = (extra) => {
  const c = newCase();
  c.file("apm.yml", Buffer.from("name: demo-pack\nversion: \"1.2.0\"\n"));
  c.file(".apm/agents/a.md", Buffer.from("A\n"));
  extra(c);
  return c;
};
const fixed = [
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\nbase: &b {x: 1}\nother: *b\n")); c.held = "alias"; }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\nlimit: .inf\n")); c.held = "non-finite"; }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\nbig: 1e999\n")); c.held = "non-finite"; }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\nn: -.NaN\n")); c.held = "non-finite"; }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\nok: 1e300\nhash: 1e4363854ff\n")); }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\nh: 0x1F\no: 0o17\nw: .hidden\nx: 9e\n")); }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from(`lockfile_version: "1"\nh: 0x${"f".repeat(256)}\n`)); c.held = "non-finite"; }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from(`lockfile_version: "1"\nh: 0x${"1".repeat(255)}\n`)); }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from(`lockfile_version: "1"\no: 0o${"7".repeat(342)}\n`)); c.held = "non-finite"; }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from(`lockfile_version: "1"\no: 0o${"7".repeat(341)}\n`)); }),
  minimal((c) => { c.file("apm.lock.yaml", Buffer.from(`lockfile_version: "1"\nd: ${"9".repeat(309)}\n`)); c.held = "non-finite"; }),
  minimal((c) => {
    c.file("apm.yml", Buffer.from("name: demo-pack\nversion: \"1.2.0\"\ndependencies:\n  apm:\n    - acme/other\n"));
    c.file("constructor", Buffer.from("x\n"));
    c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\ndependencies:\n  - name: other\n    deployed_files: [constructor]\n"));
    c.held = "prototype lookup";
  }),
  minimal((c) => {
    c.file("apm.yml", Buffer.from("name: demo-pack\nversion: \"1.2.0\"\ndependencies:\n  apm:\n    - acme/other\n"));
    c.file("toString", Buffer.from("x\n"));
    c.file("apm.lock.yaml", Buffer.from(`lockfile_version: "1"\ndependencies:\n  - name: other\n    deployed_files: [toString]\n    deployed_file_hashes:\n      toString: ${sha(Buffer.from("x\n"))}\n`));
  }),
  minimal((c) => { c.file("plugin.json", Buffer.from("{\"name\":\"authored\",\"version\":\"2.0.0\",\"keywords\":[1e400]}")); c.held = "non-finite"; }),
  minimal((c) => { c.file(".mcp.json", Buffer.from("{\"mcpServers\":{\"s\":{\"command\":\"npx\",\"timeout\":1e400}}}")); c.held = "non-finite"; }),
  minimal((c) => { c.file(".mcp.json", Buffer.from(`{"$schema":"${AP_MCP_SCHEMA_URL}","mcpServers":{},"x":1e400}`)); }),
  minimal((c) => { c.file("build", Buffer.from("a file\n")); }),
  minimal((c) => { c.file("build", Buffer.from("a file\n")); c.options = { archive: true }; }),
  minimal((c) => { c.file("out", Buffer.from("a file\n")); c.options = { outputDir: "out/deeper" }; }),
  minimal((c) => {
    c.file("apm.yml", Buffer.from("name: demo-pack\nversion: \"1.2.0\"\nincludes: [agents]\ndependencies:\n  apm:\n    - acme/other\n"));
    c.file("agents", Buffer.from("a file named agents\n"));
    c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\ndependencies:\n  - name: other\n    deployed_files: [.apm/agents/a.md]\n"));
    c.held = "file and folder";
  }),
  minimal((c) => {
    c.file("apm.yml", Buffer.from("name: demo-pack\nversion: \"1.2.0\"\nincludes: [agents]\ndependencies:\n  apm:\n    - acme/other\n"));
    c.file("agents", Buffer.from("a file named agents\n"));
    c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\ndependencies:\n  - name: other\n    deployed_files: [.apm/agents/a.md]\n"));
    c.options = { archive: true };
  }),
  // Explicit reads check every component under the project root for a symlink, not only the last.
  ...[
    "includes: [agents/link/secret.md]",
    "includes: [agents/link]",
    "includes: [agents/inner/secret.md]",
  ].map((line) => minimal((c) => {
    c.file("apm.yml", Buffer.from(`name: demo-pack\nversion: "1.2.0"\n${line}\n`));
    c.link("agents/link", "../../outside");
    c.file("docs/secret.md", Buffer.from("inside\n"));
    c.link("agents/inner", "../docs");
  })),
  ...[
    `deployed_files: [agents/link/secret.md]\n    deployed_file_hashes:\n      agents/link/secret.md: ${sha(Buffer.from("secret\n"))}`,
    "deployed_files: [agents/link/secret.md]",
    "deployed_files: [agents/inner/secret.md]",
    "deployed_files: [notes/secret.md]",
    "deployed_files: [../outside/secret.md]",
    "deployed_files: [../outside/missing.md]",
    "deployed_files: [agents/r.md, ./agents/r.md]",
  ].map((line) => minimal((c) => {
    c.file("apm.yml", Buffer.from("name: demo-pack\nversion: \"1.2.0\"\ndependencies:\n  apm:\n    - acme/other\n"));
    c.file("apm.lock.yaml", Buffer.from(`lockfile_version: "1"\ndependencies:\n  - name: other\n    ${line}\n`));
    c.file("agents/r.md", Buffer.from("R\n"));
    c.link("agents/link", "../../outside");
    c.file("docs/secret.md", Buffer.from("inside\n"));
    c.link("agents/inner", "../docs");
    c.link("notes", "../outside");
  })),
  minimal((c) => {
    c.file("ghsrc/plugin/plugin.json", Buffer.from(JSON.stringify({ name: "authored", version: "2.0.0" })));
    c.link(".github", "ghsrc");
  }),
  minimal((c) => {
    c.file("ghsrc/plugin.json", Buffer.from(JSON.stringify({ name: "authored", version: "2.0.0" })));
    c.dir(".claude-plugin");
    c.link(".cursor-plugin", "ghsrc");
  }),
  // A project root reached through a symlink still packs: `./` does not check the root itself.
  minimal((c) => {
    c.file("apm.yml", Buffer.from("name: demo-pack\nversion: \"1.2.0\"\nincludes: [docs/guide/intro.md, ./agents]\ndependencies:\n  apm:\n    - acme/other\n"));
    c.file("docs/guide/intro.md", Buffer.from("# Intro\n"));
    c.file("agents/r.md", Buffer.from("R\n"));
    c.file(".claude-plugin/plugin.json", Buffer.from(JSON.stringify({ name: "authored", version: "2.0.0" })));
    c.file(".mcp.json", Buffer.from(JSON.stringify({ mcpServers: { s: { command: "npx" } } })));
    c.file("apm.lock.yaml", Buffer.from("lockfile_version: \"1\"\ndependencies:\n  - name: other\n    deployed_files: [./agents/r.md, .apm/agents/a.md]\n"));
    c.root = "projlink";
    c.options = { dryRun: true };
  }),
];
for (const c of fixed) cases.push(run(c));

rmSync(base, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/pack.json", import.meta.url), `${JSON.stringify({ packedAt: new RealDate(FIXED).toISOString(), cases })}\n`);
const count = (f) => cases.filter(f).length;
console.log(`${cases.length} cases: ${count((c) => c.result)} packed (${count((c) => c.written)} written), ${count((c) => c.err)} errors, ${count((c) => c.held)} held`);
const names = {};
for (const c of cases) if (c.err) names[c.err.name] = (names[c.err.name] ?? 0) + 1;
console.log(names);
