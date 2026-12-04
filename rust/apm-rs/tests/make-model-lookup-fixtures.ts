// Records src/services/lockfile.ts on a real database (no stand-ins): `pluginIntegrity` and
// `lockfileFromResolution` read the plugin model, `recoverOriginLocator` and
// `canonicalApmRepoUrl` for real. tests/model_lookup_fixtures.rs replays them through
// `apm_rs::plugin_lookup::ModelLookup`. Run from the repository root:
//   bun rust/apm-rs/tests/make-model-lookup-fixtures.ts
import { setSystemTime } from "bun:test";
import { rmSync, writeFileSync } from "node:fs";
import { closeDb, getDb } from "../../../src/db/connection.ts";
import { initializeSchema } from "../../../src/db/schema.ts";
import * as model from "../../../src/models/plugin-model.ts";
import * as lockfile from "../../../src/services/lockfile.ts";

const HOME = "/tmp/ht-model-lookup-fixture";
const T = "2026-01-01T00:00:00.000Z";
let seed = 0x7a11e;
const rnd = (n: number) => {
  seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
  return (seed >>> 8) % n;
};
const pick = <T>(a: readonly T[]): T => a[rnd(a.length)]!;
const q = (v: unknown) => (v === null ? "NULL" : typeof v === "number" ? String(v) : `'${String(v).replaceAll("'", "''")}'`);
const run = (f: () => unknown) => {
  try {
    return { ok: f() };
  } catch (e) {
    return { err: { name: (e as Error).name, message: (e as Error).message } };
  }
};

const LOCATORS = ["", "", "https://github.com/acme/tools.git", "https://github.com/acme/tools.git#v1.2.0",
  "git@github.com:Acme/Tools.git#main", "github:acme/tools", "https://github.com/acme/tools#", "lint@market",
  "acme/tools/lint", "  https://GitHub.com/acme/tools.git  ", "https://gitlab.com/g/s/p.git#abc", "plain"];
const LINKS = ["lint@market", "https://github.com/c/d.git#main", "./local", "", "other@mkt"];
const TYPES = ["skill", "rule", "agent", "command", "mcp_server", "env_var"];

const dump = (table: string) => {
  const rows = getDb().prepare(`SELECT * FROM ${table}`).all() as Record<string, unknown>[];
  return rows.map((row) => `INSERT INTO ${table} (${Object.keys(row).map((k) => `"${k}"`).join(", ")}) VALUES (${Object.values(row).map(q).join(", ")})`);
};

process.env.HARNESSTAP_HOME = HOME;
process.env.HOME = HOME;
const scenarios: unknown[] = [];
for (let s = 0; s < 150; s++) {
  closeDb();
  rmSync(HOME, { recursive: true, force: true });
  initializeSchema(getDb());
  const db = getDb();
  const ids = Array.from({ length: 1 + rnd(5) }, (_, i) => `p${i}`);
  let resourceNo = 0;
  for (const id of ids) {
    const origin = pick(["authored", "upstream", "upstream", "catalog"]);
    const catalog = rnd(4) === 0;
    const fingerprint = rnd(2) ? pick(["abc1234def", "", "sha256:ff"]) : "";
    const kind = fingerprint ? pick(["git_sha", "git_sha", "catalog_digest", "catalog_version", ""]) : pick(["", "git_sha"]);
    db.exec(`INSERT INTO plugins (id, name, version, origin, origin_locator, origin_fingerprint, origin_fingerprint_kind, org_slug, catalog_slug, ap_name, created_at, updated_at) VALUES (${[
      id, `dep-${id}`, pick(["1.0.0", "2.0.0"]), origin, pick(LOCATORS), fingerprint, kind,
      catalog ? "acme" : "", catalog ? "tools" : "", rnd(3) === 0 ? `ap-${id}` : "", T, T].map(q).join(", ")})`);
    for (let k = rnd(4); k > 0; k--) {
      const rid = `r${resourceNo++}`;
      const type = pick(TYPES);
      const metadata: Record<string, unknown> = {};
      if (type === "mcp_server" && rnd(2)) metadata.command = pick(["npx", "node x.js"]);
      if (type === "env_var" && rnd(2)) metadata.key = pick(["API_KEY", ""]);
      if (rnd(4) === 0) metadata.zeta = { b: [1, "x"], a: null };
      const link = rnd(3) === 0;
      db.exec(`INSERT INTO resources (id, type, name, content, metadata, origin_kind, origin_ref, created_at, updated_at) VALUES (${[
        rid, type, `${pick(["alpha", "beta", "Beta", "10", "2", "é"])}-${rid}`, pick(["", "body", "a\r\nb", "😀"]),
        JSON.stringify(metadata), link ? "marketplace_link" : "manual", link ? pick(LINKS) : "", T, T].map(q).join(", ")})`);
      model.addResourceToPlugin(id, rid);
    }
  }
  const selected = Array.from({ length: rnd(5) }, (_, i) => {
    const depth = rnd(3);
    return {
      name: `dep-${i}`,
      version: pick(["1.0.0", "2.0.0", ""]),
      pluginId: rnd(8) === 0 ? "missing" : pick(ids),
      depth,
      declarationIndex: i + 1,
      constraints: [],
      reason: "mediation",
      path: ["root", `dep-${i}`],
      source: pick(["local", "marketplace", "git", "catalog"]),
    };
  });
  const result = { root: { name: "root", version: "1.0.0", pluginId: "p0", ephemeral: false }, selected, resources: [], decisions: [], warnings: [] };
  setSystemTime(new Date(1767225600000 + s * 1000));
  const calls = [
    ...ids.concat(["missing"]).map((id) => ({ fn: "pluginIntegrity", args: [id], ...run(() => lockfile.pluginIntegrity(id)) })),
    { fn: "lockfileFromResolution", args: [result], now: new Date().toISOString(), ...run(() => lockfile.lockfileFromResolution(result as never, {} as never)) },
  ];
  scenarios.push({ sql: [...dump("plugins"), ...dump("resources"), ...dump("plugin_resources")], calls });
}
closeDb();
rmSync(HOME, { recursive: true, force: true });
writeFileSync("rust/apm-rs/tests/fixtures/model-lookup.json", JSON.stringify(scenarios) + "\n");
console.log(scenarios.length, (scenarios as { calls: unknown[] }[]).reduce((n, s) => n + s.calls.length, 0));
