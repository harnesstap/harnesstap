// Records profileOwnedPaths (src/services/profile-untracked-resources.ts) for
// tests/profile_owned_paths_fixtures.rs: one library (profiles that stack a nested plugin through a
// subset-scoped ref, a default environment, a published dependency, a missing dependency, a
// Claude config, a marketplace pin, an MCP server, a plugin not tagged `profile`), each selector
// over harness lists and both targets.
// profileOwnedPaths is not exported: a Bun loader plugin appends an `export` line to that module as
// it loads; the source on disk is not changed.
// Run from the repository root: bun rust/serializers-rs/tests/make-profile-owned-paths-fixtures.ts
import { plugin } from "bun";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";

plugin({
  name: "export-profile-owned-paths",
  setup(build) {
    build.onLoad({ filter: /src\/services\/profile-untracked-resources\.ts$/ }, (args) => ({
      contents: `${readFileSync(args.path, "utf8")}\nexport { profileOwnedPaths };\n`,
      loader: "ts",
    }));
  },
});

const HOME = "/tmp/ht-profile-owned-paths-fixture";
const PROJECT = `${HOME}/proj`;
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = `${HOME}/.harnesstap`;

const { closeDb, getDb } = await import("../../../src/db/connection.ts");
const { initializeSchema } = await import("../../../src/db/schema.ts");
const { profileOwnedPaths } = (await import("../../../src/services/profile-untracked-resources.ts")) as unknown as {
  profileOwnedPaths: (selector: string, root: string, platforms: string[], target: "global" | "project") => Promise<Set<string>>;
};

