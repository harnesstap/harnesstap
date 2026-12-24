// Asks the original sidecar and the Rust routes every route of the API on one realistic
// library, and says for each whether Rust answers it and whether the answer and what it left
// behind (state.ts) are the same:
//   bun cross-check.ts seed <base>                        builds the library, once
//   bun cross-check.ts run <base> <rust binary> <i>/<n>   one shard of the routes
// Every route starts from a fresh copy of the library, one server process each. With
// HT_XC_ACCOUNT=valid or =expired both sides are signed in with the made-up accounts of
// cloud-stub.ts, a loopback server standing in for the cloud: `expired` has access tokens past
// their date. A route Rust hands back must have written nothing and asked the cloud nothing.
import { spawn, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { Database } from "bun:sqlite";
import { STUB_URL, signIn, startCloudStub } from "./cloud-stub.ts";
import { replayState } from "./state.ts";

const BASE = "/tmp/ht-agent-xc";
const HOME = `${BASE}/home`;
const PROJECTS = "/tmp/ht-agent-projects";
const PROJ = `${PROJECTS}/proj`;
const TOKEN = "ht-replay-token";
const ACCOUNT = process.env.HT_XC_ACCOUNT ?? "";
const repo = `${import.meta.dir}/../../..`;
const version = JSON.parse(readFileSync(`${repo}/package.json`, "utf8")).version as string;

interface Req {
  method: string;
  target: string;
  body?: unknown;
}
interface Case extends Req {
  route: string;
  before?: Req[];
}
interface Answer {
  status: number;
  body: string;
}

const r = (line: string, body?: unknown): Req => {
  const [method, target] = line.split(" ");
  return { method, target, body };
};
const c = (route: string, line: string, body?: unknown, before?: Req[]): Case => ({
  route,
  ...r(line, body),
  before,
});
const same = (line: string, body?: unknown): Case => c(line.split("?")[0], line, body);

const SEED: Req[] = [
  r("PUT /v1/harness", { global: { registered_harnesses: ["claude-code", "cursor"] } }),
  r("POST /v1/library/plugins", {
    name: "kit",
    description: "Kit",
    resources: [
      { type: "skill", selector: "proj-skill" },
      { type: "agent", selector: "helper" },
      { type: "mcp_server", selector: "files" },
    ],
  }),
  r("POST /v1/library/plugins/kit/cut", { version: "1.1.0" }),
  r("POST /v1/library/plugins/import-marketplace", { marketplace: "local-market", plugin: "tidy" }),
  r("POST /v1/library/resources", { type: "skill", name: "lone", description: "Alone", content: "# Lone\n" }),
  r("POST /v1/profiles", {
    source: "compose",
    name: "work",
    pluginIds: ["{p:kit}"],
    resourceIds: ["{r:home-skill}"],
    use: false,
  }),
  r("POST /v1/profiles", {
    source: "compose",
    name: "spare",
    pluginIds: ["{p:tidy}"],
    resourceIds: ["{r:lone}"],
    use: false,
  }),
  r("PUT /v1/environments/dev", { env_vars: { STAGE: "dev" }, description: "Development" }),
  r("POST /v1/switch", { profile: "work", scope: "home" }),
  r("POST /v1/apply", { plugins: ["kit"], projectPath: PROJ, scope: "project" }),
];

const COPY = r("POST /v1/library/plugins/kit/duplicate", { name: "kit-copy", mode: "inherit" });
const HOME_SKILL = { scope: "home", resourceType: "skill", resourceName: "home-skill" };
const UNTRACKED = { scope: "home", harness: "claude-code", resourceType: "skill", resourceName: "extra" };
const AP = `${PROJECTS}/out.ap.json`;
const EXPORT = r("POST /v1/migrate/export", { scope: "plugin", plugin: "kit", path: AP, single_file: true });
const CONFIGURED = `${PROJECTS}/configured`;

const CASES: Case[] = [
  same("GET /v1/health"),
  same("GET /v1/profiles"),
  same("POST /v1/profiles/preview", { source: "home", name: "fromhome" }),
  same("POST /v1/profiles/apply-preview", { profile: "spare", scope: "home" }),
  same("POST /v1/recovery/run", {
    root: "kit@1.1.0",
    action: { id: "detach-dependency", label: "Fix", pluginName: "tidy", rootName: "kit" },
  }),
  same("POST /v1/profiles", {
    source: "compose",
    name: "third",
    pluginIds: ["{p:kit}"],
    resourceIds: ["{r:lone}"],
    use: false,
  }),
  same("GET /v1/profiles/cloud"),
  same("POST /v1/profiles/cloud/pull", { selector: "work" }),
  same("GET /v1/cloud/auth"),
  same("POST /v1/cloud/auth/login", {}),
  same("POST /v1/cloud/auth/login/poll", {}),
  same("POST /v1/cloud/auth/login/cancel", {}),
  same("POST /v1/cloud/auth/logout", {}),
  same("GET /v1/cloud/auth/orgs"),
  same("POST /v1/cloud/auth/orgs/switch", { slug: "other-org" }),
  same("GET /v1/github/auth"),
  same("POST /v1/github/auth/login", {}),
  same("POST /v1/github/auth/login/poll", {}),
  same("POST /v1/github/auth/login/cancel", {}),
  same("POST /v1/github/auth/logout", {}),
  same("GET /v1/profiles/stash"),
  same("POST /v1/profiles/stash", { harness: "claude-code" }),
  c("POST /v1/profiles/stash/pop", "POST /v1/profiles/stash/pop", { harness: "claude-code" }, [
    r("POST /v1/profiles/stash", { harness: "claude-code" }),
  ]),
  same("GET /v1/status"),
  same("POST /v1/bootstrap", { projectPath: PROJ }),
  same("POST /v1/switch", { profile: "spare", scope: "home", confirmOwnedOverwrite: true }),
  c("GET /v1/switch/:id/events", "GET /v1/switch/none/events"),
  c("POST /v1/switch/:id/cancel", "POST /v1/switch/none/cancel"),
  same("POST /v1/open-path", { path: `${PROJ}/.mcp.json` }),
  same("GET /v1/harness/inventory"),
  same(`GET /v1/harness?project=${PROJ}`),
  same("PUT /v1/harness", { global: { registered_harnesses: ["claude-code"] } }),
  same("POST /v1/harness/sync", { project: PROJ }),
  same("GET /v1/telemetry"),
  same("PUT /v1/telemetry", { enabled: false }),
  same("GET /v1/marketplaces"),
  same("GET /v1/marketplaces/reachability?name=local-market"),
  same(`GET /v1/marketplaces/branches?url=${BASE}/market`),
  same(`GET /v1/marketplaces/detect?url=${BASE}/market`),
  same("POST /v1/marketplaces", { url: `${BASE}/market`, name: "again" }),
  c("GET /v1/marketplaces/:name/plugins", "GET /v1/marketplaces/local-market/plugins"),
  same("GET /v1/environments"),
  c("POST /v1/migrate/detect-import-scope", "POST /v1/migrate/detect-import-scope", { path: AP }, [EXPORT]),
  same("POST /v1/migrate/export", EXPORT.body),
  c("POST /v1/migrate/import", "POST /v1/migrate/import", { path: AP, scope: "plugin" }, [EXPORT]),
  same("GET /v1/discover/search?q=tidy"),
  same("GET /v1/library/plugins"),
  same("GET /v1/library/inventory"),
  same("GET /v1/library/resources"),
  same("POST /v1/library/resources", { type: "skill", name: "fresh", description: "d", content: "# F\n" }),
  same("GET /v1/library/resource-directories"),
  same("POST /v1/library/resource-directories/rescan", { path: PROJ }),
  same("POST /v1/library/resource-directories", { path: `${BASE}/market/plugins/other` }),
  c("DELETE /v1/library/resource-directories", "DELETE /v1/library/resource-directories", { path: PROJ }, [
    r("POST /v1/library/resource-directories", { path: PROJ }),
  ]),
  c("GET /v1/library/resources/:sel", "GET /v1/library/resources/{r:proj-skill}"),
  c("GET /v1/library/resources/:sel/files", "GET /v1/library/resources/{r:proj-skill}/files"),
  c("GET /v1/library/resources/:sel/delete-plan", "GET /v1/library/resources/{r:lone}/delete-plan"),
  c("POST /v1/profiles/:name/attachments", "POST /v1/profiles/spare/attachments", { resourceId: "{r:home-skill}" }),
  c("DELETE /v1/profiles/:name/attachments", "DELETE /v1/profiles/spare/attachments", { resourceId: "{r:lone}" }),
  c("PATCH /v1/profiles/:name/attachments", "PATCH /v1/profiles/spare/attachments", {
    resourceId: "{r:lone}",
    harnessScope: ["cursor"],
  }),
  c("POST /v1/profiles/:name/plugins", "POST /v1/profiles/spare/plugins", { ref: "tidy@local-market" }),
  c("GET /v1/profiles/:name", "GET /v1/profiles/work"),
  c("PATCH /v1/profiles/:name", "PATCH /v1/profiles/spare", { description: "New" }),
  c("DELETE /v1/profiles/:name", "DELETE /v1/profiles/spare", {}),
  c("POST /v1/profiles/:name/rename", "POST /v1/profiles/spare/rename", { name: "renamed" }),
  c("POST /v1/profiles/:name/cut", "POST /v1/profiles/spare/cut", { version: "2.0.0" }),
  c("POST /v1/profiles/:name/tag", "POST /v1/profiles/spare/tag", { tags: ["a"] }),
  c("POST /v1/profiles/:name/add-resource", "POST /v1/profiles/spare/add-resource", HOME_SKILL),
  c("POST /v1/profiles/:name/add-all-resources", "POST /v1/profiles/spare/add-all-resources", { scope: "home" }),
  c("POST /v1/profiles/:name/commit-resource", "POST /v1/profiles/work/commit-resource", HOME_SKILL),
  c("POST /v1/profiles/:name/remove-resource", "POST /v1/profiles/spare/remove-resource", {
    resourceType: "skill",
    resourceName: "lone",
  }),
  c("POST /v1/profiles/:name/discard-resource", "POST /v1/profiles/work/discard-resource", UNTRACKED),
  c("POST /v1/profiles/:name/discard-all-resources", "POST /v1/profiles/work/discard-all-resources", {
    scope: "home",
    harness: "claude-code",
    resources: [{ resourceType: "skill", resourceName: "extra" }],
  }),
  c("POST /v1/profiles/:name/file-diff", "POST /v1/profiles/work/file-diff", {
    scope: "home",
    harness: "claude-code",
    path: `${HOME}/.claude/skills/home-skill/SKILL.md`,
  }),
  c("POST /v1/profiles/:name/restore-file", "POST /v1/profiles/work/restore-file", {
    scope: "home",
    harness: "claude-code",
    path: `${HOME}/.claude/skills/home-skill/SKILL.md`,
  }),
  // parity-routes.ts
  same("GET /v1/environments/"),
  same("GET /v1/environments/list"),
  same("GET /v1/environments/status"),
  same("POST /v1/environments", { mode: "blank", name: "stage" }),
  c("POST /v1/environments/:name/use", "POST /v1/environments/dev/use", {}),
  c("GET /v1/environments/:name", "GET /v1/environments/dev"),
  c("PUT /v1/environments/:name", "PUT /v1/environments/dev", { env_vars: { STAGE: "x" } }),
  c("DELETE /v1/environments/:name", "DELETE /v1/environments/prod"),
  same("POST /v1/apply", { plugins: ["kit"], projectPath: PROJ, scope: "project", dryRun: true }),
  same("POST /v1/import/preview", { kind: "from_project", projectPath: PROJ, name: "imp" }),
  same("POST /v1/import", { kind: "from_project", projectPath: PROJ, name: "imp" }),
  c("POST /v1/profiles/:name/publish/plan", "POST /v1/profiles/spare/publish/plan", {}),
  c("POST /v1/profiles/:name/publish", "POST /v1/profiles/spare/publish", {}),
  c("GET /v1/profiles/:name/catalog-bindings", "GET /v1/profiles/spare/catalog-bindings"),
  c("PUT /v1/profiles/:name/catalog-bindings", "PUT /v1/profiles/spare/catalog-bindings", {
    mode: "explicit",
    allowList: [],
  }),
  same("GET /v1/catalogs/registered"),
  same("POST /v1/catalogs/registered", { selector: "acme/tools" }),
  c("DELETE /v1/catalogs/registered/<rest>", "DELETE /v1/catalogs/registered/acme/tools"),
  same("GET /v1/catalogs/scope"),
  same("GET /v1/catalogs/plugins"),
  same("GET /v1/catalogs/plugins/preview?selector=acme/x"),
  same("POST /v1/catalogs/plugins/pull", { selector: "acme/x" }),
  c("POST /v1/catalogs/connected-orgs/:org", "POST /v1/catalogs/connected-orgs/acme", {}),
  c("DELETE /v1/catalogs/connected-orgs/:org", "DELETE /v1/catalogs/connected-orgs/acme"),
  c("POST /v1/library/resources/:sel/sync", "POST /v1/library/resources/tidy/sync", {}),
  c("POST /v1/library/resources/:sel/version", "POST /v1/library/resources/tidy/version", { version: "2.0.0" }),
  c("POST /v1/library/resources/:sel/pull", "POST /v1/library/resources/tidy/pull", {}),
  c("DELETE /v1/library/resources/:sel", "DELETE /v1/library/resources/{r:lone}?force=true"),
  c("PATCH /v1/library/resources/:sel", "PATCH /v1/library/resources/{r:lone}", { description: "New" }),
  same("GET /v1/library/plugins/heads"),
  same("POST /v1/library/plugins", { name: "fresh-plugin", description: "d" }),
  same("POST /v1/library/plugins/import-marketplace", { marketplace: "local-market", plugin: "other" }),
  same("POST /v1/library/plugins/import-git", { source: "acme/tools" }),
  c("GET /v1/library/plugins/:sel", "GET /v1/library/plugins/kit"),
  c("PATCH /v1/library/plugins/:sel", "PATCH /v1/library/plugins/kit", { description: "New", tags: ["x"] }),
  c("DELETE /v1/library/plugins/:sel", "DELETE /v1/library/plugins/tidy"),
  c("GET /v1/library/plugins/:sel/versions", "GET /v1/library/plugins/kit/versions"),
  c("POST /v1/library/plugins/:sel/rollback", "POST /v1/library/plugins/kit/rollback", { version: "1.0.0" }),
  c("PATCH /v1/library/plugins/:sel/attachments", "PATCH /v1/library/plugins/kit/attachments", {
    add: [{ type: "skill", selector: "lone" }],
  }),
  c("POST /v1/library/plugins/:sel/cut", "POST /v1/library/plugins/kit/cut", { version: "2.0.0" }),
  c("POST /v1/library/plugins/:sel/doctor", "POST /v1/library/plugins/kit/doctor"),
  c("POST /v1/library/plugins/:sel/fork", "POST /v1/library/plugins/tidy/fork", { as: "tidy-fork" }),
  c("POST /v1/library/plugins/:sel/duplicate", "POST /v1/library/plugins/kit/duplicate", { name: "kit-copy" }),
  c("POST /v1/library/plugins/:sel/detach", "POST /v1/library/plugins/kit-copy/detach", undefined, [COPY]),
  c("POST /v1/library/plugins/:sel/detach/undo", "POST /v1/library/plugins/kit/detach/undo", { undo_token: "none" }),
  c("PUT /v1/library/plugins/:sel/excludes", "PUT /v1/library/plugins/kit-copy/excludes", { entries: ["skill:proj-skill"] }, [COPY]),
  c("PATCH /v1/marketplaces/:name", "PATCH /v1/marketplaces/local-market", { platforms: ["claude-code"] }),
  c("DELETE /v1/marketplaces/:name", "DELETE /v1/marketplaces/local-market"),
  c(
    "GET /v1/marketplaces/:name/plugins/:plugin/tree",
    "GET /v1/marketplaces/local-market/plugins/tidy/tree",
  ),
  same("GET /v1/plugins/check"),
  same("POST /v1/plugins/update", { name: "tidy" }),
  same("GET /v1/updates"),
  same("POST /v1/updates/check", {}),
  c("GET /v1/updates/check/:job_id", "GET /v1/updates/check/none"),
  c("POST /v1/updates/:plugin/dismiss", "POST /v1/updates/tidy/dismiss", {}),
  same("GET /v1/app-update"),
  same("POST /v1/app-update/apply", {}),
  same("POST /v1/profiles/stash/apply", { harness: "claude-code" }),
  same("POST /v1/migrate/resolve-order", { dryRun: true }),
  same("POST /v1/approve", { projectPath: PROJ, refs: ["a/b#1.0.0"] }),
  same("POST /v1/deny", { projectPath: PROJ, refs: ["a/b#1.0.0"] }),
  same(`GET /v1/config?projectPath=${CONFIGURED}`),
  same(`GET /v1/config/raw?projectPath=${CONFIGURED}`),
  same("PUT /v1/config/raw", { projectPath: CONFIGURED, contents: "name: changed\nversion: 1.0.0\n" }),
  same(`GET /v1/project/history?projectPath=${PROJ}`),
  same("POST /v1/project/revert", { snapshotId: "{s:snapshots}", projectPath: PROJ }),
  same("POST /v1/revert", { snapshotId: "{s:global_apply_snapshots}" }),
  c("GET /v1/profiles/:name/default-environment", "GET /v1/profiles/work/default-environment"),
  c("PATCH /v1/profiles/:name/default-environment", "PATCH /v1/profiles/spare/default-environment", {
    defaultEnvironment: "dev",
  }),
  same("GET /v1/settings/updates"),
  same("PUT /v1/settings/updates", { mode: "notify" }),
  same("GET /v1/notifications"),
  c("POST /v1/notifications/:id/read", "POST /v1/notifications/note-1/read", {}),
  same("POST /v1/notifications/read-all", {}),
];

// Signed in, the stub is the one address either side can reach; everything else stays refused.
const reach = ACCOUNT ? ["env", `HARNESSTAP_CLOUD_URL=${STUB_URL}`, "NO_PROXY=127.0.0.1", "no_proxy=127.0.0.1"] : [];
const sandboxed = (args: string[]) => ["bash", `${repo}/rust/run-sandboxed.sh`, ...reach, ...args];
const env = (extra: Record<string, string>) =>
  ({ ...process.env, HT_RELEASE: "1", HT_SANDBOX_HOME: HOME, ...extra }) as Record<string, string>;

/** `{r:name}`, `{p:name}`: the id of that resource or plugin head; `{s:table}`: its last row's. */
function withIds(req: Req): Req {
  const db = new Database(`${HOME}/.harnesstap/harnesstap.db`, { readwrite: true });
  const text = JSON.stringify(req).replace(/\{([rps]):([^}]+)\}/g, (_, kind, name) => {
    if (kind === "s") {
      const last = db.query(`SELECT id FROM ${name} ORDER BY rowid DESC LIMIT 1`).get();
      return (last as { id: string }).id;
    }
    const table = kind === "r" ? "resources" : "plugins";
    const rows = db.query(`SELECT id FROM ${table} WHERE name = ? ORDER BY rowid`).all(name);
    if (rows.length === 0) throw new Error(`no ${table} row named ${name}`);
    return (rows[0] as { id: string }).id;
  });
  db.close();
  return JSON.parse(text);
}

