// Records `plugin check` of dist/bin.js (built with HT_RELEASE=1) on plugins and links of a
// catalog, for tests/catalog_check.rs. The catalog is a server of this script: a run lists its
// answers by request, given in order, the last one again and again. Each run gets its own HOME
// and library; it records the output, the exit code, the requests, what the library holds after
// and the files the check writes, with the server as <root>
// and the times of the run as <ts>. The tokens are made up. No network:
// record with `--network none`, on Linux in Docker as user `node`:
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w \
//     node:24 sh -c 'umask 022; node rust/cli-rs/tests/make-catalog-check-fixtures.mjs'
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";

const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const HOME = "/tmp/ht-cli-catalog-check";

const plugin = (name, version, more = {}) => ({ name, version, origin: "catalog", ...more });
const at = (slug) => ({ origin_locator: `acme/tools/${slug}` });
const link = (kind, ref, version) => ({ origin: "authored", upstream_kind: kind, upstream_ref: ref, upstream_version_at_link: version });
const libraries = {
  empty: [],
  mixed: [
    plugin("older", "1.0.0", at("older")),
    plugin("same", "1.2.0", at("same")),
    plugin("stored", "1.0.0", { ...at("stored"), origin_fingerprint: "1.3.0", origin_fingerprint_kind: "catalog_version" }),
    plugin("moved", "1.0.0", { ...at("moved"), origin_fingerprint: "1.0.0", origin_fingerprint_kind: "catalog_version" }),
    plugin("twin-a", "1.0.0", at("twin")), plugin("twin-b", "1.1.0", at("twin")),
    plugin("by-org", "1.0.0", { org_slug: "acme", catalog_slug: "tools", ap_name: "slugged" }),
    plugin("nowhere", "1.0.0", { origin: "upstream" }),
    plugin("mine", "0.1.0", { origin: "authored" }),
    plugin("forked", "0.2.0", link("fork", "acme/tools/base@^1.0.0", "1.0.0")),
    plugin("extended", "0.3.0", link("extends", "acme/tools/base@^1.0.0", "1.1.0")),
    plugin("child", "0.4.0", link("extends", "absent@^1.0.0", "1.0.0")),
  ],
  links: [
    plugin("minor", "0.1.0", link("fork", "acme/tools/minor@^1.0.0", "1.0.0")),
    plugin("major", "0.1.0", link("fork", "acme/tools/major@^1.0.0", "1.0.0")),
    plugin("yanked", "0.1.0", link("fork", "acme/tools/yanked@^1.0.0", "1.0.0")),
    plugin("gone", "0.1.0", link("fork", "acme/tools/gone@^1.0.0", "1.0.0")),
    plugin("any", "0.1.0", link("extends", "acme/tools/any@nonsense", "")),
  ],
  one: [plugin("solo", "1.0.0", at("solo"))],
};

const list = (kind, slug, cursor = "") => `GET /api/${kind}/plugins?catalog=tools&limit=50${cursor && `&cursor=${cursor}`}&org=acme&selector=acme%2Ftools%2F${slug}`;
const row = (slug, latestVersion, more = {}) => ({ orgSlug: "acme", catalogSlug: "tools", slug, latestVersion, ...more });
const page = (plugins, nextCursor = null) => ({ body: JSON.stringify({ plugins, nextCursor }) });
const UPDATES = "POST /api/catalog/updates-since";
const RENEW = "POST /api/cli/token/refresh";
const items = (...rows) => ({ body: JSON.stringify({ items: rows }), headers: { ETag: '"e1"' } });
const latest = { older: "1.2.0", same: "1.2.0", stored: "1.3.0", moved: "2.0.0", twin: "1.1.0", slugged: "1.0.0" };
const lists = (kind) => Object.fromEntries(Object.entries(latest).map(([slug, version]) => [list(kind, slug), [page([row(slug, version)])]]));
const found = items({ ref: "acme/tools/older", constraint: "^1.0.0", latest_in_range: "1.2.0" }, { ref: "acme/tools/base", latest_in_range: "1.1.0", latest_major: "2.0.0" });
const solo = { ref: "acme/tools/solo", constraint: "^1.0.0", latest_in_range: "1.4.0", latest_major: null };
const failed = (status, body, headers = {}) => ({ [list("public", "solo")]: [{ status, body, headers }], [UPDATES]: [{ status, body, headers }] });
const error = (value) => JSON.stringify({ error: value });
const signedIn = (more = {}) => ({ default_account: "me", accounts: { me: { cloudBaseUrl: "<root>", accessToken: "fake-1", refreshToken: "fake-r1", ...more } } });
const J = ["--format", "json"];
const C = ["plugin", "check"];
const both = (run) => [run, { ...run, args: [...run.args, ...J] }];

