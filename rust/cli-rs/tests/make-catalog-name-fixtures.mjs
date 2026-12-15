// Records the bare-name catalog lookup of `apply`, `install`, `plugin pull`, `profile pull`, `profile use`
// and `profile switch` of dist/bin.js, built with HT_RELEASE=1, against a mock catalog on
// 127.0.0.1 with the fake data below, for tests/fixtures.rs
// (`catalog_name_runs_match_the_original`). Each run gets its own HOME (made from its state like
// make-catalog-lookup-fixtures.mjs does) and its own mock: every connection gets the run's
// response (after a redirect, the empty page), and the requests the mock received are recorded
// with the output, the files and the rows. `{mock}` stands for its address. The sandbox's proxy
// variables are unset unless the run sets them, so Node's fetch connects directly.
// Writes tests/fixtures/catalog-name-runs.json.
// Record on Linux in Docker as user `node`, with the node_modules volume and the build of
// make-catalog-lookup-fixtures.mjs, with no network (loopback still works):
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w \
//     node:24 sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-catalog-name-fixtures.mjs'
import { execFile } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-catalog-name";

const http = (status, body, headers = []) => ({
  head: `${[`HTTP/1.1 ${status}`, "Content-Type: application/json", ...headers, `Content-Length: ${Buffer.byteLength(body)}`].join("\r\n")}\r\n\r\n`, body,
});
const ok = (value) => http("200 OK", typeof value === "string" ? value : JSON.stringify(value));
const page = (...plugins) => ok({ plugins, nextCursor: null });
const JAN = "2026-01-01T00:00:00.000Z";
const FEB = "2026-02-01T00:00:00.000Z";
const row = (orgSlug, slug, rest = {}) => ({
  orgSlug, catalogSlug: "default", slug, name: slug, summary: "A fake plugin", latestVersion: "1.0.0",
  updatedAt: JAN, tags: ["fake"], visibility: "public", ...rest,
});
const base = row("acme", "team-base");
/** A second match, so the first one's field decides. */
const beside = (rest) => page(row("acme", "team-base", rest), row("globex", "team-base"));
const many = (count) => page(...Array.from({ length: count }, (_, i) => row("acme", `team-base-${i}`)));
const responses = {
  empty: page(),
  others: page(row("acme", "team-base-extra"), row("acme", "my-team-base"), row("acme", "x", { name: "Team Base", summary: "team-base", tags: ["team-base"] }), row("acme", "y", { name: "team-base " })),
  one: page(row("harnesstap-cloud", "team-base"), row("acme", "team-base-extra")),
  two: page(base, row("globex", "team-base", { version: "x", latestVersion: "2.1.0-rc.1", updatedAt: FEB, pluginId: "p", orgId: "o", manageable: true })),
  // Slug, slug prefix, then name; the newest first in each; a date that is missing is the oldest.
  ranked: page(
    row("acme", "zeta", { name: "Team-Base", updatedAt: FEB }), row("acme", "team-base-pro", { name: "team-base" }), row("acme", "team-base-x", { updatedAt: FEB }),
    row("acme", "team-base", { updatedAt: null }), row("globex", "TEAM-BASE", { updatedAt: FEB }), row("initech", "team-base", { updatedAt: "2026-01-01T00:00:00Z" }),
    row("hooli", "team-base", { updatedAt: "2026-01-01T00:00:00.001Z" }), row("umbrella", "team-base", { updatedAt: "" }),
  ),
  tied: page(row("globex", "team-base"), row("acme", "team-base"), row("acme", "team-base", { catalogSlug: "internal" })),
  "tied-slugs": page(row("globex", "team-base"), row("acme", "Team-Base")),
  // The first row keeps its place; only a more private one replaces it.
  repeated: page(
    row("globex", "team-base", { latestVersion: "1.0.0" }), row("acme", "team-base", { visibility: "shared" }),
    row("globex", "team-base", { latestVersion: "2.0.0", visibility: "organization" }), row("acme", "team-base", { latestVersion: "3.0.0" }), row("globex", "team-base", { latestVersion: "4.0.0", visibility: "shared" }),
  ),
  "repeated-one": page(base, { ...base, latestVersion: "2.0.0" }),
  "joined-key": page(row("a/b", "team-base", { catalogSlug: "c" }), row("a", "team-base", { catalogSlug: "b/c" })),
  yanked: page(row("acme", "team-base", { latestVersion: null }), row("globex", "team-base", { latestVersion: "" })),
  "yanked-one": page(row("acme", "team-base", { latestVersion: null }), row("globex", "team-base")),
  sparse: page({ orgSlug: "acme", slug: "team-base", latestVersion: "1.0.0" }, { orgSlug: "globex", slug: "team-base", latestVersion: "1.0.0", catalogSlug: null, name: null, summary: null, updatedAt: null, tags: null, visibility: null }, { orgSlug: "", slug: "", catalogSlug: "", name: "team-base", latestVersion: "1" }),
  folded: page(row("acme", "οδος i̇"), row("globex", "ΟΔΟΣ İ", { updatedAt: FEB }), row("acme", "οδοσ i̇")),
  full: many(100), over: many(101),
  "bad-date": beside({ updatedAt: "yesterday" }), "offset-date": beside({ updatedAt: "2026-01-01T00:00:00+02:00" }), "bad-date-aside": page(row("acme", "x", { updatedAt: "yesterday" })),
  "no-org": beside({ orgSlug: undefined }), "number-version": beside({ latestVersion: 2 }),
  "number-summary": beside({ summary: 1 }), "text-tags": beside({ tags: "x" }), "number-tag": beside({ tags: [1] }), "other-visibility": beside({ visibility: "private" }), "null-row": page(null),
  "no-plugins": ok({}),
  proto: ok("{\"plugins\":[{\"orgSlug\":\"acme\",\"slug\":\"x\",\"__proto__\":{\"name\":\"team-base\"}}]}"),
  escape: beside({ orgSlug: "ac\u001b[2Jme" }), newline: beside({ latestVersion: "1\n2" }), bidi: beside({ catalogSlug: "a‮b" }), separator: beside({ catalogSlug: "a b" }), replaced: beside({ orgSlug: "ac�me" }),
  "escape-aside": page(row("acme", "x", { summary: "a\u001b[2Jb" })),
  404: http("404 Not Found", "{}"),
  redirect: http("302 Found", "", ["Location: /moved"]),
};