const T = "2026-01-01T00:00:00.000Z";
const q = (v: string) => `'${v.replaceAll("'", "''")}'`;
const plugins: Array<[string, string, string, Record<string, string>]> = [
  ["P01", "work", "1.0.0", { tags: '["profile"]' }],
  ["P02", "work", "2.0.0", { tags: '["profile"]' }],
  ["P03", "kid", "1.0.0", { default_environment_id: "env1" }],
  ["P04", "thing", "1.0.0", { org_slug: "acme", catalog_slug: "cat" }],
  ["P05", "solo", "1.0.0", { tags: '["profile","team"]' }],
  ["P06", "notprof", "1.0.0", { tags: '["team"]' }],
  ["P07", "broken", "1.0.0", { tags: '["profile"]' }],
  ["P08", "cfg", "1.0.0", { tags: '["profile"]', claude_config: '{"plugins":[{"id":"x@m","version":"1","enabled":true}]}' }],
  ["P09", "stackonly", "1.0.0", { tags: '["profile"]' }],
  ["P10", "mcp", "1.0.0", { tags: '["profile"]' }],
  ["P11", "pinned", "1.0.0", { tags: '["profile"]' }],
];
const resources: Array<[string, string, string, string, string, string, string]> = [
  // id, type, name, namespace, metadata, content, origin_ref
  ["R01", "skill", "review", "", "{}", "---\nname: review\ndescription: Review code\n---\nReview it.\n", ""],
  ["R02", "rule", "style", "", '{"globs":[],"always_apply":true}', "Use tabs.\n", ""],
  ["R03", "agent", "helper", "", "{}", "---\nname: helper\ndescription: Helps\n---\nHelp.\n", ""],
  ["R04", "command", "deploy", "", "{}", "Deploy it.\n", ""],
  ["R05", "mcp_server", "db", "", '{"command":"npx","args":["-y","db"]}', "", ""],
  ["R06", "rule", "style", "env", '{"globs":["*.ts"],"always_apply":false}', "Env style.\n", ""],
  ["R07", "skill", "kidskill", "", "{}", "---\nname: kidskill\ndescription: Kid\n---\nKid.\n", ""],
  ["R08", "agent", "pub", "", "{}", "---\nname: pub\ndescription: Published\n---\nPub.\n", ""],
  ["R09", "instruction", "agents", "", "{}", "# Shared\n", ""],
  ["R10", "plugin", "kid", "", '{"source_kind":"local","version_constraint":"latest"}', "", ""],
  ["R11", "plugin", "thing", "", '{"source_kind":"catalog","version_constraint":"1.0.0"}', "", "acme/cat/thing"],
  ["R12", "plugin", "ghost", "", '{"source_kind":"local"}', "", ""],
  ["R13", "plugin", "tool", "", '{"source_kind":"marketplace","version_constraint":"^2"}', "", "tool@mk"],
  ["R14", "skill", "solo", "", "{}", "---\nname: solo\ndescription: Solo\n---\nSolo.\n", ""],
];
const attach: Array<[string, string, string | null]> = [
  ["P02", "R01", null],
  ["P02", "R02", null],
  ["P02", "R03", '{"kind":"subset","harnesses":["claude-code","codex"]}'],
  ["P02", "R04", null],
  ["P02", "R09", null],
  ["P02", "R10", '{"kind":"subset","harnesses":["cursor","claude-code"]}'],
  ["P01", "R14", null],
  ["P03", "R07", null],
  ["P03", "R11", null],
  ["P04", "R08", null],
  ["P05", "R14", null],
  ["P06", "R01", null],
  ["P07", "R01", null],
  ["P07", "R12", null],
  ["P08", "R01", null],
  ["P09", "R10", null],
  ["P10", "R05", null],
  ["P10", "R02", null],
  ["P11", "R13", null],
  ["P11", "R14", null],
];
const SEED = [
  `INSERT INTO environments (id, name, created_at, updated_at) VALUES ('env1', 'one', '${T}', '${T}');`,
  ...plugins.map(([id, name, version, extra]) => {
    const cols = ["id", "name", "version", "created_at", "updated_at", ...Object.keys(extra)];
    const vals = [id, name, version, T, T, ...Object.values(extra)].map(q);
    return `INSERT INTO plugins (${cols.join(", ")}) VALUES (${vals.join(", ")});`;
  }),
  ...resources.map((r) => {
    const [id, type, name, ns, meta, content, origin] = r;
    return `INSERT INTO resources (id, type, name, namespace, metadata, content, origin_ref, created_at, updated_at) VALUES (${[id, type, name, ns, meta, content, origin, T, T].map(q).join(", ")});`;
  }),
  ...attach.map(([p, r, scope], order) =>
    scope === null
      ? `INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES (${q(p)}, ${q(r)}, ${order});`
      : `INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES (${q(p)}, ${q(r)}, ${order}, ${q(scope)});`),
  `INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('env1', 'R06', 0);`,
].join("\n");

const SELECTORS = ["work", "work@1.0.0", "P02", "solo", "notprof", "nope", "broken", "cfg", "stackonly", "kid", "mcp", "pinned"];
const PLATFORMS = [
  [],
  ["claude-code"],
  ["cursor"],
  ["codex"],
  ["claude-code", "cursor", "codex"],
  ["opencode", "gemini-cli", "github-copilot"],
  ["windsurf", "claude-code"],
  ["no-such-harness"],
];

rmSync(HOME, { recursive: true, force: true });
mkdirSync(PROJECT, { recursive: true });
initializeSchema(getDb());
getDb().exec(SEED);
const calls: unknown[] = [];
for (const selector of SELECTORS) {
  for (const platforms of PLATFORMS) {
    for (const [root, target] of [[PROJECT, "project"], [HOME, "global"]] as const) {
      let out: unknown;
      try {
        out = { ok: [...(await profileOwnedPaths(selector, root, platforms, target))] };
      } catch (error) {
        out = { err: error instanceof Error ? error.message : String(error) };
      }
      calls.push({ selector, root, platforms, target, out });
    }
  }
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync(
  new URL("./fixtures/profile-owned-paths.json", import.meta.url),
  `${JSON.stringify({ home: HOME, seed: SEED, calls }, null, 1)}\n`,
);
const outs = calls.map((c) => (c as { out: { ok?: string[]; err?: string } }).out);
console.log(
  `${calls.length} calls, ${outs.filter((o) => o.err).length} errors, ${outs.filter((o) => o.ok?.length).length} with paths`,
);
