// Records src/services/audit.ts for tests/audit_fixtures.rs: auditProject on generated project
// trees (hidden Unicode in the scanned sources, symlinks, apm.lock.yaml with deployed hashes and
// plugins in a real database, apm.yml, apm-policy.yml with executables.require) under every
// option, usage errors included, with the files each --strip rewrote. Paths read as [BASE].
// Run from the repository root under Node (the CLI's runtime), after `bun install`:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs \
//     rust/apm-rs/tests/make-audit-fixtures.ts
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, readdirSync, lstatSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import { auditProject, type AuditOptions } from "../../../src/services/audit.ts";

let seed = 0xa0d17;
const rnd = (n: number) => {
  seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
  return (seed >>> 8) % n;
};
const pick = <T>(a: readonly T[]): T => a[rnd(a.length)]!;
const some = <T>(a: readonly T[], max = 3): T[] => Array.from({ length: rnd(max + 1) }, () => pick(a));
const q = (v: unknown) => (v === null ? "NULL" : typeof v === "number" ? String(v) : `'${String(v).replaceAll("'", "''")}'`);

const BASE = "/tmp/ht-audit-fixture";
const ROOT = `${BASE}/project`;
const HOME = `${BASE}/home`;
const HT = `${HOME}/.harnesstap`;
mkdirSync(BASE, { recursive: true });
const REAL = realpathSync(BASE);
const norm = (s: string) => s.replaceAll(REAL, "[BASE]").replaceAll(BASE, "[BASE]");
const normDeep = (v: unknown): unknown => JSON.parse(norm(JSON.stringify(v ?? null)));

const HIDDEN = ["\u202E", "\u2066", "\u2069", "\u200B", "\u200D", "\u200C", "\uFEFF", "\u00AD", "\u{E0041}", "\u{E0001}",
  "\uFE0F", "\u{1F468}\u200D\u{1F469}", "\u2028", "\u00A0", "\u3000", "\u180E", "\u2060", "\u061C", "\u{E0100}", "\u034F"];
const text = () => {
  const parts: string[] = [];
  for (let k = rnd(6); k >= 0; k--) {
    parts.push(pick(["Plain line", "# Title", "x", "naïve café", "日本語", "", "  indent", "a\tb"]));
    if (rnd(3) === 0) parts.push(pick(HIDDEN));
    parts.push(pick(["\n", "\n", "\r\n", " "]));
  }
  return parts.join("");
};
const SOURCES = [".apm/agents/a.md", ".apm/agents/sub/deep.md", ".apm/skills/s/SKILL.md", ".apm/commands/c.md",
  ".apm/hooks/h.md", "agents/x.md", "agents/Y.md", "skills/y/SKILL.md", "commands/z.md", "hooks/notes.md",
  "AGENTS.md", "CLAUDE.md", "GEMINI.md", "docs/other.md", "deployed/.claude/agents/q.md", "deployed/10",
  "agents/é.md", "agents/e.md", "agents/Z.md", "agents/_.md"];

const sha = (content: string) => `sha256:${createHash("sha256").update(content.replace(/\r\n/g, "\n")).digest("hex")}`;

const POLICY = [
  () => undefined,
  () => undefined,
  () => `name: org\nenforcement: ${pick(["block", "warn", "off"])}\ndependencies:\n  deny: ["evil/*"]\n`,
  () => `name: org\nenforcement: ${pick(["block", "warn"])}\nmanifest:\n  content_types:\n    allow: [${some(["skills", "agents", "mcp"], 2).join(", ")}]\n`,
  () => `name: org\nenforcement: ${pick(["block", "warn", "off"])}\nexecutables:\n  require: [${some(["dep-p0", "dep-p1", "missing/x", "acme/tools"], 2).join(", ")}]\n`,
  () => `name: org\nenforcement: warn\nunknown_key: 1\nmcp:\n  allow: [${some(["srv-a", "srv-b"], 1).join(", ")}]\n`,
  () => "name: org\nextends: org/parent\nfetch_failure: block\n",
  () => "name: org\nextends: org/parent\n",
  () => "- 1\n",
  () => "name: [\n",
  () => "",
];
const APM = [
  () => undefined,
  () => "name: demo\nversion: 1.0.0\n",
  () => "name: demo\nversion: 1.0.0\n",
  () => undefined,
  () => `name: demo\nversion: 1.0.0\ndependencies:\n  apm: [${some(["acme/tools", "evil/x", "org/y"], 2).join(", ")}]\n${rnd(2) ? "  mcp:\n    - name: srv-a\n" : ""}`,
  () => "name: demo\nversion: 1.0.0\n",
  () => `name: demo\nversion: 1.0.0\ndependencies:\n  apm: [${some(["acme/tools", "evil/x"], 2).join(", ")}]\n`,
  () => `name: demo\nversion: 1.0.0\ndependencies:\n  apm: [${some(["acme/tools", "evil/x"], 2).join(", ")}]\n`,
  () => "name: demo\nversion: 1.0.0\npolicy: 5\n",
  () => "name: demo\nversion: 1.0.0\npolicy:\n  hash: nope\n",
  () => "name: demo\nversion: 1.0.0\npolicy:\n  hash: sha256:0000\n",
  () => "name: [\n",
];