const sql = (s) => `'${String(s).replaceAll("'", "''")}'`;
const local = (id, name, o = {}) => {
  const cols = { id, name, version: "1.0.0", org_slug: o.org ?? "", catalog_slug: o.catalog ?? "", description: "", tags: "[\"profile\"]", dirty: 0, origin: "authored", origin_locator: "", created_at: JAN, updated_at: JAN };
  return `INSERT INTO plugins (${Object.keys(cols).join(", ")}) VALUES (${Object.values(cols).map((v) => (typeof v === "number" ? v : sql(v))).join(", ")});`;
};
const states = {
  nodb: {},
  lib: { sql: local("01J0000000000000000PROFWRK", "work") },
  accounts: { files: { ".harnesstap/cloud-accounts.json": "{\"accounts\":{}}" } },
  registered: { files: { ".harnesstap/config.jsonc": "{\"catalog\":{\"registered\":[{\"org\":\"acme\",\"catalog\":\"internal\"}]}}\n" } },
};

const color = { NO_COLOR: null, FORCE_COLOR: "1" };
const json = ["--format", "json"];
const c = (response, args, env = {}, state = "nodb") => ({ state, args, response, env });
const commands = [["apply"], ["plugin", "pull"], ["profile", "pull"], ["profile", "use"], ["profile", "switch"]];
const cases = [
  ...["others", "two", "one"].flatMap((name) => commands.flatMap((command) => [c(name, [...command, "team-base"]), c(name, [...command, "team-base", ...json])])),
  ...["others", "two"].flatMap((name) => commands.map((command) => c(name, [...command, "team-base@^1.0.0"], color))),
  ...Object.keys(responses).filter((name) => !["others", "two", "one", "folded"].includes(name)).map((name) => c(name, ["plugin", "pull", "team-base"])),
  c("folded", ["plugin", "pull", " ΟΔΟΣ İ "]), c("empty", ["plugin", "pull", "café a&b=c+d"]), c("two", ["plugin", "pull", "TEAM-base"]),
  c("empty", ["plugin", "pull", "a\u001b[2Jb"]), c("empty", ["profile", "use", "fatal: nope"]), c("empty", ["profile", "use", "my profile"]),
  // Two selectors: one lookup fails; two that fail are handed back after one request.
  c("empty", ["apply", "work", "team-base"], {}, "lib"), c("empty", ["apply", "team-base", "other"]), c("empty", ["apply", "team-base", "--explain"]), c("empty", ["apply", "team-base", "--dry-run"]),
  c("others", ["install", "team-base"]),
  // A local plugin is found first by `apply` and `profile use`, not by `plugin pull`.
  c("empty", ["profile", "use", "work"], {}, "lib"), c("empty", ["plugin", "pull", "work"], {}, "lib"), c("empty", ["profile", "use", "team-base", "--no-pull"]),
  ...["accounts", "registered"].flatMap((state) => [c("empty", ["apply", "team-base"], {}, state), c("empty", ["plugin", "pull", "team-base"], {}, state)]),
  c("empty", ["plugin", "pull", "team-base", "--base-url", "http://{mock}/base//"]), c("empty", ["plugin", "pull", "team-base", "--org", "acme"]), c("empty", ["plugin", "pull", "team-base", "--as", "mine"]),
  c("empty", ["plugin", "pull", "team-base"], { HARNESSTAP_PUBLIC_CATALOG: "0" }), c("empty", ["plugin", "pull", "team-base"], { HARNESSTAP_FORCE_WIZARD: "1" }),
  // Where Node's fetch may connect another way: Rust sends nothing.
  c("empty", ["plugin", "pull", "team-base"], { NODE_USE_ENV_PROXY: "1", HTTP_PROXY: "http://127.0.0.1:9" }), c("empty", ["plugin", "pull", "team-base"], { NODE_OPTIONS: "--no-warnings" }),
].map(({ env, ...one }) => ({ ...one, env: { HTTP_PROXY: null, HTTPS_PROXY: null, http_proxy: null, https_proxy: null, NODE_USE_ENV_PROXY: null, HARNESSTAP_CLOUD_URL: "http://{mock}", ...env } }));

