// Records importApPackageFiles (src/services/agent-plugins/import.ts) for
// tests/import_fixtures.rs: after each import, the result or error, every library row and
// every file under HARNESSTAP_HOME. Run from the repo root under Node, not as root, umask 022:
//   TZ=UTC node --no-warnings --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-bundle-rs/tests/make-import-fixtures.mjs
import { lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import { createEnvironment } from "../../../src/models/environment.ts";
import { deletePlugin, getPluginByName, updatePluginPublishedIdentity } from "../../../src/models/plugin-model.ts";
import { importApPackageFiles } from "../../../src/services/agent-plugins/import.ts";
import { binary, cases, embed, manifest, pkg, skill } from "./package-cases.mjs";

if (process.env.TZ !== "UTC" || process.getuid() === 0) throw new Error("run with TZ=UTC, not as root");

const scenarios = [];
const scenario = (name, ...steps) => scenarios.push({ name, steps });
const load = (files, opts = {}, held) => ({ op: "import", files: Object.entries(files).map(([p, e]) => [p, e.encoding, e.content]), opts, ...(held ? { held } : {}) });
const write = (path, content) => ({ op: "write", path, content });
const link = (path, target) => ({ op: "link", path, target });
const folder = (path) => ({ op: "folder", path });
const remove = (path) => ({ op: "remove", path });
const drop = (name) => ({ op: "deletePlugin", name });
/** In catalog `acme/cat`, so a link finds it. */
const publish = (name) => ({ op: "publish", name });

for (const name of ["every field", "empty fields", "extension full", "extends", "fork ignores exclude", "foreign extensions", "skills", "renamed skills",
  "skipped skills", "mcp spec", "mcp legacy shape", "mcp extras", "native agents and commands", "native hooks", "markdown components", "TOML components",
  "claude config", "version \"v1.2.3\"", "version undefined", "sorted by UTF-16", "no manifest", "bad fields", "native agent with broken YAML", "minimal"]) {
  const found = cases.find((c) => c.name === name);
  if (!found || found.held) throw new Error(`no case ${name}`);
  scenario(name, load(found.files));
}

const ROOT = "cache/agent-plugins/demo/1.2.3";
const one = pkg({ "skills/a/SKILL.md": skill("a"), "agents/r.md": "Agent\n", "bin/tool": "#!/bin/sh\n", "data/x.bin": binary([0, 1, 255]) });
const named = (name, files = {}, ext = {}, fields = {}) => pkg(files, manifest({ name: "pkg", ...fields }, { sourceName: name, ...ext }));
const extending = (name, ref) => named(name, {}, { upstream: { kind: "extends", ref, version_at_link: "1.0.0" } });

scenario("as, catalog", load(one, { as: "Other", origin: "catalog" }));
scenario("no install", load({ ...one, ...embed("kid", named("kid")) }, { installPackage: false }));
scenario("install names", ...["😀a", "..", " spaced ", "__x", "é", "", "n".repeat(200), "a b"].map((as) => load(pkg(), { as })));
scenario("two names, one folder", load(one, { as: "a b" }), load(one, { as: "a_b" }));
scenario("the same name and version twice", load(one), load(one));
scenario("another version", load(one), load({ ...one, "plugin.json": pkg({}, manifest({ version: "2.0.0" }))["plugin.json"], "agents/r.md": pkg({ x: "Changed\n" }).x }));
scenario("import again after a delete", load(one), drop("demo"), load(one));
scenario("import again over the user's edit", load(one), drop("demo"), write(`${ROOT}/agents/r.md`, "mine"), load({ ...one, "agents/r.md": pkg({ x: "new" }).x }));
scenario("import again with the user's edit gone from the package", load(one), drop("demo"), write(`${ROOT}/agents/r.md`, "mine"), load(pkg({ "skills/a/SKILL.md": skill("a"), "bin/tool": "#!/bin/sh\n", "data/x.bin": binary([0, 1, 255]) })));
scenario("import again after files were removed", load(one), drop("demo"), remove(`${ROOT}/agents`), remove(`${ROOT}/bin`), load(pkg({ "skills/a/SKILL.md": skill("a"), "bin/tool": "#!/bin/sh\n", "data/x.bin": binary([0, 1, 255]) })));
scenario("an owned file would be replaced", load(one), drop("demo"), load({ ...one, "agents/r.md": pkg({ x: "new" }).x }, {}, "backup and replace"));
scenario("an owned file would be removed", load(one), drop("demo"), load(pkg({ "skills/a/SKILL.md": skill("a") }), {}, "backup and remove"));
scenario("files that are not ours", write(`${ROOT}/agents/r.md`, "theirs"), write(`${ROOT}/extra.txt`, "keep"), folder(`${ROOT}/bin/tool`), write("elsewhere", "e"), link(`${ROOT}/plugin.json`, "../../../../elsewhere"), load(one));
scenario("the install root is a file", write(ROOT, "a file"), load(one));
scenario("the install root is a link", folder("elsewhere"), link(ROOT, "../../../elsewhere"), load(one));
scenario("the install root is a dangling link", link(ROOT, "../nowhere"), load(one, {}, "dangling root"));
scenario("a linked folder under the install root", folder("elsewhere"), link(`${ROOT}/agents`, "../../../../elsewhere"), load(one, {}, "linked folder"));
scenario("a dangling link under the install root", link(`${ROOT}/plugin.json`, "../../../../nowhere"), load(one, {}, "dangling file"));
scenario("a file in the place of a folder", write(`${ROOT}/agents`, "a file"), load(one, {}, "mkdir fails"));
scenario("paths the install skips", load(pkg({ "a.x//b": "1", "./c.d": "2", "..e.f": "3", "g.h/../i": "4", "/j.k": "5", "l.m/.": "6", "n.o/..p": "7" })));
scenario("a path that is a file and a folder", load(pkg({ "z.y": "file", "z.y/w": "inside" }), {}, "mkdir fails after the first files"));
scenario("embedded packages", load({
  ...named("Root", { "skills/a/SKILL.md": skill("a") }, {
    dependencies: [{ name: "kid", constraint: "^1.0.0" }, { name: "kid@market", constraint: "*", source: "marketplace" }, { name: "other" }, { name: "kid" }],
    overrides: { versions: { kid: "1.0.0", 1: "x" }, resources: { "skill:a": "kid" } }, upstream: { kind: "extends", ref: "acme/cat/base@^1", version_at_link: "1.0.0" }, exclude: ["skill:z", "rule:b"],
  }),
  ...embed("kid", { ...extending("Kid", "acme/cat/kidbase@^1.0.0"), ...pkg({ "skills/a/SKILL.md": skill("a", "other body") }, manifest({ name: "kid" }, {
    sourceName: "Kid", upstream: { kind: "extends", ref: "acme/cat/kidbase@^1.0.0", version_at_link: "1.0.0" }, exclude: ["skill:z"] })), ...embed("grand", named("Grand")) }),
  ...embed("b", named("B")),
}, { as: "Renamed", origin: "catalog" }));
scenario("an embedded package already installed", load(named("Kid")), load({ ...one, ...embed("kid", named("Kid")) }, {}, "the root stays in the original"));
scenario("an embedded package that is invalid", load({ ...one, ...embed("kid", pkg({}, "{")) }, {}, "the root stays in the original"));
scenario("an embedded folder with no files", load({ ...one, "com.harnesstap/embedded/kid": pkg({ x: "x" }).x }, {}, "the root stays in the original"));
scenario("an embedded package with the root's folder", load({ ...named("a_b"), ...embed("kid", named("a b")) }, {}, "two plugins, one folder"));
scenario("extends itself", load(extending("base", "acme/cat/base@^1.0.0")));
scenario("extends in a circle", load(extending("one", "acme/cat/two@^1.0.0")), publish("one"), load(extending("two", "acme/cat/one@^1.0.0")));
scenario("extends an installed parent", load(named("base")), publish("base"), load(extending("child", "acme/cat/base@^1.0.0")));
scenario("default environment", { op: "environment", name: "Work" }, load(named("e1", {}, { defaultEnvironment: "Work" })), load(named("e2", {}, { defaultEnvironment: "Missing" })));
scenario("resources already in the library", load(named("r1", { "agents/r.md": "same", "agents/s.md": "old", "commands/c.md": "c" })), load(named("r2", { "agents/r.md": "same", "agents/s.md": "new" }, { harnessScopes: { "agent:r": ["cursor", "codex"] } })));
scenario("the same resource twice in a package", load(named("twice", { "agents/r.md": "one", "com.harnesstap/agents/r.md": "two" })));
scenario("long content", load(named("long", { "agents/l.md": "é".repeat(4096), "agents/m.md": "é".repeat(4097), "agents/w.md": "😀".repeat(2049) })));

const work = mkdtempSync(join(tmpdir(), "ht-pkg-import-"));
const rows = (home) => {
  const db = getDb();
  const tables = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all();
  const out = {};
  for (const { name } of tables) {
    const found = db.prepare(`SELECT * FROM "${name}"`).all();
    if (found.length > 0) out[name] = found.map((row) => Object.values(row));
  }
  return out;
};
const tree = (home) => {
  const out = [];
  const walk = (path) => {
    for (const name of readdirSync(join(home, path)).sort()) {
      const rel = path ? `${path}/${name}` : name;
      if (rel.startsWith("harnesstap.db")) continue;
      const stat = lstatSync(join(home, rel));
      const mode = (stat.mode & 0o7777).toString(8);
      if (stat.isSymbolicLink()) out.push([rel, "link", readlinkSync(join(home, rel))]);
      else if (stat.isDirectory()) { out.push([rel, "folder", mode]); walk(rel); }
      else out.push([rel, mode, readFileSync(join(home, rel)).toString("base64")]);
    }
  };
  walk("");
  return out;
};
/** ULIDs by order of appearance, and no clock. */
const plain = (value) => {
  const ids = new Map();
  return JSON.parse(JSON.stringify(value)
    .replace(/\b[0-7][0-9A-HJKMNP-TV-Z]{25}\b/g, (id) => ids.get(id) ?? ids.set(id, `#${ids.size}`).get(id))
    .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<time>"));
};

const out = scenarios.map(({ name, steps }, index) => {
  const home = join(work, String(index));
  mkdirSync(home);
  process.env.HARNESSTAP_HOME = home;
  initializeSchema(getDb());
  const done = steps.map((step) => {
    const at = join(home, step.path ?? "");
    switch (step.op) {
      case "write": mkdirSync(dirname(at), { recursive: true }); writeFileSync(at, step.content); return step;
      case "link": mkdirSync(dirname(at), { recursive: true }); symlinkSync(step.target, at); return step;
      case "folder": mkdirSync(at, { recursive: true }); return step;
      case "remove": rmSync(at, { recursive: true }); return step;
      case "deletePlugin": deletePlugin(getPluginByName(step.name).id); return step;
      case "publish": updatePluginPublishedIdentity(getPluginByName(step.name).id, { org_slug: "acme", catalog_slug: "cat" }); return step;
      case "environment": createEnvironment({ name: step.name }); return step;
      case "import": {
        if (step.held) return step;
        const files = Object.fromEntries(step.files.map(([p, encoding, content]) => [p, { encoding, content }]));
        let result;
        try { result = { plugin: importApPackageFiles(files, step.opts) }; } catch (error) { result = { error: error.message }; }
        return { ...step, after: plain({ ...result, rows: rows(home), tree: tree(home) }) };
      }
      default: throw new Error(step.op);
    }
  });
  closeDb();
  return { name, steps: done };
});
rmSync(work, { recursive: true });
writeFileSync(new URL("./fixtures/import.json", import.meta.url), `${JSON.stringify(out, null, 1)}\n`);
const imports = out.flatMap((s) => s.steps).filter((s) => s.op === "import");
console.log(`${out.length} scenarios, ${imports.length} imports, ${imports.filter((s) => s.after?.error).length} errors, ${imports.filter((s) => s.held).length} held`);