const runs = [
  ...both({ library: "empty", args: C, stub: {} }),
  ...both({ library: "mixed", args: C, stub: { ...lists("public"), [UPDATES]: [found] } }),
  ...both({ library: "mixed", args: [...C, "older"], stub: { ...lists("public"), [UPDATES]: [found] } }),
  ...both({ library: "mixed", args: [...C, "twin-a"], stub: { [UPDATES]: [items()] } }),
  { library: "mixed", args: [...C, "forked"], stub: { [UPDATES]: [found] } },
  { library: "mixed", args: [...C, "mine"], stub: {} },
  { library: "mixed", args: ["layer", "check", "older"], stub: { ...lists("public"), [UPDATES]: [found] } },
  { library: "mixed", args: [...C, "nobody"], stub: {} },
  ...both({ library: "mixed", args: C, accounts: signedIn(), stub: { ...lists("catalog"), [UPDATES]: [found] } }),
  ...both({ library: "links", args: C, stub: { [UPDATES]: [items(
    { ref: "acme/tools/minor", constraint: "^1.0.0", latest_in_range: "1.5.0", latest_major: "2.0.0" },
    { ref: "acme/tools/major", constraint: "^1.0.0", latest_in_range: "1.0.0", latest_major: "3.0.0" },
    { ref: "acme/tools/yanked", constraint: "^1.0.0", latest_in_range: "1.9.0", latest_in_range_yanked: true },
    { ref: "acme/tools/gone", constraint: "^9.0.0", latest_in_range: "9.0.0" },
    { ref: "acme/tools/any", latest_in_range: "0.0.1", latest_major: "not-a-version" },
  )] } }),
  { library: "one", args: C, note: "second page", stub: { [list("public", "solo")]: [page([row("other", "3.0.0"), row("solo", null)], "c2")], [list("public", "solo", "c2")]: [page([row("solo", "1.4.0")])], [UPDATES]: [items(solo)] } },
  { library: "one", args: C, note: "a renewed token", accounts: signedIn(), stub: { [list("catalog", "solo")]: [{ status: 401 }, page([row("solo", "1.4.0")])], [RENEW]: [{ body: JSON.stringify({ access_token: "fake-2", refresh_token: "fake-r2" }) }], [UPDATES]: [items(solo)] } },
  { library: "one", args: [...C, ...J], note: "a token that is not renewed", accounts: signedIn(), stub: { [list("catalog", "solo")]: [{ status: 401 }], [RENEW]: [{ status: 401 }], [UPDATES]: [items(solo)] } },
  { library: "one", args: [...C, ...J], note: "refused on updates", accounts: signedIn(), stub: { [list("catalog", "solo")]: [page([row("solo", "1.4.0")])], [UPDATES]: [{ status: 401, body: error({ code: "unauthorized", message: "Token expired" }) }] } },
  ...both({ library: "one", args: C, note: "an older server", stub: { [list("public", "solo")]: [page([row("solo", "1.4.0")])], [UPDATES]: [{ status: 404, body: "<html>" }] } }),
  { library: "one", args: [...C, ...J], note: "an older server without the plugin", stub: { [list("public", "solo")]: [page([])], [UPDATES]: [{ status: 405 }] } },
  { library: "one", args: [...C, ...J], note: "an older server that fails", stub: failed(501, "") },
  { library: "one", args: C, note: "500", stub: failed(500, "oops", { "x-request-id": "r-9" }) },
  ...[error({ code: "denied", message: "No access", requestId: "r-1" }), error("bad"), '{"code":"slow","message":"Later","requestId":"r-2"}', "[]", "null"].map((body) => ({ library: "one", args: [...C, ...J], note: `403 ${body}`, stub: failed(403, body) })),
  ...[error({ code: "catalog_not_found" }), error({ code: "catalog_not_found", message: "acme/tools" }), error({ code: "not_found", message: "x", requestId: "r-3" }), error({ code: "not_found" })].map((body) => ({ library: "one", args: [...C, ...J], note: `404 ${body}`, stub: failed(404, body) })),
  { library: "one", args: [...C, ...J], note: "updates that are not JSON", stub: { [list("public", "solo")]: [page([row("solo", "1.4.0")])], [UPDATES]: [{ body: "<html>" }] } },
  { library: "one", args: [...C, ...J], note: "304 with a cache", cached: true, stub: { [list("public", "solo")]: [page([row("solo", "1.4.0")])], [UPDATES]: [{ status: 304 }] } },
  { library: "one", args: [...C, ...J], note: "a cache that is replaced", cached: true, stub: { [list("public", "solo")]: [page([row("solo", "1.5.0")])], [UPDATES]: [items({ ...solo, latest_in_range: "1.5.0" })] } },
  { library: "one", args: [...C, ...J], note: "304 without a cache", stub: { [list("public", "solo")]: [page([row("solo", "1.4.0")])], [UPDATES]: [{ status: 304 }] } },
  { library: "one", args: [...C, "--refresh", ...J], stub: { [list("public", "solo")]: [page([row("solo", "1.4.0")])], [UPDATES]: [items(solo)] } },
];