const bodyText = (req: Req) => (req.body === undefined ? "" : JSON.stringify(req.body));
const headers = (req: Req): Record<string, string> => ({
  authorization: `Bearer ${TOKEN}`,
  ...(req.body === undefined ? {} : { "content-type": "application/json" }),
});

let port = 17000 + (process.pid % 1000);
async function startOriginal(): Promise<{ stop: () => Promise<void>; url: string }> {
  port += 1;
  const [command, ...args] = sandboxed([process.execPath, `${import.meta.dir}/serve-original.ts`]);
  const child = spawn(command, args, {
    env: env({ PORT: String(port), AGENT_GROUP: "" }),
    detached: true,
    stdio: ["ignore", "ignore", "pipe"],
  });
  let errors = "";
  child.stderr.on("data", (chunk) => (errors += chunk));
  const url = `http://127.0.0.1:${port}`;
  const exited = new Promise<void>((done) => child.on("exit", () => done()));
  for (let i = 0; ; i++) {
    if (errors.includes("listening on ")) break;
    if (i > 1500 || child.exitCode !== null) throw new Error(`the original did not start: ${errors}`);
    await Bun.sleep(10);
  }
  const stop = async () => {
    process.kill(-(child.pid as number), "SIGTERM");
    await exited;
  };
  return { stop, url };
}