type Entry = { path: string; kind: "file" | "dir" | "symlink"; content?: string; bytes?: number[]; target?: string };

function generate(): { entries: Entry[]; sql: string[] } {
  const entries: Entry[] = [];
  const add = (e: Entry) => entries.push(e);
  const contents = new Map<string, string>();
  for (const path of [...new Set(some(SOURCES, 7))]) {
    if (rnd(14) === 0) {
      add({ path, kind: "file", bytes: [0x61, 0xff, 0xfe, 0x0a, 0xe2, 0x80, 0xae, 0x62, 0xe2, 0x80] });
      continue;
    }
    const t = text();
    contents.set(path, t);
    add({ path, kind: "file", content: t });
  }
  switch (rnd(36)) {
    case 0: add({ path: "agents", kind: "symlink", target: "real-agents" }); add({ path: "real-agents/r.md", kind: "file", content: "r\u202E" }); break;
    case 1: add({ path: ".apm/agents/link.md", kind: "symlink", target: "../../outside.md" }); add({ path: "outside.md", kind: "file", content: "o" }); break;
    case 2: add({ path: "agents/link.md", kind: "symlink", target: "x.md" }); add({ path: "agents/x.md", kind: "file", content: "linked\u200B" }); break;
    case 3: add({ path: "agents/dangling.md", kind: "symlink", target: "nope.md" }); break;
    case 4: add({ path: "AGENTS.md", kind: "symlink", target: "docs/other.md" }); add({ path: "docs/other.md", kind: "file", content: "d" }); break;
    case 5: add({ path: "skills/loop", kind: "symlink", target: "." }); add({ path: "skills/k.md", kind: "file", content: "k" }); break;
    case 6: add({ path: "commands", kind: "file", content: "not a dir\u202E" }); break;
    // Overlay files the original's overlay read fails on (swallowed) and one the port cannot read.
    case 7: add({ path: ".apm/skills/b/SKILL.md", kind: "file", content: "---\na: [\n---\nbody\u200B\n" }); break;
    case 8: add({ path: ".apm/agents/js.md", kind: "file", content: "---javascript\n({ name: 'x' })\n---\nbody\n" }); break;
    default: break;
  }
  const apm = pick(APM)();
  const policy = pick(POLICY)();
  if (policy !== undefined) {
    const at = rnd(4) === 0 ? "policies/p.yml" : "apm-policy.yml";
    add({ path: at, kind: "file", content: policy });
    if (apm && rnd(3) === 0) {
      add({ path: "apm.yml", kind: "file", content: `name: demo\nversion: 1.0.0\npolicy:\n  hash: ${rnd(2) ? sha(policy).replace("sha256:", "sha256:") : "sha256:dead"}\n` });
    } else if (apm) {
      add({ path: "apm.yml", kind: "file", content: apm });
    }
  } else if (apm) {
    add({ path: "apm.yml", kind: "file", content: apm });
  }

  const sql: string[] = [];
  const pluginIds = Array.from({ length: rnd(3) }, (_, i) => `p${i}`);
  const T = "2026-01-01T00:00:00.000Z";
  let resourceNo = 0;
  for (const id of pluginIds) {
    sql.push(`INSERT INTO plugins (id, name, version, origin, origin_locator, created_at, updated_at) VALUES (${[
      id, `dep-${id}`, "1.0.0", "upstream", pick(["", "https://github.com/acme/tools.git", "acme/tools"]), T, T].map(q).join(", ")})`);
    for (let k = rnd(3); k > 0; k--) {
      const rid = `r${resourceNo++}`;
      const type = pick(["hook", "mcp_server", "skill"]);
      sql.push(`INSERT INTO resources (id, type, name, metadata, created_at, updated_at) VALUES (${[
        rid, type, `${type}-${rid}`, JSON.stringify(type === "mcp_server" ? { command: "npx" } : {}), T, T].map(q).join(", ")})`);
      sql.push(`INSERT INTO plugin_resources (plugin_id, resource_id) VALUES (${q(id)}, ${q(rid)})`);
    }
  }

  const lockKind = rnd(10);
  if (lockKind === 0) {
    add({ path: "apm.lock.yaml", kind: "file", content: pick(["lockfile_version: \"9\"\n", "- 1\n", "a: [\n"]) });
  } else if (lockKind > 3) {
    const hashes: string[] = [];
    for (const key of [...new Set(some([...contents.keys(), "deployed/gone.md", "../outside.md", "/abs.md", "deployed\\win.md", "10", "agents/link.md"], 5))]) {
      const c = contents.get(key);
      hashes.push(`  ${JSON.stringify(key)}: ${c !== undefined && rnd(4) ? sha(c) : pick(["sha256:bad", "SHA256:BAD", "x"])}`);
    }
    const plugins = [...new Set(some(["dep-p0", "dep-p1", "dep-p2"], 2))].map((name) => {
      const lines = [`  - name: ${name}`, `    version: "1.0.0"`];
      if (rnd(3) === 0) lines.push(`    exec_status: ${pick(["deployed", "denied", "gated_pending_approval"])}`);
      return lines.join("\n");
    });
    add({
      path: "apm.lock.yaml",
      kind: "file",
      content: `lockfile_version: "1"\nroot: demo\n${plugins.length ? `plugins:\n${plugins.join("\n")}` : "plugins: []"}\n` +
        (rnd(4) === 0 ? "mcp_servers:\n  - name: srv-b\n    command: npx\n" : "") +
        (hashes.length || rnd(2) ? `local_deployed_file_hashes:${hashes.length ? `\n${hashes.join("\n")}` : " {}"}\n` : ""),
    });
  }
  return { entries, sql };
}

