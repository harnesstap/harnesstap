// Records src/services/executable-trust.ts for tests/executable_trust_fixtures.rs: grant
// matching, grant parsing, the layered decision on generated contexts, and project trees
// (apm.yml, apm-policy.yml, the user config, apm.lock.yaml and a real plugin database) through
// buildExecutableTrustContext, installedTrustReports, findRequiredExecutableViolations and both
// grant writers. Paths under a tree read as [ROOT] and [HOME].
// Run from the repository root: bun rust/apm-rs/tests/make-executable-trust-fixtures.ts
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import * as model from "../../../src/models/plugin-model.ts";
import * as trust from "../../../src/services/executable-trust.ts";
import { readLockfile } from "../../../src/services/lockfile.ts";

let seed = 0x7ea57;
const rnd = (n: number) => {
  seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
  return (seed >>> 8) % n;
};
const pick = <T>(a: readonly T[]): T => a[rnd(a.length)]!;
const some = <T>(a: readonly T[], max = 3): T[] => Array.from({ length: rnd(max + 1) }, () => pick(a));
const err = (e: unknown) => ({ name: (e as Error).name, message: (e as Error).message });
const run = (f: () => unknown) => {
  try {
    const v = f();
    return { ok: v === undefined ? null : v };
  } catch (e) {
    return { err: err(e) };
  }
};
const q = (v: unknown) => (v === null ? "NULL" : typeof v === "number" ? String(v) : `'${String(v).replaceAll("'", "''")}'`);

const IDS = ["acme/tools", "Acme/Tools", "github.com/acme/tools", "https://github.com/acme/tools.git", "acme/tools#1.2.0",
  "tools", "tools#1.0.0", "localhost/a/b", "gitlab.com/g/s/p", "x.git", " acme/tools ", "#x", "a#b#c", "", "/",
  "acme//tools", "é/Ü", "A.GIT", "org/repo.GIT#v1", "acme/other", "Straße/x", "a.gıt", "dep-p0", "dep-p1#2.0.0"];
const PATTERNS = ["acme/*", "acme/**", "*", "**", "github.com/acme/*", "acme/tools", "ACME/TOOLS", "{acme,org}/*",
  "acme/tool?", "!acme/tools", "", " ", "*/tools", "dep-*", "tools", "acme/[a-t]*"];
const FLAGS = [true, false, "yes", 1, null];

// 1. Matching.
const strings = [...IDS];
for (let i = 0; i < 600; i++) strings.push(Array.from({ length: rnd(6) }, () => pick(["a", "/", "#", ".git", ".GIT", " ", "localhost", "x.y", "é", "Z"])).join(""));
const pure = strings.map((s) => ({ s, base: trust.grantKeyBase(s), ownerRepo: trust.ownerRepoFromIdentity(s) }));
const exact: unknown[] = [];
const glob: unknown[] = [];
for (let i = 0; i < 1500; i++) {
  const key = pick(strings);
  const ids = some(strings, 4);
  exact.push({ key, ids, ok: trust.exactGrantMatch(key, ids) });
  const pattern = pick(PATTERNS);
  glob.push({ pattern, ids, ...run(() => trust.globGrantMatch(pattern, ids)) });
}

// 2. Grant parsing.
function grants(): unknown {
  switch (rnd(8)) {
    case 0: return undefined;
    case 1: return null;
    case 2: return pick(["x", 3, ["a"], true]);
    default: {
      const out: Record<string, unknown> = {};
      for (let k = rnd(4); k > 0; k--) {
        const key = pick([...IDS.slice(0, 10), " padded ", "", "  ", "2", "10", "__proto__"]);
        if (key === "__proto__") {
          Object.defineProperty(out, key, { value: { hooks: true }, enumerable: true, configurable: true, writable: true });
          continue;
        }
        out[key] = rnd(8) === 0 ? pick(["x", 1, null, ["hooks"]]) : Object.fromEntries(
          some(["hooks", "bin", "mcp", "other"], 4).map((t) => [t, pick(FLAGS)]),
        );
      }
      return out;
    }
  }
}
function executables(): unknown {
  switch (rnd(7)) {
    case 0: return undefined;
    case 1: return null;
    case 2: return pick(["x", 3, ["a"]]);
    default: {
      const out: Record<string, unknown> = {};
      const allow = grants();
      const deny = grants();
      if (allow !== undefined) out.allow = allow;
      if (deny !== undefined) out.deny = deny;
      if (rnd(4) === 0) out.other = 1;
      return out;
    }
  }
}
const hasProto = (v: unknown): boolean => {
  if (v === null || typeof v !== "object") return false;
  for (const side of ["allow", "deny"]) {
    const g = (v as Record<string, unknown>)[side];
    if (g && typeof g === "object" && !Array.isArray(g) && Object.keys(g).some((k) => k.trim() === "__proto__")) return true;
  }
  return false;
};
const parse: unknown[] = [];
for (let i = 0; i < 1500; i++) {
  const value = executables();
  const encoded = value === undefined ? { undefined: true } : { value };
  parse.push({
    ...encoded,
    proto: hasProto(value),
    project: run(() => trust.parseProjectExecutables(value)),
    user: run(() => trust.parseUserExecutables(value)),
  });
}

