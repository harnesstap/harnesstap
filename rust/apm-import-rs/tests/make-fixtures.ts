// Records what the original's apm-graph.ts and apm-git-import.ts do, as
// fixtures for tests/fixtures.rs.
// Run from the repository root: bun rust/apm-import-rs/tests/make-fixtures.ts
//
// Same harness as rust/plugin-model-rs/tests/make-fixtures.ts: each scenario
// is a list of calls against a fresh database and a fresh folder under HOME,
// with the clock pinned per call. The git fetch (apm-git-resolve.ts), the
// scanner (isPluginInstallRoot, scanPluginSource, persistPluginSourceScanResults),
// the MCP registry (resolveMcpDependencies) and two project-config-use.ts calls
// (importProjectConfigEnvironments, resolveProjectProfilePluginName) are
// replaced (spyOn) by stand-ins that tests/fixtures.rs implements behind
// `ApmGraphHost`, `PluginSourceScanner` and `ProjectPluginHost`.
import { setSystemTime, spyOn } from "bun:test";
import { existsSync, lstatSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import * as model from "../../../src/models/plugin-model.ts";
import * as graph from "../../../src/services/apm-graph.ts";
import * as gitImport from "../../../src/services/apm-git-import.ts";
import * as projectPlugin from "../../../src/services/apm-project-plugin.ts";
import * as mcpRegistry from "../../../src/services/mcp-registry-resolve.ts";
import * as projectUse from "../../../src/services/project-config-use.ts";
import { findProjectConfig, getProfileEntry } from "../../../src/services/project-config.ts";
import * as gitResolve from "../../../src/services/apm-git-resolve.ts";
import * as sourceImport from "../../../src/services/plugin-source-import.ts";
import * as scanner from "../../../src/services/scanner.ts";
import { parseApmDependencyEntry } from "../../../src/services/apm-dependencies.ts";
import { readDeclaredLicense } from "../../../src/services/export/license.ts";
import * as containment from "../../../src/utils/path-containment.ts";

const HOME = "/tmp/ht-apm-import-fixture";
const BASE = Date.parse("2026-01-01T00:00:00.000Z");
type Op = { fn: string; args: unknown[] };

// --- The host stand-ins (mirrored in tests/fixtures.rs) ---
// A folder with a SCANNED.json is a plugin install root; the scan returns what
// the file says (or throws when it has "boom").
const hostLog: string[] = [];
const rel = (p: string) => (p.startsWith(`${HOME}/`) ? p.slice(HOME.length + 1) : p);
type Scanned = { name?: string; version?: string; boom?: boolean; resources: Array<Record<string, unknown>> };
const readScanned = (root: string): Scanned => JSON.parse(readFileSync(join(root, "SCANNED.json"), "utf8")) as Scanned;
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
spyOn(sourceImport, "isPluginInstallRoot").mockImplementation(((root: string) => {
  hostLog.push(`installRoot:${rel(root)}`);
  return existsSync(join(root, "SCANNED.json"));
}) as never);
spyOn(sourceImport, "scanPluginSource").mockImplementation((async (root: string) => {
  hostLog.push(`scan:${rel(root)}`);
  const scanned = readScanned(root);
  if (scanned.boom) throw new Error(`scan failed for ${rel(root)}`);
  return [{ plugin_name: scanned.name, plugin_version: scanned.version, resources: scanned.resources }];
}) as never);
spyOn(scanner, "persistPluginSourceScanResults").mockImplementation(((scans: Array<{ resources: unknown[] }>) => {
  hostLog.push(`persist:${scans[0]!.resources.length}`);
  return { resources: scans[0]!.resources, snapshots: [] };
}) as never);

spyOn(mcpRegistry, "resolveMcpDependencies").mockImplementation((async (deps: Array<{ name: string; registryId?: string }>) => {
  hostLog.push(`mcp:${deps.map((d) => d.name).join(",")}`);
  if (deps.some((d) => d.name.includes("boom"))) throw new Error("registry unreachable");
  return deps.map((d) => ({ ...d, metadata: { server: d.name, ...(d.registryId ? { registry: d.registryId } : {}) } }));
}) as never);
spyOn(projectUse, "importProjectConfigEnvironments").mockImplementation((async (config: { environments: unknown[] }) => {
  hostLog.push(`envs:${config.environments.length}`);
}) as never);
spyOn(projectUse, "resolveProjectProfilePluginName").mockImplementation((async (
  _config: unknown,
  entry: { name: string; selector?: string; plugin?: string },
  options: { pull?: boolean; account?: string; baseUrl?: string },
) => {
  hostLog.push(`profile:${entry.name}|${options.pull}|${options.account ?? "-"}|${options.baseUrl ?? "-"}`);
  if (entry.name.includes("boom")) throw new Error(`cannot install ${entry.name}`);
  return entry.selector ?? `inline-${entry.plugin}`;
}) as never);

const errorInfo = (e: unknown) => ({ name: (e as Error).name, message: (e as Error).message });
const brief = (p: { id: string; name: string; version: string; description: string }) =>
  ({ id: p.id, name: p.name, version: p.version, description: p.description });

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
  importLocal: (async (root: string, fallback: string, originRef: string, allowEmpty: boolean) => {
    try {
      return { result: brief(await gitImport.importApmLocalPackage(`${HOME}/${root}`, fallback, originRef, { allowEmpty })) };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  importGit: (async (resolution: Record<string, unknown>, root: string, allowEmpty: boolean) => {
    try {
      const r = await gitImport.importApmGitCheckout(resolution as never, `${HOME}/${root}`, { allowEmpty });
      return { result: { plugin: brief(r.plugin), same: r.resolution === resolution } };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  resolveSelectors: (async (root: string, options: Record<string, unknown> = {}) => {
    try {
      const r = await projectPlugin.resolveApplySelectorsFromProjectManifest(`${HOME}/${root}`, options);
      return { result: r };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  projectPlugin: (async (root: string, imported: Array<[string, { name: string; version: string }]>) => {
    try {
      const config = findProjectConfig(`${HOME}/${root}`)!;
      return { result: await projectPlugin.materializeApmProjectPlugin(config, new Map(imported)) };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  allocateName: ((name: string) => projectPlugin.allocateApmProjectPluginName(name)) as never,
  expectedName: ((root: string, profile: string) => {
    try {
      const config = findProjectConfig(`${HOME}/${root}`)!;
      return { result: projectUse.resolveExpectedPluginName(config, getProfileEntry(config, profile)) };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  createTagged: ((name: string, version: string, tags: string[]) => brief(model.createPlugin({ name, version, tags }))) as never,
  peek: ((root: string) => {
    try {
      return { result: gitImport.peekApmPackageIdentity(`${HOME}/${root}`) };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  checkoutPackageRoot: ((resolution: Record<string, unknown>, root: string) => {
    try {
      return { result: rel(gitImport.gitCheckoutPackageRoot(resolution as never, `${HOME}/${root}`)) };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  assertCheckoutPathSafe: ((root: string, relative: string) => {
    try {
      return { result: rel(gitResolve.assertCheckoutPathSafe(`${HOME}/${root}`, relative)) };
    } catch (error) {
      return { error: errorInfo(error) };
    }
  }) as never,
  __hostLog: (() => hostLog.splice(0)) as never,
  __mkdir: ((p: string) => {
    mkdirSync(`${HOME}/${p}`, { recursive: true });
  }) as never,
  __writeFile: ((p: string, text: string) => {
    mkdirSync(dirname(`${HOME}/${p}`), { recursive: true });
    writeFileSync(`${HOME}/${p}`, text);
  }) as never,
  __symlink: ((target: string, p: string) => symlinkSync(target, `${HOME}/${p}`)) as never,
  __mkfifo: ((p: string) => {
    Bun.spawnSync(["mkfifo", `${HOME}/${p}`]);
  }) as never,
  __query: ((sql: string) => (getDb().prepare(sql).all() as Record<string, unknown>[]).map((row) => Object.values(row))) as never,
};

const scenarios: Array<{ name: string; ops: Op[] }> = [];
const W = (p: string, text: string): Op => ({ fn: "__writeFile", args: [p, text] });
// A package's identity is its apm.yml `name:`; one with no nested dependency
// needs a resource (a skill) to import.
const SK = (dir: string, skill: string): Op =>
  W(`${dir}/skills/${skill}/SKILL.md`, `---\nname: ${skill}\ndescription: ${skill} skill\n---\n# ${skill}\n`);
const NM = (dir: string, name: string, extra = ""): Op => W(`${dir}/apm.yml`, `name: ${name}\n${extra}`);
const SCAN = (dir: string, scanned: Record<string, unknown>): Op => W(`${dir}/SCANNED.json`, JSON.stringify(scanned));
const RES = (name: string, extra: Record<string, unknown> = {}) =>
  ({ type: "skill", name, description: `${name} scanned`, content: `# ${name}\n`, metadata: { k: 1 }, source: `skills/${name}/SKILL.md`, ...extra });
const deps = (...entries: string[]) => `version: 1.0.0\ndependencies:\n  apm:\n${entries.map((e) => `    - ${JSON.stringify(e)}`).join("\n")}\n`;
const M = (root: string, entries: unknown[], options?: Record<string, unknown>): Op =>
  ({ fn: "materialize", args: options ? [root, entries, options] : [root, entries] });
const LOG: Op = { fn: "__hostLog", args: [] };
const DEPS: Op = { fn: "__query", args: ["SELECT p.name AS parent, r.name AS dep, r.metadata FROM plugin_resources pr JOIN plugins p ON p.id = pr.plugin_id JOIN resources r ON r.id = pr.resource_id WHERE r.type = 'plugin' ORDER BY p.name, r.name"] };

scenarios.push({
  name: "local packages",
  ops: [
    { fn: "__mkdir", args: ["proj"] },
    M("proj", []),
    NM("proj/pkgs/a", "alpha", deps("./c", `${HOME}/proj/pkgs/b`, "./c/", "./deep")),
    SK("proj/pkgs/b", "bee-skill"),
    NM("proj/pkgs/a/c", "cee", "license: ' MIT '\n"),
    SK("proj/pkgs/a/c", "cee-skill"),
    W("proj/pkgs/a/deep/apm.yml", deps("./leaf", "named-lib")),
    SK("proj/pkgs/a/deep/leaf", "leaf-skill"),
    { fn: "createPlugin", args: ["named-lib", "4.0.0"] },
    M("proj", ["./pkgs/a", "./pkgs/b", ".\\pkgs\\a\\c"]),
    LOG,
    DEPS,
    M("proj", ["./pkgs/a"]),
    LOG,
    // The second claimant of a name loses without being imported or linked.
    NM("proj/pkgs/twin1", "same"),
    SK("proj/pkgs/twin1", "twin1-skill"),
    NM("proj/pkgs/twin2", "same"),
    SK("proj/pkgs/twin2", "twin2-skill"),
    W("proj/pkgs/twins/apm.yml", deps(`${HOME}/proj/pkgs/twin1`, `${HOME}/proj/pkgs/twin2`)),
    M("proj", ["./pkgs/twins"]),
    LOG,
    DEPS,
    M("proj", ["./pkgs/twin2", "./pkgs/twin1"]),
    LOG,
    // The peek sees a free name, the import returns a claimed one.
    SCAN("proj/pkgs/late", { name: "same", resources: [RES("late-skill")] }),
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
    NM("home-pkg", "homey"),
    SK("home-pkg", "homey-skill"),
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
    W("proj/badyml/apm.yml", "- x\n"),
    M("proj", ["./badyml"]),
    SK("proj/inlink", "inlink-skill"),
    { fn: "__symlink", args: [`${HOME}/real`, "proj/inlink/skills/linked"] },
    M("proj", ["./inlink"]),
    SCAN("proj/scanboom", { boom: true, resources: [] }),
    M("proj", ["./scanboom"]),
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
    NM("proj/host4", "libx"),
    SK("proj/host4", "host4-skill"),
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
    W("co/repo/apm.yml", `license: Apache-2.0\n${deps("libz", "o/inner").split("\n").slice(1).join("\n")}`),
    NM("co/inner", "inner-pkg"),
    SK("co/inner", "inner-skill"),
    NM("co/mono/pkgs/x", "mono-x", "license: MIT\n"),
    SK("co/mono/pkgs/x", "mono-skill"),
    W("co/files/agents/a.agent.md", "# agent\n"),
    W("co/files/apm.yml", "license: ISC\n"),
    W("co/withjson/plugin.json", '{"license": "BSD-3-Clause"}'),
    SK("co/withjson", "json-skill"),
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
    SCAN("co/late", { name: "repo", resources: [RES("late-git")] }),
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
    M("proj", [{ git: "o/vfile", path: "nope.agent.md" }]),
    { fn: "__mkdir", args: ["co/vfile/d.agent.md"] },
    M("proj", [{ git: "o/vfile", path: "d.agent.md" }]),
    W("co/gcyc/apm.yml", deps("o/gcyc")),
    M("proj", ["o/gcyc"]),
    W("co/gl/apm.yml", deps("../escape")),
    M("proj", ["o/gl"]),
    LOG,
  ],
});

const IL = (root: string, fallback: string, originRef: string, allowEmpty = false): Op =>
  ({ fn: "importLocal", args: [root, fallback, originRef, allowEmpty] });
const res = (name: string, extra: Record<string, unknown> = {}) =>
  ({ name, cloneUrl: `https://h.com/o/${name}.git`, repoUrl: `h.com/o/${name}`, commit: "b".repeat(40), replayed: false, ...extra });
const IG = (resolution: Record<string, unknown>, root: string, allowEmpty = false): Op =>
  ({ fn: "importGit", args: [resolution, root, allowEmpty] });
const ATTACHED: Op = { fn: "__query", args: ["SELECT p.name AS plugin, p.version AS version, r.type AS type, r.name AS name, r.namespace AS ns, r.description AS description, r.source AS source, r.origin_kind AS kind, r.origin_ref AS ref, pr.\"order\" AS ord FROM plugin_resources pr JOIN plugins p ON p.id = pr.plugin_id JOIN resources r ON r.id = pr.resource_id ORDER BY p.name, p.version, pr.\"order\""] };
const MD = (name: string, front: string, body = "# body\n") => `---\n${front}---\n${body}`;

scenarios.push({
  name: "import local",
  ops: [
    NM("il/a", " spaced ", "version: ' 2.0.0 '\n"),
    SK("il/a", "a-skill"),
    IL("il/a", "fb", "./a"),
    // Same type and name: the first position, the last value.
    W("il/dup/.apm/skills/s1/SKILL.md", MD("d", "name: dup\ndescription: first\n")),
    W("il/dup/.apm/skills/s2/SKILL.md", MD("d", "name: other\ndescription: o\n")),
    W("il/dup/skills/s3/SKILL.md", MD("d", "name: dup\ndescription: last\n")),
    IL("il/dup", "dupe", "./dup"),
    ATTACHED,
    // A second import replaces the attachments.
    W("il/dup/skills/s3/SKILL.md", MD("d", "name: third\ndescription: t\n")),
    IL("il/dup", "dupe", "./dup-again"),
    ATTACHED,
    { fn: "createPlugin", args: ["authored", "1.0.0"] },
    NM("il/auth", "authored"),
    SK("il/auth", "auth-skill"),
    IL("il/auth", "x", "./auth"),
    // Identity: .claude-plugin/plugin.json first, then apm.yml.
    W("il/pj/.claude-plugin/plugin.json", '{"name": " pj-name ", "version": "3.0.0"}'),
    NM("il/pj", "yml-name", "version: 9.9.9\n"),
    IL("il/pj", "x", "./pj", true),
    IL("il/pj", "x", "./pj"),
    W("il/pjbad/.claude-plugin/plugin.json", "{nope"),
    NM("il/pjbad", "from-yml"),
    IL("il/pjbad", "x", "./pjbad", true),
    W("il/pjarr/.claude-plugin/plugin.json", '["x"]'),
    NM("il/pjarr", "arr-yml"),
    IL("il/pjarr", "x", "./pjarr", true),
    W("il/pjblank/.claude-plugin/plugin.json", '{"name": "  ", "version": 2}'),
    NM("il/pjblank", "ignored"),
    IL("il/pjblank", "blank-fallback", "./pjblank", true),
    W("il/ymlnum/apm.yml", "name: 5\nversion: ''\n"),
    IL("il/ymlnum", "num-fallback", "./ymlnum", true),
    W("il/ymlbad/apm.yml", "- x\n"),
    SK("il/ymlbad", "ymlbad-skill"),
    IL("il/ymlbad", "x", "./ymlbad"),
    { fn: "__mkdir", args: ["il/empty"] },
    IL("il/empty", "x", "./empty"),
    IL("il/empty", "empty-ok", "./empty", true),
    // Symlinks anywhere in the package are refused; .git is skipped.
    { fn: "__mkdir", args: ["il/target"] },
    SK("il/top", "top-skill"),
    { fn: "__symlink", args: [`${HOME}/il/target`, "il/top/linked"] },
    IL("il/top", "x", "./top"),
    SK("il/deeplink", "deep-skill"),
    { fn: "__symlink", args: [`${HOME}/il/target`, "il/deeplink/skills/deep-skill/inner"] },
    IL("il/deeplink", "x", "./deeplink"),
    SK("il/gitlink", "git-skill"),
    { fn: "__symlink", args: [`${HOME}/il/target`, "il/gitlink/.git"] },
    IL("il/gitlink", "gitlink", "./gitlink"),
    SK("il/fifo", "fifo-skill"),
    { fn: "__mkfifo", args: ["il/fifo/pipe"] },
    IL("il/fifo", "x", "./fifo"),
    IL("il/missing", "x", "./missing"),
    W("il/afile", "x"),
    IL("il/afile", "x", "./afile"),
    { fn: "__symlink", args: [`${HOME}/il/a`, "il/rootlink"] },
    IL("il/rootlink", "x", "./rootlink"),
    // The scanner branch.
    SCAN("il/scanned", { name: "scanned-name", version: "4.0.0", resources: [RES("s-one"), RES("s-two", { namespace: "ns", type: "command" })] }),
    NM("il/scanned", "yml-ignored", "version: 0.0.1\n"),
    IL("il/scanned", "x", "./scanned"),
    SCAN("il/scanblank", { name: "", resources: [] }),
    NM("il/scanblank", "blank-yml", "version: 1.2.3\n"),
    IL("il/scanblank", "x", "./scanblank"),
    SCAN("il/scanboom", { boom: true, resources: [] }),
    IL("il/scanboom", "x", "./scanboom"),
    ATTACHED,
    LOG,
  ],
});

scenarios.push({
  name: "import git",
  ops: [
    SK("gi/plain", "plain-skill"),
    IG(res("plain", { resolvedRef: "main" }), "gi/plain"),
    IG(res("plain", { commit: "c".repeat(40) }), "gi/plain"),
    { fn: "createPlugin", args: ["gauth", "bbbbbbbbbbbb"] },
    SK("gi/gauth", "gauth-skill"),
    IG(res("gauth"), "gi/gauth"),
    NM("gi/mono/pkgs/x", "mono-x", "version: 0.1.0\n"),
    SK("gi/mono/pkgs/x", "x-skill"),
    IG(res("mono", { virtualPath: "pkgs/x" }), "gi/mono"),
    IG(res("mono", { virtualPath: "./pkgs/x/" }), "gi/mono"),
    IG(res("mono", { virtualPath: "pkgs\\x" }), "gi/mono"),
    IG(res("mono", { virtualPath: "pkgs/none" }), "gi/mono"),
    IG(res("mono", { virtualPath: "../x" }), "gi/mono"),
    IG(res("mono", { virtualPath: "." }), "gi/mono"),
    { fn: "__symlink", args: [`${HOME}/gi/mono/pkgs/x`, "gi/mono/pkgs/lx"] },
    IG(res("mono", { virtualPath: "pkgs/lx" }), "gi/mono"),
    W("gi/mono/pkgs/f", "file"),
    IG(res("mono", { virtualPath: "pkgs/f" }), "gi/mono"),
    // Virtual files.
    W("gi/vf/a.agent.md", MD("a", "name: ' Named '\ndescription: desc\n", "agent body\n")),
    W("gi/vf/sub/b.prompt.md", "no front matter\n"),
    W("gi/vf/c.instructions.md", MD("c", "name: '  '\ndescription: 3\n")),
    W("gi/vf/D.AGENT.MD", MD("d", "- listed\n")),
    W("gi/vf/e.Prompt.md", MD("e", "name: 7\n")),
    ...["a.agent.md", "sub/b.prompt.md", "./c.instructions.md", "D.AGENT.MD", "e.Prompt.md"]
      .map((virtualPath) => IG(res("vf", { virtualPath }), "gi/vf")),
    IG(res("vf", { virtualPath: "nope.agent.md" }), "gi/vf"),
    { fn: "__mkdir", args: ["gi/vf/dir.agent.md"] },
    IG(res("vf", { virtualPath: "dir.agent.md" }), "gi/vf"),
    { fn: "__symlink", args: [`${HOME}/gi/vf/a.agent.md`, "gi/vf/l.agent.md"] },
    IG(res("vf", { virtualPath: "l.agent.md" }), "gi/vf"),
    IG(res("vf", { virtualPath: "../up.agent.md" }), "gi/vf"),
    // Checkout roots.
    IG(res("gone"), "gi/gone"),
    IG(res("gone", { virtualPath: "" }), "gi/gone"),
    { fn: "__symlink", args: [`${HOME}/gi/plain`, "gi/rootlink"] },
    IG(res("rootlink"), "gi/rootlink"),
    W("gi/rootfile", "x"),
    IG(res("rootfile", { virtualPath: "" }), "gi/rootfile"),
    { fn: "__mkdir", args: ["gi/empty"] },
    IG(res("empty"), "gi/empty"),
    IG(res("empty"), "gi/empty", true),
    W("gi/emptyyml/apm.yml", "version: 2.0.0\n"),
    IG(res("emptyyml"), "gi/emptyyml", true),
    SCAN("gi/scanned", { name: "git-scanned", version: "5.0.0", resources: [RES("gs")] }),
    NM("gi/scanned", "yml-n", "version: 0.0.9\n"),
    IG(res("scanned"), "gi/scanned"),
    SCAN("gi/scanned2", { resources: [RES("gs2")] }),
    NM("gi/scanned2", "scan-yml"),
    IG(res("scanned2"), "gi/scanned2"),
    ATTACHED,
    LOG,
  ],
});

scenarios.push({
  name: "peek and roots",
  ops: [
    { fn: "peek", args: ["pk/none"] },
    { fn: "__mkdir", args: ["pk/dir/apm.yml"] },
    { fn: "peek", args: ["pk/dir"] },
    W("pk/both/.claude-plugin/plugin.json", '{"version": " 1.0 "}'),
    NM("pk/both", "not-read"),
    { fn: "peek", args: ["pk/both"] },
    W("pk/str/.claude-plugin/plugin.json", '"just a string"'),
    W("pk/str/apm.yml", "name: ' from-yml '\nversion: 1\n"),
    { fn: "peek", args: ["pk/str"] },
    W("pk/target/plugin.json", '{"name": "linked"}'),
    { fn: "__mkdir", args: ["pk/linked/.claude-plugin"] },
    { fn: "__symlink", args: [`${HOME}/pk/target/plugin.json`, "pk/linked/.claude-plugin/plugin.json"] },
    { fn: "peek", args: ["pk/linked"] },
    W("pk/scalar/apm.yml", "just text\n"),
    { fn: "peek", args: ["pk/scalar"] },
    ...[{}, { virtualPath: "" }, { virtualPath: "a.agent.md" }, { virtualPath: "missing" }, { virtualPath: "sub" }, { virtualPath: "../sub" }]
      .map((extra) => ({ fn: "checkoutPackageRoot", args: [res("r", extra), "pk/co"] })),
    { fn: "__mkdir", args: ["pk/co/sub"] },
    { fn: "checkoutPackageRoot", args: [res("r", { virtualPath: "sub" }), "pk/co"] },
    { fn: "checkoutPackageRoot", args: [res("r", { virtualPath: "./sub/./" }), "pk/co"] },
    ...["sub", "", ".", "/abs", "a/../sub", "sub/../../x", "nothere"]
      .map((relative) => ({ fn: "assertCheckoutPathSafe", args: ["pk/co", relative] })),
  ],
});

const RS = (root: string, options?: Record<string, unknown>): Op =>
  ({ fn: "resolveSelectors", args: options ? [root, options] : [root] });
const PROJ_ATTACHED: Op = { fn: "__query", args: ["SELECT p.name AS plugin, r.type AS type, r.name AS name, r.namespace AS ns, r.description AS description, r.content AS content, r.metadata AS metadata, r.source AS source, r.origin_kind AS kind, r.origin_ref AS ref FROM plugin_resources pr JOIN plugins p ON p.id = pr.plugin_id JOIN resources r ON r.id = pr.resource_id ORDER BY p.name, pr.\"order\""] };

scenarios.push({
  name: "project plugin",
  ops: [
    { fn: "__mkdir", args: ["empty"] },
    RS("empty"),
    // Dependencies of every kind, MCP servers and .apm/ primitives.
    { fn: "createPlugin", args: ["libx", "2.0.0"] },
    { fn: "createPlugin", args: ["n", "1.1.0"] },
    SK("p1/pkgs/loc", "loc-skill"),
    SK("co/remote", "remote-skill"),
    W("p1/apm.yml", [
      "name: proj-one",
      "version: 3.1.0",
      "description: The first project",
      "dependencies:",
      "  apm:",
      "    - ./pkgs/loc",
      "    - o/remote",
      "    - libx",
      "    - o/c/n@1",
      "  mcp:",
      "    - io.github.o/server-a",
      "    - name: local-srv",
      "      registry: false",
      "      command: run",
      "    - name: named-srv",
      "",
    ].join("\n")),
    W("p1/.apm/agents/helper.agent.md", "---\nname: helper\ndescription: Helps\nwhen: 2024-01-02\n---\nHelp body\n"),
    W("p1/.apm/instructions/style.instructions.md", "---\napplyTo: '**/*.ts'\n---\nUse tabs\n"),
    RS("p1"),
    LOG,
    PROJ_ATTACHED,
    DEPS,
    // Again: the same plugin, its attachments replaced.
    RS("p1", { update: true, dryRun: true }),
    LOG,
    PROJ_ATTACHED,
    // A profile plugin of the preferred name moves the project plugin aside.
    { fn: "createTagged", args: ["apm-project", "1.0.0", ["profile"]] },
    { fn: "allocateName", args: ["apm-project"] },
    { fn: "allocateName", args: ["libx"] },
    { fn: "allocateName", args: ["nothing"] },
    W("p2/apm.yml", "name: p2\nversion: 1.0.0\ndependencies:\n  apm:\n    - libx@2.0.0\n    - marketplace: mk\n      name: mkp\n      version: 1.5.0\n    - id: libx\n      version: 2.0.0\n"),
    RS("p2"),
    LOG,
    DEPS,
    // Only .apm/ primitives.
    W("p4/apm.yml", "name: p4\nversion: 1.0.0\n"),
    W("p4/.apm/agents/solo.agent.md", "---\nname: solo\n---\nSolo\n"),
    RS("p4"),
    // A subpath dependency imported under its bare repository key.
    W("p5/apm.yml", "name: p5\nversion: 1.0.0\ndependencies:\n  apm:\n    - git: o/r\n      path: sub\n"),
    { fn: "projectPlugin", args: ["p5", [["https://github.com/o/r.git", { name: "rr", version: "2.0.0" }]]] },
    // Dependencies that were not materialized.
    { fn: "projectPlugin", args: ["p1", []] },
    { fn: "projectPlugin", args: ["p1", [["./pkgs/loc", { name: "loc", version: "1.0.0" }], ["https://github.com/o/remote.git", { name: "remote", version: "9.9.9" }]]] },
    LOG,
    W("p3/apm.yml", "name: p3\nversion: 1.0.0\ndependencies:\n  mcp:\n    - name: boom-srv\n"),
    RS("p3"),
    LOG,
    PROJ_ATTACHED,
  ],
});

scenarios.push({
  name: "project profiles",
  ops: [
    { fn: "createPlugin", args: ["cat-plugin", "1.0.0"] },
    W("q1/apm.yml", [
      "name: q1",
      "version: 1.0.0",
      "default_profile: work",
      "profiles:",
      "  - name: work",
      "    source: catalog",
      "    selector: org/cat/cat-plugin@1.0.0",
      "  - name: mine",
      "    source: local",
      "  - name: inl",
      "    source: inline",
      "    plugin: inline-key",
      "  - name: boom-profile",
      "    source: local",
      "environments:",
      "  dev:",
      "    values:",
      "      A: '1'",
      "",
    ].join("\n")),
    RS("q1"),
    RS("q1", { dryRun: true }),
    RS("q1", { pull: false, account: "acct", baseUrl: "https://b" }),
    ...["work", "mine", "inl", "nope"].map((p) => ({ fn: "expectedName", args: ["q1", p] })),
    LOG,
    // A default profile next to installables becomes a dependency of the project plugin.
    { fn: "createPlugin", args: ["org/cat/cat-plugin", "1.0.0"] },
    W("q2/apm.yml", "name: q2\nversion: 1.0.0\ndefault_profile: work\nprofiles:\n  - name: work\n    source: local\n    selector: cat-plugin\ndependencies:\n  apm:\n    - cat-plugin\n"),
    RS("q2"),
    W("q2b/apm.yml", "name: cat-plugin\nversion: 1.0.0\ndefault_profile: work\nprofiles:\n  - name: work\n    source: local\n    selector: cat-plugin\ndependencies:\n  apm:\n    - org/cat/cat-plugin\n"),
    RS("q2b"),
    DEPS,
    // Now the full selector names an existing plugin.
    { fn: "expectedName", args: ["q1", "work"] },
    W("q3/apm.yml", "name: q3\nversion: 1.0.0\ndefault_profile: boom-p\nprofiles:\n  - name: boom-p\n    source: local\n"),
    RS("q3"),
    RS("q3", { dryRun: true }),
    W("q4/apm.yml", "name: q4\nversion: 1.0.0\ndefault_profile: missing\nprofiles:\n  - name: other\n    source: local\n"),
    RS("q4"),
    // One profile and nothing else: its expected name, even without dryRun.
    W("q5/apm.yml", "name: q5\nversion: 1.0.0\nprofiles:\n  - name: solo\n    source: inline\n    plugin: solo-key\nplugins:\n  - name: solo-key\n"),
    RS("q5"),
    W("q6/apm.yml", "name: q6\nversion: 1.0.0\nprofiles:\n  - name: a\n    source: local\n  - name: b\n    source: local\n"),
    RS("q6"),
    W("q7/apm.yml", "name: q7\nversion: 1.0.0\nprofiles:\n  - name: c\n    source: catalog\n    selector: o/c/plug\ndependencies:\n  apm:\n    - libnone\n"),
    RS("q7"),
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