const COLUMNS = ["name", "version", "origin", "origin_locator", "origin_fingerprint", "origin_fingerprint_kind", "org_slug", "catalog_slug", "ap_name", "upstream_kind", "upstream_ref", "upstream_version_at_link"];
const cacheOf = (item) => JSON.stringify({ older: { etag: "x", items: [] }, [`<root>\npublic\n${JSON.stringify({ selectors: [{ ref: "acme/tools/solo", version: "1.0.0", constraint: "^1.0.0" }] })}`]: { etag: '"e0"', items: [item] } });

let current = { stub: {}, seen: [] };
const server = createServer((req, res) => {
  const chunks = [];
  req.on("data", (chunk) => chunks.push(chunk));
  req.on("end", () => {
    const key = `${req.method} ${req.url}`;
    const { authorization, "if-none-match": etag, accept, "content-type": type } = req.headers;
    current.seen.push({ request: key, authorization, etag, accept, type, body: Buffer.concat(chunks).toString() });
    const answers = current.stub[key] ?? [{ status: 418, body: "unexpected" }];
    const before = current.seen.filter((r) => r.request === key).length - 1;
    const { status = 200, headers = {}, body = "" } = answers[Math.min(before, answers.length - 1)];
    res.writeHead(status, { ...headers, Connection: "close" });
    res.end(status === 304 ? undefined : body);
  });
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const root = `http://127.0.0.1:${server.address().port}`;
const real = (text) => text.replaceAll("<root>", root);
const shown = (text) => text.replaceAll(root, "<root>")
  .replace(/("checked_at": "|"accessTokenExpiresAt": )[^",\n]*/g, "$1<ts>");

function run(args) {
  return new Promise((done) => {
    const unset = ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy", "NODE_USE_ENV_PROXY"].flatMap((name) => ["-u", name]);
    const child = spawn("bash", [join(repo, "rust", "run-sandboxed.sh"), "env", ...unset, `HARNESSTAP_CLOUD_URL=${root}`, "HARNESSTAP_SKIP_UPDATE_CHECK=1", "node", join(repo, "dist", "bin.js"), ...args], { cwd: HOME, env: { ...process.env, HT_SANDBOX_HOME: HOME } });
    let [stdout, stderr] = ["", ""];
    child.stdout.on("data", (d) => (stdout += d));
    child.stderr.on("data", (d) => (stderr += d));
    child.on("close", (code) => done({ stdout, stderr, code }));
  });
}
const file = (path) => (existsSync(path) ? shown(readFileSync(path, "utf8")) : null);
const recorded = [];
for (const { library, args, accounts, cached, note, stub } of runs) {
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(`${HOME}/.harnesstap/cache`, { recursive: true });
  current = { stub: {}, seen: [] };
  await run(["plugin", "list"]);
  const plugins = libraries[library];
  const db = new DatabaseSync(`${HOME}/.harnesstap/harnesstap.db`);
  plugins.forEach((plugin, i) => {
    const row = { id: `P${String(i).padStart(25, "0")}`, created_at: "2026-01-01", updated_at: "2026-01-01", ...Object.fromEntries(COLUMNS.map((c) => [c, plugin[c] ?? ""])) };
    db.prepare(`INSERT INTO plugins (${Object.keys(row).join(", ")}) VALUES (${Object.keys(row).map(() => "?").join(", ")})`).run(...Object.values(row));
  });
  const before = { accounts: accounts && JSON.stringify(accounts), cache: cached && cacheOf({ ref: "acme/tools/solo", constraint: "^1.0.0", latest_in_range: "1.4.0" }) };
  if (before.accounts) writeFileSync(`${HOME}/.harnesstap/cloud-accounts.json`, real(before.accounts), { mode: 0o600 });
  // A cache's key holds the server inside a JSON text.
  if (before.cache) writeFileSync(`${HOME}/.harnesstap/cache/updates-since.json`, real(before.cache));
  current = { stub, seen: [] };
  const done = await run(args);
  recorded.push({
    library, args, note, stub, plugins, before,
    stdout: shown(done.stdout), stderr: shown(done.stderr), code: done.code, requests: current.seen,
    after: {
      accounts: file(`${HOME}/.harnesstap/cloud-accounts.json`),
      cache: file(`${HOME}/.harnesstap/cache/updates-since.json`),
      plugins: db.prepare("SELECT name, origin_locator, origin_fingerprint, origin_fingerprint_kind FROM plugins ORDER BY id").all().map((r) => Object.values(r).join("|")),
      checks: db.prepare("SELECT plugin_name, ref, local_version, latest_in_range, latest_major, status, dismissed_version, message FROM upstream_checks ORDER BY plugin_name, ref").all().map((r) => Object.values(r).join("|")),
      notifications: db.prepare("SELECT kind, title, body, plugin_name, payload FROM notifications ORDER BY plugin_name, kind").all().map((r) => Object.values(r).join("|")),
    },
  });
  db.close();
  console.log(`${library} ${args.join(" ")} ${note ?? ""}: ${done.code}, ${current.seen.length} requests`);
}
server.close();
writeFileSync(join(here, "fixtures", "catalog-check-runs.json"), `${JSON.stringify(recorded, null, 1)}\n`);
rmSync(HOME, { recursive: true, force: true });
