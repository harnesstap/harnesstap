// Records what the original's apm-graph.ts does, as fixtures for tests/fixtures.rs.
// Run from the repository root: bun rust/apm-import-rs/tests/make-fixtures.ts
//
// Same harness as rust/plugin-model-rs/tests/make-fixtures.ts: each scenario
// is a list of calls against a fresh database and a fresh folder under HOME,
// with the clock pinned per call. The git fetch (apm-git-resolve.ts) and the
// package import (apm-git-import.ts, which runs the scanner) are replaced
// (spyOn) by stand-ins that tests/fixtures.rs implements behind `ApmGraphHost`.
import { setSystemTime, spyOn } from "bun:test";
import { existsSync, lstatSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import * as model from "../../../src/models/plugin-model.ts";
import * as graph from "../../../src/services/apm-graph.ts";
import * as gitImport from "../../../src/services/apm-git-import.ts";
import * as gitResolve from "../../../src/services/apm-git-resolve.ts";
import { parseApmDependencyEntry } from "../../../src/services/apm-dependencies.ts";
import { readDeclaredLicense } from "../../../src/services/export/license.ts";
import * as containment from "../../../src/utils/path-containment.ts";

const HOME = "/tmp/ht-apm-import-fixture";
const BASE = Date.parse("2026-01-01T00:00:00.000Z");
type Op = { fn: string; args: unknown[] };

// --- The graph host stand-ins (mirrored in tests/fixtures.rs) ---
// A package's name is its NAME file; the import reads IMPORTNAME first, so a
// package can import under another name than the peek saw.
const hostLog: string[] = [];
const rel = (p: string) => (p.startsWith(`${HOME}/`) ? p.slice(HOME.length + 1) : p);
const readName = (root: string, file_ = "NAME"): string | undefined => {
  const file = join(root, file_);
  if (!existsSync(file) || !lstatSync(file).isFile()) return undefined;
  return readFileSync(file, "utf8").trim() || undefined;
};
const upsert = (name: string) => model.getPluginByName(name) ?? model.createPlugin({ name, version: "1.0.0" });
spyOn(gitResolve, "resolveAndFetchApmGitDependency").mockImplementation((async (
  dep: { name: string; originRef: string; ref?: string; path?: string },
  dir: string,
  opts: { update?: boolean; lock?: { root: string } },
) => {
  hostLog.push(`fetch:${dep.originRef}|${dep.path ?? ""}|${rel(dir)}|${opts.update ? 1 : 0}|${opts.lock ? opts.lock.root : "-"}`);
  if (dep.originRef.includes("boom")) throw new gitResolve.ApmGitResolveError(`git fetch failed for ${dep.originRef}`);
  return {
    name: dep.name,
    cloneUrl: dep.originRef,
    repoUrl: gitResolve.canonicalApmRepoUrl(dep.originRef),
    commit: "a".repeat(40),
    ...(dep.ref ? { resolvedRef: dep.ref } : {}),
    ...(dep.ref?.startsWith("v") ? { constraint: dep.ref, resolvedTag: dep.ref } : {}),
    ...(dep.path ? { virtualPath: dep.path } : {}),
    replayed: false,
    checkoutRoot: `${HOME}/co/${dep.name}`,
  };
}) as never);
spyOn(gitImport, "gitCheckoutPackageRoot").mockImplementation(((res: { virtualPath?: string }, root: string) => {
  hostLog.push(`root:${res.virtualPath ?? ""}`);
  return res.virtualPath ? `${root}/${res.virtualPath}` : root;
}) as never);
spyOn(gitImport, "peekApmPackageIdentity").mockImplementation(((root: string) => {
  hostLog.push(`peek:${rel(root)}`);
  const name = readName(root);
  return name ? { name } : {};
}) as never);
spyOn(gitImport, "importApmGitCheckout").mockImplementation((async (
  fetched: { name: string; virtualPath?: string; checkoutRoot: string } & Record<string, unknown>,
  root: string,
  opts: { allowEmpty?: boolean },
) => {
  hostLog.push(`importGit:${fetched.name}:${opts.allowEmpty === true}`);
  if (fetched.name.includes("noimport")) throw new Error(`cannot import ${fetched.name}`);
  const { checkoutRoot: _, ...resolution } = fetched;
  const at = fetched.virtualPath ? `${root}/${fetched.virtualPath}` : root;
  const name = readName(at, "IMPORTNAME") ?? readName(at) ?? fetched.name;
  return { plugin: upsert(name), resolution };
}) as never);
spyOn(gitImport, "importApmLocalPackage").mockImplementation((async (
  root: string,
  name: string,
  originRef: string,
  opts: { allowEmpty?: boolean },
) => {
  hostLog.push(`importLocal:${name}:${originRef}:${opts.allowEmpty === true}`);
  if (name.includes("noimport")) throw new Error(`cannot import ${name}`);
  return upsert(readName(root, "IMPORTNAME") ?? readName(root) ?? name);
}) as never);

const errorInfo = (e: unknown) => ({ name: (e as Error).name, message: (e as Error).message });

const fns: Record<string, (...args: never[]) => unknown> = {
  materialize: (async (root: string, entries: unknown[], options: { update?: boolean; harnesstapDir?: string } = {}) => {
    try {
      const config = { rootPath: `${HOME}/${root}`, apmDependencies: entries.map(parseApmDependencyEntry) };
      const r = await graph.materializeApmDependencyGraph(config as never, {
        ...(options.update ? { update: true } : {}),
        ...(options.harnesstapDir ? { harnesstapDir: `${HOME}/${options.harnesstapDir}` } : {}),
      });
      return { result: { imported: Object.fromEntries(r.imported), gitLocks: r.gitLocks } };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  identity: ((entry: unknown, root: string) => {
    try {
      return { result: graph.apmDependencyIdentity(parseApmDependencyEntry(entry), `${HOME}/${root}`) };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  gitDependencyKey: graph.gitDependencyKey,
  readDeclaredLicense: ((p: string) => readDeclaredLicense(p.startsWith("/") ? p : `${HOME}/${p}`) ?? null) as never,
  isContainedPath: containment.isContainedPath,
  hasParentTraversalSegment: containment.hasParentTraversalSegment,
  createPlugin: ((name: string, version: string) => model.createPlugin({ name, version })) as never,
  __hostLog: (() => hostLog.splice(0)) as never,
  __mkdir: ((p: string) => {
    mkdirSync(`${HOME}/${p}`, { recursive: true });
  }) as never,
  __writeFile: ((p: string, text: string) => {
    mkdirSync(dirname(`${HOME}/${p}`), { recursive: true });
    writeFileSync(`${HOME}/${p}`, text);
  }) as never,
  __symlink: ((target: string, p: string) => symlinkSync(target, `${HOME}/${p}`)) as never,
  __query: ((sql: string) => (getDb().prepare(sql).all() as Record<string, unknown>[]).map((row) => Object.values(row))) as never,
};

const scenarios: Array<{ name: string; ops: Op[] }> = [];
const W = (p: string, text: string): Op => ({ fn: "__writeFile", args: [p, text] });
const deps = (...entries: string[]) => `name: pkg\nversion: 1.0.0\ndependencies:\n  apm:\n${entries.map((e) => `    - ${JSON.stringify(e)}`).join("\n")}\n`;
const M = (root: string, entries: unknown[], options?: Record<string, unknown>): Op =>
  ({ fn: "materialize", args: options ? [root, entries, options] : [root, entries] });
const LOG: Op = { fn: "__hostLog", args: [] };
const DEPS: Op = { fn: "__query", args: ["SELECT p.name AS parent, r.name AS dep, r.metadata FROM plugin_resources pr JOIN plugins p ON p.id = pr.plugin_id JOIN resources r ON r.id = pr.resource_id WHERE r.type = 'plugin' ORDER BY p.name, r.name"] };

scenarios.push({
  name: "local packages",
  ops: [
    { fn: "__mkdir", args: ["proj"] },
    M("proj", []),
    W("proj/pkgs/a/apm.yml", deps("./c", `${HOME}/proj/pkgs/b`, "./c/", "./deep")),
    W("proj/pkgs/a/NAME", "alpha\n"),
    { fn: "__mkdir", args: ["proj/pkgs/b"] },
    W("proj/pkgs/a/c/apm.yml", "license: ' MIT '\n"),
    W("proj/pkgs/a/c/NAME", "cee"),
    W("proj/pkgs/a/deep/apm.yml", deps("./leaf", "named-lib")),
    { fn: "__mkdir", args: ["proj/pkgs/a/deep/leaf"] },
    { fn: "createPlugin", args: ["named-lib", "4.0.0"] },
    M("proj", ["./pkgs/a", "./pkgs/b", ".\\pkgs\\a\\c"]),
    LOG,
    DEPS,
    M("proj", ["./pkgs/a"]),
    LOG,
    // The second claimant of a name loses without being imported or linked.
    W("proj/pkgs/twin1/NAME", "same"),
    W("proj/pkgs/twin2/NAME", "same"),
    W("proj/pkgs/twins/apm.yml", deps(`${HOME}/proj/pkgs/twin1`, `${HOME}/proj/pkgs/twin2`)),
    M("proj", ["./pkgs/twins"]),
    LOG,
    DEPS,
    M("proj", ["./pkgs/twin2", "./pkgs/twin1"]),
    LOG,
    // The peek sees a free name, the import returns a claimed one.
    W("proj/pkgs/late/IMPORTNAME", "same"),
    M("proj", ["./pkgs/twin1", "./pkgs/late"]),
    LOG,
    DEPS,
  ],
});

scenarios.push({
  name: "local errors",
  ops: [
    { fn: "__mkdir", args: ["proj"] },
    M("proj", ["./nope"]),
    M("proj", ["../outside"]),
    M("proj", ["./a/../../x"]),
    W("home-pkg/NAME", "homey"),
    M("proj", ["~/home-pkg"]),
    M("proj", [`${HOME}/home-pkg/`]),
    LOG,
    W("proj/file-pkg", "not a folder"),
    M("proj", ["./file-pkg"]),
    { fn: "__mkdir", args: ["real"] },
    { fn: "__symlink", args: [`${HOME}/real`, "proj/link"] },
    M("proj", ["./link"]),
    W("proj/cyc/a/apm.yml", deps(`${HOME}/proj/cyc/b`)),
    W("proj/cyc/b/apm.yml", deps(`${HOME}/proj/cyc/a`)),
    M("proj", ["./cyc/b"]),
    W("proj/esc/apm.yml", deps("../a")),
    M("proj", ["./esc"]),
    M("proj", ["./cyc/a"]),
    LOG,
    // Invalid YAML is left out: the text after `Invalid YAML in <path>: ` is yaml-rs's.
    W("proj/notlist/apm.yml", "dependencies:\n  apm: 3\n"),
    M("proj", ["./notlist"]),
    W("proj/noimport/apm.yml", "name: x\n"),
    M("proj", ["./noimport"]),
    LOG,
  ],
});

scenarios.push({
  name: "library packages",
  ops: [
    { fn: "createPlugin", args: ["libx", "2.0.0"] },
    { fn: "createPlugin", args: ["n", "1.1.0"] },
    { fn: "createPlugin", args: ["mk", "3.0.0"] },
    W("proj/host/apm.yml", deps("libx", "o/c/n@1", "mk@market", "libx")),
    // Root library entries stay on the apply path.
    M("proj", ["libx", "o/c/n", "mk@market", "./host"]),
    LOG,
    DEPS,
    W("proj/host2/apm.yml", deps("nothere")),
    M("proj", ["./host2"]),
    W("proj/host3/apm.yml", deps("o/c/absent")),
    M("proj", ["./host3"]),
    W("proj/host4/NAME", "libx"),
    M("proj", ["./host4", "./host"]),
    LOG,
    // Found only by its apply selector.
    { fn: "createPlugin", args: ["o/c/q", "5.0.0"] },
    W("proj/host5/apm.yml", deps("o/c/q")),
    M("proj", ["./host5"]),
    DEPS,
  ],
});

const LOCK = "lockfile_version: '1'\nroot: proj-root\nresolved_at: '2026-01-01T00:00:00.000Z'\nplugins: []\n";
scenarios.push({
  name: "git packages",
  ops: [
    { fn: "createPlugin", args: ["libz", "0.3.0"] },
    W("co/repo/apm.yml", `license: Apache-2.0\n${deps("libz", "o/inner").split("\n").slice(2).join("\n")}`),
    W("co/inner/NAME", "inner-pkg"),
    W("co/mono/pkgs/x/apm.yml", "license: MIT\n"),
    W("co/mono/pkgs/x/NAME", "mono-x"),
    W("co/files/agents/a.agent.md", "# agent\n"),
    W("co/files/apm.yml", "license: ISC\n"),
    W("co/withjson/plugin.json", '{"license": "BSD-3-Clause"}'),
    { fn: "__mkdir", args: ["proj"] },
    M("proj", [
      "o/repo",
      { git: "https://h.com/o/mono.git", path: "pkgs/x", ref: "v1.2.0" },
      { git: "o/files", path: "agents/a.agent.md", ref: "main" },
      "https://h.com/o/withjson.git#v2",
    ]),
    LOG,
    DEPS,
    M("proj", ["o/repo", "https://github.com/o/repo.git"]),
    LOG,
    // An import under a claimed name records no git lock.
    W("co/late/IMPORTNAME", "repo"),
    M("proj", ["o/repo", "o/late"]),
    LOG,
    W("proj/apm.lock.yaml", LOCK),
    M("proj", ["o/repo"]),
    M("proj", ["o/repo"], { update: true }),
    M("proj", ["o/repo"], { harnesstapDir: "custom-dir" }),
    LOG,
    W("proj/apm.lock.yaml", "lockfile_version: '9'\n"),
    M("proj", ["o/repo"]),
    M("proj", ["o/repo"], { update: true }),
    LOG,
  ],
});

scenarios.push({
  name: "git errors",
  ops: [
    { fn: "__mkdir", args: ["proj"] },
    M("proj", ["o/boom"]),
    M("proj", ["o/absent"]),
    { fn: "__mkdir", args: ["co/noimport"] },
    M("proj", ["o/noimport"]),
    W("co/vfile/x.prompt.md", "p"),
    M("proj", [{ git: "o/vfile", path: "missing/dir" }]),
    M("proj", [{ git: "o/vfile", path: "x.prompt.md" }]),
    W("co/gcyc/apm.yml", deps("o/gcyc")),
    M("proj", ["o/gcyc"]),
    W("co/gl/apm.yml", deps("../escape")),
    M("proj", ["o/gl"]),
    LOG,
  ],
});

scenarios.push({
  name: "pure helpers",
  ops: [
    ...[["o", undefined], ["o", ""], ["o", "p/q"]].map(([o, p]) => ({ fn: "gitDependencyKey", args: p === undefined ? [o] : [o, p] })),
    ...["o/repo", "https://github.com/o/repo.git#v1", { git: "o/r", path: "sub" }, "o/c/n", "m@mk", "named", "./rel", "~/h", "~\\h\\i", ".\\w", "/abs/x/", "../up", "./a\\b"]
      .map((e) => ({ fn: "identity", args: [e, "proj"] })),
    { fn: "__mkdir", args: ["lic/both"] },
    W("lic/both/apm.yml", "license: '  '\n"),
    W("lic/both/plugin.json", '{"license": "MIT"}'),
    W("lic/yml/apm.yml", "license: 3\n"),
    W("lic/yml/plugin.json", '{"license": " GPL-2.0 "}'),
    W("lic/arr/apm.yml", "- license\n"),
    W("lic/badjson/plugin.json", "{nope"),
    W("lic/arrjson/plugin.json", '["MIT"]'),
    W("lic/file.txt", "x"),
    W("lic/apm.yml", "license: Unlicense\n"),
    ...["lic/both", "lic/yml", "lic/arr", "lic/badjson", "lic/arrjson", "lic/file.txt", "lic/missing", "lic"]
      .map((p) => ({ fn: "readDeclaredLicense", args: [p] })),
    ...[["/r", "a"], ["/r", "a/../b"], ["/r", "../a"], ["/r", "/abs"], ["/r", ""], ["/r", "."], ["/r", "..a"], ["/r", "a\\..\\b"], ["/r/", "./x"], ["r", "x"]]
      .map(([root, entry]) => ({ fn: "isContainedPath", args: [root, entry] })),
    ...["..", "a/..", "..x", "a\\..", "x"].map((e) => ({ fn: "hasParentTraversalSegment", args: [e] })),
  ],
});

function plain(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function dump(): Record<string, unknown[]> {
  const db = getDb();
  const out: Record<string, unknown[]> = {};
  const tables = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all() as Array<{ name: string }>;
  for (const { name } of tables) {
    if (name === "schema_version") continue;
    const rows = db.prepare(`SELECT * FROM "${name}" ORDER BY rowid`).all();
    if (rows.length > 0) out[name] = rows;
  }
  return out;
}

process.env.HARNESSTAP_HOME = HOME;
process.env.HOME = HOME;
const out: unknown[] = [];
for (const { name, ops } of scenarios) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(HOME, { recursive: true });
  initializeSchema(getDb());
  hostLog.length = 0;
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
  out.push({ name, calls, dump: dump() });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync("rust/apm-import-rs/tests/fixtures/apm-import.json", JSON.stringify({ home: HOME, scenarios: out }, null, 1) + "\n");
console.log(`${out.length} scenarios, ${(out as Array<{ calls: unknown[] }>).reduce((n, s) => n + s.calls.length, 0)} calls`);