async function ask(url: string, req: Req): Promise<Answer> {
  const response = await fetch(url + req.target, {
    method: req.method,
    headers: headers(req),
    body: req.body === undefined ? undefined : bodyText(req),
    signal: AbortSignal.timeout(20_000),
  });
  const answer = { status: response.status, body: await response.text() };
  // A started switch goes on after its answer: wait for its last event.
  if (req.target === "/v1/switch" && response.status === 202) {
    const events = await fetch(`${url}/v1/switch/${JSON.parse(answer.body).id}/events`);
    const text = await events.text();
    if (!/"ok":true|"success":true|event: result/.test(text)) console.error(`switch: ${text.slice(-400)}`);
  }
  return answer;
}

function restore(saved: string): void {
  for (const [from, to] of [["xc", BASE], ["projects", PROJECTS]]) {
    rmSync(to, { recursive: true, force: true });
    cpSync(`${saved}/${from}`, to, { recursive: true, verbatimSymlinks: true });
  }
  if (ACCOUNT) signIn(`${HOME}/.harnesstap`, ACCOUNT === "expired");
}

async function seed(saved: string): Promise<void> {
  for (const folder of [BASE, PROJECTS]) rmSync(folder, { recursive: true, force: true });
  const cli = spawnSync("bash", [`${import.meta.dir}/cross-check-seed.sh`, BASE, PROJ], {
    env: env({ HARNESSTAP_TELEMETRY: "0", NO_COLOR: "1", BUN: process.execPath }),
    encoding: "utf8",
  });
  const refused = cli.stdout.split("\n").filter((line) => line.startsWith("! "));
  if (cli.status !== 0 || refused.length) throw new Error(`seed: ${cli.stdout}${cli.stderr}`);
  const server = await startOriginal();
  for (const step of SEED) {
    const answer = await ask(server.url, withIds(step));
    console.log(`${answer.status} ${step.method} ${step.target} ${answer.body.slice(0, 160)}`);
  }
  await server.stop();
  const db = new Database(`${HOME}/.harnesstap/harnesstap.db`);
  db.exec(
    `INSERT INTO notifications (id, kind, title, body, plugin_name, payload, created_at)
     VALUES ('note-1', 'upstream_update', 'Update', 'tidy 1.1.0', 'tidy', '{"version":"1.1.0"}', '2026-01-01T00:00:00.000Z')`,
  );
  db.close();
  // A skill no profile tracks.
  mkdirSync(`${HOME}/.claude/skills/extra`, { recursive: true });
  writeFileSync(
    `${HOME}/.claude/skills/extra/SKILL.md`,
    "---\nname: extra\ndescription: Not in a profile\n---\nExtra.\n",
  );
  rmSync(saved, { recursive: true, force: true });
  cpSync(BASE, `${saved}/xc`, { recursive: true, verbatimSymlinks: true });
  cpSync(PROJECTS, `${saved}/projects`, { recursive: true, verbatimSymlinks: true });
}