// 3. Decisions on generated contexts (no __proto__ keys: parsing covers those).
const evaluate: unknown[] = [];
for (let i = 0; i < 2000; i++) {
  let project = executables();
  let user = executables();
  if (hasProto(project)) project = undefined;
  if (hasProto(user)) user = undefined;
  let projectParsed: trust.ProjectExecutables;
  let userParsed: trust.ExecGrantMap;
  try {
    projectParsed = trust.parseProjectExecutables(project);
    userParsed = trust.parseUserExecutables(user);
  } catch {
    continue;
  }
  const org = rnd(3) === 0 ? undefined : {
    present: true, nonEmpty: true, denyAll: rnd(6) === 0, deny: some(PATTERNS, 2), require: [],
    recommend: some(IDS, 2), enforce: [], warnings: [],
  };
  const context: trust.ExecutableTrustContext = {
    optedIn: true, warnings: [], ...(org ? { org } : {}),
    binDeployDenyAll: rnd(8) === 0, binDeployDeny: some(PATTERNS, 1), project: projectParsed, user: userParsed,
  };
  const identities = some(IDS, 4);
  evaluate.push({
    org: org ?? null, binDeployDenyAll: context.binDeployDenyAll, binDeployDeny: context.binDeployDeny,
    project: project === undefined ? { undefined: true } : { value: project },
    user: user === undefined ? { undefined: true } : { value: user },
    identities,
    decisions: trust.EXEC_TYPES.map((t) => ({ type: t, ...run(() => trust.evaluateExecutableType(context, identities, t)) })),
  });
}

// 4. Project trees.
const BASE = "/tmp/ht-trust-fixture";
const ROOT = `${BASE}/project`;
const HOME = `${BASE}/home`;
const HT = `${HOME}/.harnesstap`;
const norm = (s: string) => s.replaceAll(ROOT, "[ROOT]").replaceAll(HOME, "[HOME]");
const normDeep = (v: unknown): unknown => JSON.parse(norm(JSON.stringify(v ?? null)));