/** A server that answers with `name` (then `empty` after a redirect) and keeps the requests. */
async function mock(name) {
  const requests = [];
  const server = createServer((socket) => {
    const index = requests.push(null) - 1;
    let head = "";
    socket.on("error", () => {});
    socket.on("data", (data) => {
      head += data.toString("latin1");
      if (!head.endsWith("\r\n\r\n")) return;
      const [line, ...lines] = head.trimEnd().split("\r\n");
      // Left out: how each client keeps the connection and which encodings it decodes.
      const headers = lines.map((l) => [l.slice(0, l.indexOf(":")).toLowerCase(), l.slice(l.indexOf(":") + 1).trim()])
        .filter(([key]) => key !== "connection" && key !== "accept-encoding").sort();
      requests[index] = { line, headers: Object.fromEntries(headers) };
      const { head: out, body } = responses[name === "redirect" && index > 0 ? "empty" : name];
      socket.end(out + body);
    });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { address: `127.0.0.1:${server.address().port}`, requests, close: () => server.close() };
}

function snapshot(home) {
  const files = {};
  const walk = (dir, rel) => {
    for (const name of readdirSync(dir).sort()) {
      const full = join(dir, name);
      if (statSync(full).isDirectory()) {
        files[`${rel}${name}/`] = true;
        walk(full, `${rel}${name}/`);
      } else {
        files[`${rel}${name}`] = /\.db(-wal|-shm|-journal)?$/.test(name) ? "<db>" : readFileSync(full, "utf8");
      }
    }
  };
  walk(home, "");
  const tables = {};
  const dbPath = join(home, ".harnesstap", "harnesstap.db");
  if (existsSync(dbPath)) {
    const db = new DatabaseSync(dbPath);
    for (const { name } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all()) {
      const rows = db.prepare(`SELECT * FROM "${name}"`).all();
      if (rows.length) tables[name] = rows;
    }
    db.close();
  }
  return { files, tables };
}
async function sandboxed(home, args, extra = {}) {
  // env takes its -u options before the assignments.
  const entries = Object.entries(extra).sort(([, a], [, b]) => (a === null ? 0 : 1) - (b === null ? 0 : 1));
  const envArgs = entries.flatMap(([k, v]) => (v === null ? ["-u", k] : [`${k}=${v}`]));
  const out = await run("bash", [sandbox, "env", ...envArgs, "node", bin, ...args], {
    timeout: 60000,
    cwd: join(home, "proj"),
    env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
  }).then((done) => ({ ...done, code: 0 }), (error) => error);
  if (typeof out.code !== "number") throw out;
  return out;
}

for (const key of Object.keys(process.env)) {
  if (key.startsWith("HARNESSTAP_")) throw new Error(`unset ${key}`);
}
const results = new Array(cases.length);
const befores = {};
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { state, args, response, env } = cases[i];
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    for (const [path, content] of Object.entries(states[state].files ?? {})) {
      mkdirSync(resolve(home, path, ".."), { recursive: true });
      writeFileSync(join(home, path), content);
    }
    if (states[state].sql) {
      await sandboxed(home, ["zzz-setup"]);
      const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
      db.exec(states[state].sql);
      db.close();
    }
    const before = snapshot(home);
    befores[state] ??= before;
    const { address, requests, close } = await mock(response);
    const at = (text) => text?.replace("{mock}", address) ?? null;
    const out = await sandboxed(home, args.map(at), Object.fromEntries(Object.entries(env).map(([k, v]) => [k, at(v)])));
    close();
    const norm = (value) => JSON.parse(JSON.stringify(value).replaceAll(address, "{mock}").replaceAll(home, "$HOME"));
    const after = snapshot(home);
    results[i] = norm({ state, args, env, response, requests, stdout: out.stdout, stderr: out.stderr, code: out.code });
    if (JSON.stringify(after) !== JSON.stringify(before)) results[i].after = norm(after);
    rmSync(home, { recursive: true, force: true });
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
writeFileSync(join(here, "fixtures", "catalog-name-runs.json"), `${JSON.stringify({ responses, states: befores, runs: results }, null, 1)}\n`);
console.log(`${results.length} catalog name runs`);