function materialize(entries: Entry[]) {
  for (const e of entries) {
    const p = join(ROOT, e.path);
    mkdirSync(dirname(p), { recursive: true });
    if (e.kind === "dir") mkdirSync(p, { recursive: true });
    else if (e.kind === "symlink") { try { symlinkSync(e.target!, p); } catch {} }
    else { try { writeFileSync(p, e.bytes ? Buffer.from(e.bytes) : e.content!); } catch {} }
  }
}

/** Every regular file under ROOT, as bytes. */
function snapshot(dir = ROOT, out: Record<string, number[]> = {}): Record<string, number[]> {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    const st = lstatSync(p);
    if (st.isDirectory()) snapshot(p, out);
    else if (st.isFile()) out[p.slice(ROOT.length + 1)] = [...readFileSync(p)];
  }
  return out;
}

function options(): AuditOptions {
  const file = () => pick(["AGENTS.md", "agents/x.md", ".apm/agents/a.md", "../outside.md", `${ROOT}/CLAUDE.md`, "missing.md", "", "agents/link.md", "deployed/10", "agents"]);
  const policy = () => pick([undefined, undefined, "policies/p.yml", "missing.yml", "../outside.yml", "", "apm-policy.yml"]);
  switch (rnd(11)) {
    case 0: return {};
    case 1: return { ci: true, policy: policy() };
    case 2: return { ci: true, requirePolicy: true, policy: policy() };
    case 3: case 9: return { strip: true, policy: rnd(3) ? undefined : policy() };
    case 4: return { strip: true, dryRun: true };
    case 5: return { file: file() };
    case 6: return { file: file(), strip: true, dryRun: rnd(2) === 0 };
    case 7: return { policy: policy() };
    default: {
      const o: AuditOptions = {};
      if (rnd(2)) o.ci = true;
      if (rnd(2)) o.strip = true;
      if (rnd(2)) o.dryRun = true;
      if (rnd(3) === 0) o.file = file();
      if (rnd(3) === 0) o.requirePolicy = true;
      if (rnd(3) === 0) o.policy = policy();
      return o;
    }
  }
}

const cases: unknown[] = [];
for (let c = 0; c < 450; c++) {
  const { entries, sql } = generate();
  const runs: unknown[] = [];
  for (let r = 0; r < 3; r++) {
    closeDb();
    rmSync(BASE, { recursive: true, force: true });
    mkdirSync(ROOT, { recursive: true });
    mkdirSync(HT, { recursive: true });
    process.env.HOME = HOME;
    process.env.HARNESSTAP_HOME = HT;
    materialize(entries);
    initializeSchema(getDb());
    for (const s of sql) getDb().exec(s);
    process.chdir(ROOT);
    const o = options();
    const before = snapshot();
    let out: unknown;
    try {
      const result = auditProject({ ...o, projectRoot: ROOT });
      out = { ok: normDeep(result) };
    } catch (e) {
      out = { err: normDeep({ name: (e as Error).name, message: (e as Error).message }) };
    }
    closeDb();
    const after = snapshot();
    const written = Object.fromEntries(Object.entries(after).filter(([k, v]) => JSON.stringify(before[k]) !== JSON.stringify(v)));
    runs.push({ options: normDeep(o), ...out as object, written });
  }
  cases.push({ entries, sql, runs });
}
process.chdir("/");
closeDb();
rmSync(BASE, { recursive: true, force: true });

const out = new URL("./fixtures/audit.json", import.meta.url);
writeFileSync(out, `${JSON.stringify({ cases })}\n`);
const all = cases.flatMap((c) => (c as { runs: Array<{ err?: unknown }> }).runs);
console.log(`${cases.length} trees, ${all.length} runs, ${all.filter((r) => r.err).length} errors`);