const grantYaml = () => {
  const lines: string[] = [];
  for (const side of ["allow", "deny"]) {
    if (rnd(2)) continue;
    lines.push(`  ${side}:`);
    const seen = new Set<string>();
    for (let k = rnd(3); k >= 0; k--) {
      const key = pick(["acme/tools", "Acme/Other", "dep-p0", "dep-p1", "github.com/acme/tools", "\"10\"", "tools#1.0.0"]);
      if (seen.has(key) && rnd(8) !== 0) continue;
      seen.add(key);
      const flags = [...new Set(some(["hooks", "bin", "mcp"], 3))].map((t) => `${t}: ${pick(["true", "false", "yes"])}`);
      lines.push(flags.length ? `    ${key}: { ${flags.join(", ")} }` : `    ${key}: ${pick(["{}", "null", "x"])}`);
    }
  }
  return lines.join("\n");
};
const APM = [
  () => undefined,
  () => "name: demo\nversion: 1.0.0\n",
  () => `name: demo\nversion: 1.0.0\nexecutables:\n${grantYaml()}\n`,
  () => `name: demo\nversion: 1.0.0\nexecutables:\n${grantYaml()}\n`,
  () => "name: demo\nexecutables:\n",
  () => "name: demo\nexecutables: [1]\n",
  () => "- 1\n",
  () => "",
  () => "name: demo # comment\nexecutables:\n  allow:\n    acme/tools: { hooks: true }\n",
  () => "base: &b { x: 1 }\nother: *b\nname: demo\n",
  () => "name: demo\nlimit: .inf\n",
  () => "name: [\n",
  () => "\"10\": ten\nname: demo\n\"2\": two\nexecutables:\n  allow:\n    \"3\": { mcp: true }\n",
];
const POLICY = [
  () => undefined,
  () => undefined,
  () => `name: org\nversion: 1.0.0\nexecutables:\n  deny: [${some(["\"acme/*\"", "\"dep-p1\"", "\"github.com/**\""], 2).join(", ")}]\n  require: [${some(["acme/tools", "dep-p0", "missing/x"], 2).join(", ")}]\n  recommend: [${some(["acme/tools", "dep-p0"], 2).join(", ")}]\n${rnd(4) === 0 ? "  deny_all: true\n" : ""}`,
  () => `name: org\nversion: 1.0.0\nbin_deploy:\n  deny: [${some(["\"dep-*\"", "\"acme/tools\""], 2).join(", ")}]\n`,
  () => "name: org\nversion: 1.0.0\nexecutables: 3\n",
  () => "name: org\nversion: 1.0.0\n",
  () => (rnd(4) === 0 ? "executables: [\n" : undefined),
];
const USER = [
  () => undefined,
  () => ({ name: "config.jsonc", text: `{\n  "executables": { "allow": { "acme/tools": { "hooks": true, "mcp": true } } }\n}\n` }),
  () => ({ name: "config.jsonc", text: `// user\n{ "executables": { "deny": { "dep-p0": { "bin": true } } }, "telemetry": false, }\n` }),
  () => ({ name: "config.json", text: `{"executables":{"allow":{"dep-p1":{"hooks":true,"bin":true}}},"n":1e3}` }),
  () => ({ name: "config.jsonc", text: "not json" }),
  () => ({ name: "config.jsonc", text: "[1, 2]" }),
  () => ({ name: "config.jsonc", text: `{"executables": {"allow": "x"}, "keep": [1, {"a": null}], "big": 12345678901234567890}` }),
];
const LOCATORS = ["", "", "https://github.com/acme/tools.git", "./local/p", "../outside", "/abs/missing", "acme/tools"];