const blank = (text: string) =>
  text
    .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "[ULID]")
    .replace(/\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/g, "[UUID]")
    .replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z/g, "[TS]")
    .replace(/\b1[6-9]\d{11}\b/g, "[MS]")
    .replace(/"port":\d+/g, '"port":0');

/** The text with every list and object sorted: equal for answers that differ in order only. */
function sorted(text: string): string {
  const walk = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(walk).sort((a, b) => (JSON.stringify(a) < JSON.stringify(b) ? -1 : 1));
    if (value && typeof value === "object") {
      return Object.fromEntries(Object.entries(value).sort().map(([k, v]) => [k, walk(v)]));
    }
    return value;
  };
  try {
    return JSON.stringify(walk(JSON.parse(text)));
  } catch {
    return text;
  }
}

function firstDifference(a: string, b: string): string {
  let i = 0;
  while (i < a.length && a[i] === b[i]) i++;
  return `TS …${a.slice(Math.max(0, i - 60), i + 100)}\n      RS …${b.slice(Math.max(0, i - 60), i + 100)}`;
}

async function run(saved: string, binary: string, shard: string): Promise<void> {
  const [index, count] = shard.split("/").map(Number);
  const stub = ACCOUNT ? startCloudStub() : undefined;
  // What a start alone leaves (it scans the library): a route handed back leaves the same.
  restore(saved);
  writeFileSync(`/tmp/xc-boot-${index}.json`, "[]");
  const [bootCommand, ...bootArgs] = sandboxed([binary, `/tmp/xc-boot-${index}.json`, version]);
  const boot = spawnSync(bootCommand, bootArgs, { env: env({}), encoding: "utf8" });
  if (boot.status !== 0) throw new Error(`boot: ${boot.stderr}`);
  const booted = replayState(HOME, PROJECTS);
  for (const [at, one] of CASES.entries()) {
    if (at % count !== index) continue;
    restore(saved);
    const requests = [...(one.before ?? []), one].map(withIds);
    const server = await startOriginal();
    let original: Answer = { status: 0, body: "" };
    try {
      for (const req of requests) original = await ask(server.url, req);
    } catch (error) {
      original = { status: 0, body: String(error) };
    }
    await server.stop();
    const asked = stub?.take() ?? [];
    const after = replayState(HOME, PROJECTS);
    restore(saved);
    const file = `/tmp/xc-requests-${index}.json`;
    writeFileSync(
      file,
      JSON.stringify(
        requests.map((q) => ({
          method: q.method,
          target: q.target,
          headers: { ...headers(q), host: "127.0.0.1" },
          body: bodyText(q),
        })),
      ),
    );
    const [command, ...args] = sandboxed([binary, file, version]);
    // Not spawnSync: the stub answers from this process.
    const child = Bun.spawn([command, ...args], { env: env({}), stdout: "pipe", stderr: "pipe" });
    const [stdout, stderr, status] = await Promise.all([
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
      child.exited,
    ]);
    const rust = { status, stdout, stderr };
    const rustAsked = stub?.take() ?? [];
    let verdict = "";
    let detail = "";
    if (rust.status !== 0) {
      verdict = "CRASH";
      detail = rust.stderr.slice(0, 300);
    } else {
      const answers = JSON.parse(rust.stdout) as (Answer | null)[];
      const last = answers[answers.length - 1];
      if (!last && answers.length === 1 && rustAsked.length) {
        verdict = "HELD-AFTER-A-REQUEST";
        detail = rustAsked.join(", ");
      } else if (!last && answers.length === 1 && replayState(HOME, PROJECTS) !== booted) {
        verdict = "HELD-AFTER-A-WRITE";
        detail = firstDifference(booted, replayState(HOME, PROJECTS));
      } else if (!last) verdict = "handed-back";
      else if (answers.includes(null)) verdict = "setup-handed-back";
      else {
        const [a, b] = [blank(original.body), blank(last.body)];
        const now = replayState(HOME, PROJECTS);
        if (original.status !== last.status || a !== b) {
          verdict = original.status === last.status && sorted(a) === sorted(b) ? "ORDER-DIFFERS" : "ANSWER-DIFFERS";
          detail = `${original.status}/${last.status} ${firstDifference(a, b)}`;
        } else if (after !== now) {
          verdict = "STATE-DIFFERS";
          detail = firstDifference(after, now);
        } else if (asked.join() !== rustAsked.join()) {
          verdict = "CLOUD-CALLS-DIFFER";
          detail = `TS ${asked.join(", ")} / RS ${rustAsked.join(", ")}`;
        } else verdict = "same";
      }
    }
    const ts = `${original.status} ${blank(original.body).replace(/\s+/g, " ").slice(0, 110)}`;
    console.log(`${String(at).padStart(3, "0")}\t${verdict}\t${one.route}\t${ts}`);
    if (asked.length) console.log(`${String(at).padStart(3, "0")}\t  cloud: ${asked.join(", ")}`);
    if (detail) console.log(`${String(at).padStart(3, "0")}\t  ${detail}`);
  }
  stub?.stop();
}

const [mode, saved, binary, shard] = process.argv.slice(2);
if (!existsSync(`${repo}/package.json`)) throw new Error("run from the repository");
if (mode === "seed") await seed(saved);
else if (mode === "run") await run(saved, binary, shard);
else if (mode === "count") console.log(CASES.length);
else throw new Error("usage: cross-check.ts seed|run ...");