const trees: unknown[] = [];
for (let c = 0; c < 400; c++) {
  closeDb();
  rmSync(BASE, { recursive: true, force: true });
  mkdirSync(ROOT, { recursive: true });
  mkdirSync(HT, { recursive: true });
  process.env.HOME = HOME;
  process.env.HARNESSTAP_HOME = HT;
  const files: Record<string, string | null> = {};
  const put = (path: string, text: string | null) => {
    files[path] = text;
    const abs = path.replace("[ROOT]", ROOT).replace("[HOME]", HOME);
    if (text === null) {
      mkdirSync(abs, { recursive: true });
    } else {
      mkdirSync(dirname(abs), { recursive: true });
      writeFileSync(abs, text);
    }
  };
  const apm = pick(APM)();
  if (apm !== undefined) put("[ROOT]/apm.yml", apm);
  const policy = pick(POLICY)();
  if (policy !== undefined) put("[ROOT]/apm-policy.yml", policy);
  const user = pick(USER)();
  if (user) put(`[HOME]/.harnesstap/${user.name}`, user.text);
  if (rnd(2)) put("[ROOT]/local/p/bin", null);

  initializeSchema(getDb());
  const db = getDb();
  const T = "2026-01-01T00:00:00.000Z";
  const pluginIds = Array.from({ length: rnd(3) }, (_, i) => `p${i}`);
  let resourceNo = 0;
  for (const id of pluginIds) {
    db.exec(`INSERT INTO plugins (id, name, version, origin, origin_locator, created_at, updated_at) VALUES (${[
      id, `dep-${id}`, pick(["1.0.0", "2.0.0"]), "upstream", pick(LOCATORS), T, T].map(q).join(", ")})`);
    for (let k = rnd(4); k > 0; k--) {
      const rid = `r${resourceNo++}`;
      const type = pick(["hook", "mcp_server", "mcp_server", "skill", "agent"]);
      const metadata = type === "mcp_server" ? pick([{}, { command: "npx" }, { url: "https://x" }, { command: "" }, { url: 0 }]) : {};
      db.exec(`INSERT INTO resources (id, type, name, metadata, created_at, updated_at) VALUES (${[
        rid, type, `${type}-${rid}`, JSON.stringify(metadata), T, T].map(q).join(", ")})`);
      model.addResourceToPlugin(id, rid);
    }
  }
  const dump = (table: string) => (db.prepare(`SELECT * FROM ${table}`).all() as Record<string, unknown>[])
    .map((row) => `INSERT INTO ${table} (${Object.keys(row).map((k) => `"${k}"`).join(", ")}) VALUES (${Object.values(row).map(q).join(", ")})`);
  const sql = [...dump("plugins"), ...dump("resources"), ...dump("plugin_resources")];

  if (rnd(4) !== 0) {
    const entries = Array.from({ length: rnd(4) }, () => {
      const name = pick(["dep-p0", "dep-p1", "dep-p2", "acme-tools"]);
      const lines = [`  - name: ${name}`, `    version: ${pick(["\"1.0.0\"", "\"2.0.0\"", "\"\""])}`];
      if (rnd(2)) lines.push(`    repo_url: ${pick(["https://github.com/acme/tools.git", "github.com/acme/other", "\"\"", "acme/tools"])}`);
      if (rnd(3) === 0) lines.push(`    exec_status: ${pick(["deployed", "denied", "gated_pending_approval", "absent", "bogus"])}`);
      return lines.join("\n");
    });
    put("[ROOT]/apm.lock.yaml", `lockfile_version: "1"\nroot: demo\n${entries.length ? `plugins:\n${entries.join("\n")}` : "plugins: []"}\n`);
  }

  process.chdir(ROOT);
  const calls: unknown[] = [];
  let context: trust.ExecutableTrustContext | undefined;
  const ctx = run(() => (context = trust.buildExecutableTrustContext({ projectRoot: ROOT, harnesstapDir: HT })));
  calls.push({ fn: "context", ...(ctx.err ? { err: normDeep(ctx.err) } : { ok: normDeep(ctx.ok) }) });
  if (context) {
    const c = context;
    let lock: ReturnType<typeof readLockfile>;
    const lockRead = run(() => (lock = readLockfile(ROOT)) ?? null);
    if (lockRead.err) {
      calls.push({ fn: "readLockfile", err: normDeep(lockRead.err) });
    } else {
      let reports: trust.PackageTrustReport[] = [];
      const r = run(() => (reports = trust.installedTrustReports(c, { ...(lock ? { lock } : {}) })));
      calls.push({ fn: "reports", ...(r.err ? { err: normDeep(r.err) } : { ok: normDeep(r.ok) }) });
      if (!r.err) {
        calls.push({
          fn: "violations",
          ok: trust.findRequiredExecutableViolations({ context: c, require: c.org?.require ?? [], ...(lock ? { lock } : {}), reports }),
        });
        calls.push({ fn: "pending", ok: trust.pendingRefs(reports), recommend: trust.recommendRefs(c.org) });
      }
    }
  }
  closeDb();
  const snapshot = () => ({
    apm: existsSync(`${ROOT}/apm.yml`) ? readFileSync(`${ROOT}/apm.yml`, "utf8") : null,
    jsonc: existsSync(`${HT}/config.jsonc`) ? readFileSync(`${HT}/config.jsonc`, "utf8") : null,
    json: existsSync(`${HT}/config.json`) ? readFileSync(`${HT}/config.json`, "utf8") : null,
  });
  const before = snapshot();
  const side = pick(["allow", "deny"] as const);
  const refs = some(["acme/tools", "dep-p0", "a b", "10", "2", "Acme/Tools", "x#1"], 3);
  if (rnd(10) === 0) refs.push("__proto__");
  const types = rnd(3) === 0 ? some(["hooks", "bin", "mcp"] as const, 2) : undefined;
  const writes: unknown[] = [];
  for (const target of ["project", "user"] as const) {
    const w = run(() => target === "project"
      ? trust.writeProjectExecutableGrant({ projectRoot: ROOT, side, refs, ...(types ? { types } : {}) })
      : trust.writeUserExecutableGrant({ side, refs, ...(types ? { types } : {}), harnesstapDir: HT }));
    writes.push({ target, ...(w.err ? { err: normDeep(w.err) } : {}), after: snapshot() });
    // Restore for the other writer.
    for (const [path, text] of [[`${ROOT}/apm.yml`, before.apm], [`${HT}/config.jsonc`, before.jsonc], [`${HT}/config.json`, before.json]] as const) {
      if (text === null) rmSync(path, { force: true });
      else writeFileSync(path, text);
    }
  }
  trees.push({ files, sql, calls, write: { side, refs, ...(types ? { types } : {}), before, results: writes } });
}
process.chdir("/");
closeDb();
rmSync(BASE, { recursive: true, force: true });

const out = new URL("./fixtures/executable-trust.json", import.meta.url);
writeFileSync(out, `${JSON.stringify({ pure, exact, glob, parse, evaluate, trees })}\n`);
console.log(`${pure.length} strings, ${exact.length} exact, ${glob.length} glob, ${parse.length} parses, ${evaluate.length} contexts, ${trees.length} trees`);
