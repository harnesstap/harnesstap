// Records `mcp search`, `list` and `show` of dist/bin.js, built with HT_RELEASE=1, against a mock
// MCP Registry on 127.0.0.1 with the fake data below, for tests/fixtures.rs
// (`mcp_registry_runs_match_the_original`). Each run gets its own HOME and its own mock: the nth
// connection gets the nth of the run's responses (the last one repeats), byte for byte, and the
// requests the mock received are recorded with the output. `{mock}` stands for its address. The
// sandbox's proxy variables are unset unless the run sets them, so Node's fetch connects directly.
// Writes tests/fixtures/mcp-registry-runs.json.
// Record on Linux in Docker as user `node`, with the node_modules volume and the build of
// make-catalog-lookup-fixtures.mjs, with no network (loopback still works):
//   docker run --rm --network none --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w \
//     node:24 sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-mcp-registry-fixtures.mjs'
import { execFile } from "node:child_process";
import { mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { gzipSync } from "node:zlib";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-mcp-registry";

const http = (status, body, { headers = [], length } = {}) => {
  const bytes = Buffer.isBuffer(body) ? body : Buffer.from(body);
  const lines = [`HTTP/1.1 ${status}`, "Content-Type: application/json", ...headers, `Content-Length: ${length ?? bytes.length}`];
  return { head: `${lines.join("\r\n")}\r\n\r\n`, ...(Buffer.isBuffer(body) ? { hex: body.toString("hex") } : { body }) };
};
const ok = (value) => http("200 OK", typeof value === "string" ? value : JSON.stringify(value));
const page = (servers, metadata) => ok({ servers, ...(metadata === undefined ? {} : { metadata }) });
const hit = (name, description, version = "1.0.0", rest = {}) => ({ server: { name, description, version, ...rest }, _meta: { "x/official": { isLatest: true } } });
const doc = (rest) => ok({ server: { name: "io.example/tool", version: "1.2.3", description: "A tool", ...rest }, _meta: {} });
const npm = (rest) => doc({ packages: [{ registryType: "npm", identifier: "@example/tool", version: "1.2.3", ...rest }] });

const plain = [hit("io.example/alpha", "First server"), hit("com.example/beta", "Second server", "2.0.0-rc.1"), hit("io.example/Alpha", "")];
// Registry text Rust does not print: it could drive the terminal, or the shell the "Next page"
// command is pasted in.
const terminal = { newline: "a\nb", escape: "a\u001b[2Jb", bell: "a\u0007b", delete: "a\u007fb", c1: "a\u009b2Jb", bidi: "a\u202eb", isolate: "a\u2066b", alm: "a\u061cb", lrm: "a\u200eb", rlm: "a\u200fb", "line-separator": "a\u2028b", "paragraph-separator": "a\u2029b" };
const shell = { dollar: "a$(id)", quote: "a\"b", percent: "a%PATH%b", "smart-quote": "a\u201db", space: "a b", backtick: "a`id`", bang: "a!b", backslash: "a\\b", "cursor-newline": "a\nb", "cursor-escape": "a\u001b[2J" };
const responses = {
  plain: page(plain, { count: 3 }),
  next: page(plain, { nextCursor: "io.example/Alpha:1.0.0", count: 3 }),
  "next-quoted": page(plain, { nextCursor: "a b\"c\\d$(x)", count: 3 }),
  "next-safe": page(plain, { nextCursor: "azAZ09_./:@+=,-" }),
  "next-spaced": page(plain, { nextCursor: "a b'c'd;e&f|g\u00e9" }),
  ...Object.fromEntries(Object.entries(terminal).map(([name, text]) => [name, page([hit("io.example/x", text)])])),
  ...Object.fromEntries(Object.entries(shell).map(([name, nextCursor]) => [name, page([], { nextCursor })])),
  "name-escape": page([hit(terminal.escape, "x")]), "version-escape": page([hit("io.example/x", "x", terminal.escape)]),
  empty: page([], { count: 0 }),
  "empty-next": page([], { nextCursor: "more" }),
  bare: page(plain),
  long: page([
    hit(`io.example/${"long-name-".repeat(8)}`, "word ".repeat(40), `1.0.0-${"beta".repeat(8)}`),
    hit("io.example/short", "Fits"),
    hit("io.example/edge", "x".repeat(48)), hit("io.example/over", "y".repeat(49)),
  ]),
  latin: page([hit("io.example/caf\u00e9", "Acc\u00e8s \u00e0 l\u2019API \u2014 \u201cquoted\u201d \u2026"), hit("io.example/e\u0301", "combining e\u0301e\u0301 \u00a0 nbsp \u200b zero width"), hit("io.example/\u0130\u0131\u00df", "\u0440\u0443\u0441\u0441\u043a\u0438\u0439 \u05e2\u05d1\u05e8\u05d9\u05ea \u0627\u0644\u0639\u0631\u0628\u064a\u0629")]),
  wide: page([hit("io.example/\u65e5\u672c\u8a9e", "\u65e5\u672c\u8a9e\u306e\u8aac\u660e\u6587 \ud55c\uad6d\uc5b4 \uff21\uff22\uff23"), hit("io.example/emoji", "\ud83d\ude80 ship \ud83d\udc4d\ud83c\udffd \ud83d\udc68\u200d\ud83d\udc69\u200d\ud83d\udc67 \ud83c\uddeb\ud83c\uddf7 \u2764\ufe0f"), hit("io.example/wide-long", "\u65e5\u672c\u8a9e".repeat(20)), hit("io.example/emoji-long", `x${"\ud83d\ude80".repeat(30)}`)]),
  // The cut falls between the two halves of a surrogate pair: a lone half is printed as U+FFFD.
  cut: page([hit("io.example/cut", `${"x".repeat(36)}\ud83d\ude80${"y".repeat(20)}`)]),
  lines: page([hit("io.example/lines", "First line\nSecond line\n\nFourth"), hit("io.example/crlf\r\n", "a\r\nb\rc\td\u000be"), hit("io.example/sep", "a\u2028b\u2029c\u0085d")]),
  control: page([hit("io.example/\u001b[31mred\u001b[0m", "\u001b[1mbold\u001b[22m \u001b]0;title\u0007 \u001b[2J\u001b[H \u0007\b\u0000\u007f\u009b31m"), hit("io.example/sgr-long", `\u001b[32m${"green ".repeat(20)}`), hit("io.example/link", "\u001b]8;;http://example.com\u0007link\u001b]8;;\u0007"), hit("io.example/open\u001b[41m", "after")]),
  // Missing and wrongly typed fields, entries with and without `server`.
  odd: ok({ servers: [
    null, 1, "x", [], {}, { server: null }, { server: [] }, { server: { name: "" } }, { server: { name: 3 } },
    { name: "io.example/flat" }, { name: "io.example/outer", server: "x" }, { name: "io.example/outer", server: { name: "io.example/inner" } },
    hit("io.example/types", 5, ["1"], { title: 4, packages: {}, remotes: "x" }), hit("io.example/blank", "", "", { title: "" }),
    hit("io.example/packages", " ", "1", { title: "T", packages: [null, {}, { identifier: "" }, { identifier: "i", registryType: 1, transport: {} }], remotes: [null, {}, { url: "" }, { url: "u", type: 1, headers: {} }] }),
  ], metadata: { nextCursor: "", count: "3" } }),
  "count-float": page([], { count: 1.5 }), "count-big": page([], { count: 12345678901234567890 }), "count-negative": page([], { count: -4 }),
  "metadata-list": page([], []), "duplicate-keys": ok("{\"servers\":[],\"metadata\":{\"count\":1},\"servers\":[{\"name\":\"io.example/second\",\"name\":\"io.example/last\"}]}"),
  "no-servers": ok({ metadata: {} }), "servers-object": ok({ servers: {} }), array: ok([]), "json-null": ok("null"), "json-string": ok("\"x\""),
  // Read by JSON.parse or printed by the original in a way Rust leaves to it.
  replaced: page([hit("io.example/fffd", "bad \ufffd char")]),
  "lone-surrogate": ok("{\"servers\":[{\"name\":\"io.example/\\ud800\"}]}"),
  proto: ok("{\"server\":{\"name\":\"io.example/proto\",\"packages\":[{\"registryType\":\"npm\",\"identifier\":\"x\",\"environmentVariables\":[{\"name\":\"__proto__\",\"default\":\"v\"}]}]}}"),
  deep: ok(`{"servers":[],"x":${"[".repeat(200)}${"]".repeat(200)}}`),
  bom: http("200 OK", Buffer.from("\ufeff{\"servers\":[]}")),
  "not-utf8": http("200 OK", Buffer.from("{\"servers\":[{\"name\":\"caf\u00e9\"}]}", "latin1")),
  html: ok("<html></html>"), blank: ok(""), "no-content": { head: "HTTP/1.1 204 No Content\r\n\r\n", body: "" },
  truncated: http("200 OK", "{\"servers\":[]}", { length: 100 }),
  gzip: http("200 OK", gzipSync(JSON.stringify({ servers: plain })), { headers: ["Content-Encoding: gzip"] }),
  chunked: { head: "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n", body: "5\r\n{\"ser\r\na\r\nvers\": []}\r\n0\r\n\r\n" },
  created: http("201 Created", "{\"servers\":[]}"),
  404: http("404 Not Found", "{\"title\":\"Not Found\"}"), 500: http("500 Internal Server Error", "{}"), 429: http("429 Too Many Requests", "{}", { headers: ["Retry-After: 1"] }),
  redirect: http("302 Found", "", { headers: ["Location: /moved"] }),
  // `mcp show`.
  remote: doc({ title: "Tool", remotes: [{ type: "streamable-http", url: "https://mcp.example.com/mcp", headers: [
    { name: "Authorization", isSecret: true, description: "Token" }, { name: "X-Api-Key" }, { name: "X-Team", value: "{team_id}-{x}" }, { name: "X-Env", value: "TOKEN={anything here}" },
    { name: "2" }, { name: "1", value: "one" }, { name: "X-Team", value: "last" }, { name: "x--y z\u00e9" }, { value: "no name" }, 4,
  ] }, { type: "sse", url: "https://second.example.com" }], packages: [{ registryType: "npm", identifier: "x" }] }),
  flat: ok({ name: "io.example/flat", remotes: [{ url: "https://flat.example.com" }] }),
  npm: npm({}),
  "npm-unscoped": npm({ identifier: "tool@3", runtimeHint: " npx ", runtimeArguments: [{ type: "positional", value: "-y" }, { type: "named", name: "quiet" }] }),
  "npm-hint": npm({ runtimeHint: "bunx", version: "" }),
  "npm-args": npm({
    runtimeArguments: [{ type: "named", name: "--node-options", value: "--max={size}", variables: { size: { default: "1", description: "Size", format: "number", isRequired: true, isSecret: false, extra: 1 }, "7": {}, skip: 3 } }],
    packageArguments: [
      { type: "positional", valueHint: "DIR={path to dir}" }, { type: "positional", value_hint: "hint", is_required: true }, { type: "positional", default: "fallback" },
      { type: "named", name: "opt", value: "{gone}", isRequired: false, variables: { gone: { isRequired: false } } },
      { type: "named", name: "kept", value: "a{gone}b", variables: { gone: { isRequired: false } } },
      { type: "named", name: "secret", value: "{key}", variables: { key: { default: "shown?", isSecret: true } } },
      { type: "named", name: "bare" }, { name: "-v" }, { name: "word" }, { type: "named", name: "off", isRequired: false }, { type: "named", value: "nameless" },
      { name: "--x", value: "{constructor} {a-b} {} {UPPER_1}" }, {}, null, "x",
    ],
    environmentVariables: [
      { name: "API_KEY", isSecret: true, isRequired: true, description: "Key", default: "d" }, { name: "REGION", default: "eu" }, { name: "OPTIONAL", isRequired: false },
      { name: "NEEDED" }, { name: "OPT_SECRET", isRequired: false, isSecret: true }, { name: "10", default: "ten" }, { name: "9", default: "nine" }, { name: "" }, {},
    ],
  }),
  "npm-remote": npm({ transport: { type: "SSE", url: "http://127.0.0.1:3000/sse", headers: [{ name: "authorization" }] }, environmentVariables: [{ name: "PORT", default: "3000" }] }),
  "npm-remote-no-url": npm({ transport: { type: "sse" } }),
  oci: doc({ packages: [{ registryType: "OCI", identifier: "docker.io/example/tool:1", version: "1", runtimeArguments: [{ type: "named", name: "-e", value: "TOKEN={token}" }], transport: { type: "stdio" } }] }),
  "oci-flags": doc({ packages: [{ registryType: "oci", identifier: "example/tool", runtimeArguments: [{ value: "-i" }] }] }),
  "oci-podman": doc({ packages: [{ registryType: "oci", identifier: "example/tool", runtimeHint: "podman" }] }),
  pypi: doc({ packages: [{ registryType: "mcpb", identifier: "x.mcpb" }, { registryType: "pypi", identifier: "example-tool", version: "0.1", packageArguments: [{ value: "--serve" }] }] }),
  nuget: doc({ packages: [{ registryType: "nuget", identifier: "Example.Tool", version: "0.1" }] }),
  "other-hint": doc({ packages: [{ registryType: "cargo", identifier: "example-tool", version: "0.1", runtimeHint: "cargo-run" }] }),
  "other-no-hint": doc({ packages: [{ registryType: "mcpb", identifier: "x.mcpb", runtimeHint: "  " }] }),
  nothing: doc({}),
  "nothing-escape": doc({ name: terminal.escape }),
  "args-escape": npm({ packageArguments: [{ value: terminal.escape }] }), "url-bidi": doc({ remotes: [{ url: terminal.bidi }] }),
  "hint-bell": npm({ runtimeHint: terminal.bell }), "title-newline": doc({ title: terminal.newline, remotes: [{ url: "u" }] }), "header-escape": doc({ remotes: [{ url: "u", headers: [{ name: "X", value: terminal.escape }] }] }),
  "no-version": doc({ version: undefined, remotes: [{ url: "https://mcp.example.com" }] }),
  "show-text": doc({ name: "io.example/\u65e5\u672c\u8a9e", title: "\ud83d\ude80 \u001b[31mred\u001b[0m", description: "line one\nline two\r\n\u0007\u2028\"quoted\" \\ \u007f\u0000", remotes: [{ url: "https://mcp.example.com/\u00e9" }] }),
};

const color = { NO_COLOR: null, FORCE_COLOR: "1" };
const list = (response, args = [], env = {}) => ({ args: ["mcp", "list", ...args], response, env });
const show = (response, args = [], env = {}) => ({ args: ["mcp", "show", "io.example/tool", ...args], response, env });
const both = (make, names) => names.flatMap((name) => [make(name), make(name, ["--format", "json"])]);
const at = (url) => ({ HARNESSTAP_MCP_REGISTRY_URL: url });
const search = (response, args, env = {}) => ({ args: ["mcp", "search", ...args], response, env });
const proxy = { HTTP_PROXY: "http://127.0.0.1:9", NODE_USE_ENV_PROXY: "1" };
const cases = [
  ...both(list, ["plain", "next", "next-quoted", "empty", "empty-next", "bare", "long", "latin", "wide", "cut", "lines", "control", "odd"]),
  ...both(list, ["count-float", "count-big", "count-negative", "metadata-list", "duplicate-keys", "no-servers", "servers-object", "array", "json-null", "json-string"]),
  ...both(list, ["replaced", "lone-surrogate", "deep", "bom", "not-utf8", "html", "blank", "no-content", "truncated", "gzip", "chunked", "created", "404", "500", "429"]),
  { ...list("redirect"), then: "plain" },
  ...["next", "empty-next", "long", "wide", "control"].map((name) => list(name, [], color)),
  list("plain", ["--format", "xml"]), list("plain", ["--limit", "5", "--cursor", "a b&c=\u00e9"]), list("plain", ["--limit", "", "--cursor", ""]),
  list("plain", [], at("http://{mock}/")), list("plain", [], at(" http://{mock}/base//")), list("plain", [], at("http://{mock}/base?x=1#frag")), list("plain", [], at("http://{mock}/caf\u00e9 |x")),
  search("next", ["git hub"]), search("next", [" -x\u00e9\"$ ", "--format", "json"]), search("next", ["a&b=c+d", "--limit", "100"]), search("plain", ["x", "--cursor", "c"]),
  search("next", ["github"], color), search("empty", ["nope"]), search("404", ["x"]), search("plain", ["x", "--format", "xml"]),
  ...both(show, ["remote", "flat", "npm", "npm-unscoped", "npm-hint", "npm-args", "npm-remote", "npm-remote-no-url", "oci", "oci-flags", "oci-podman", "pypi", "nuget", "other-hint", "other-no-hint", "nothing", "no-version", "show-text", "proto", "json-null", "empty", "404"]),
  show("npm-args", [], color), show("npm", ["--format", "xml"]), show("nothing", ["--format", "xml"]),
  { args: ["mcp", "show", " io.example/t\u00e9 (x)@1.0/2 "], response: "npm", env: {} }, { args: ["mcp", "show", "a/b@1.0+build"], response: "json-string", env: {} },
  list("next-safe"), list("next-spaced"), ...both(list, [...Object.keys(terminal), ...Object.keys(shell), "name-escape", "version-escape"]), search("dollar", ["x"]),
  // The user's own query is not the registry's.
  search("next", ["$HOME `x`!"]),
  ...both(show, ["nothing-escape", "args-escape", "url-bidi", "hint-bell", "title-newline", "header-escape"]),
  // Where Node's fetch may connect another way: Rust sends nothing.
  list("plain", [], proxy), list("plain", [], { NODE_OPTIONS: "--no-warnings" }),
  list("plain", [], { NODE_USE_ENV_PROXY: "1" }), list("plain", [], { HTTP_PROXY: "http://127.0.0.1:9" }),
].map(({ env, ...one }) => ({ ...one, env: { HTTP_PROXY: null, HTTPS_PROXY: null, http_proxy: null, https_proxy: null, NODE_USE_ENV_PROXY: null, HARNESSTAP_MCP_REGISTRY_URL: "http://{mock}", ...env } }));

/** A server that answers from `names` and keeps the request heads it got. */
async function mock(names) {
  const requests = [];
  const server = createServer((socket) => {
    const name = names[Math.min(requests.length, names.length - 1)];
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
      const { head: out, body, hex } = responses[name];
      socket.end(Buffer.concat([Buffer.from(out), hex === undefined ? Buffer.from(body) : Buffer.from(hex, "hex")]));
    });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { address: `127.0.0.1:${server.address().port}`, requests, close: () => server.close() };
}

for (const key of Object.keys(process.env)) {
  if (key.startsWith("HARNESSTAP_")) throw new Error(`unset ${key}`);
}
const results = new Array(cases.length);
rmSync(BASE, { recursive: true, force: true });
let next = 0;
async function worker() {
  while (next < cases.length) {
    const i = next++;
    const { args, response, then, env } = cases[i];
    const names = then ? [response, then] : [response];
    const { address, requests, close } = await mock(names);
    const home = join(BASE, String(i));
    mkdirSync(join(home, "proj"), { recursive: true });
    // env takes its -u options before the assignments.
    const entries = Object.entries(env).sort(([, a], [, b]) => (a === null ? 0 : 1) - (b === null ? 0 : 1));
    const envArgs = entries.flatMap(([k, v]) => (v === null ? ["-u", k] : [`${k}=${v.replace("{mock}", address)}`]));
    const out = await run("bash", [sandbox, "env", ...envArgs, "node", bin, ...args], {
      timeout: 60000,
      cwd: join(home, "proj"),
      env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
    }).then((done) => ({ ...done, code: 0 }), (error) => error);
    close();
    if (typeof out.code !== "number") throw out;
    if (readdirSync(home).join() !== "proj" || readdirSync(join(home, "proj")).length) throw new Error(`${args.join(" ")} wrote files`);
    const norm = (text) => text.replaceAll(address, "{mock}");
    results[i] = { args, env, responses: names, requests: JSON.parse(norm(JSON.stringify(requests))), stdout: norm(out.stdout), stderr: norm(out.stderr), code: out.code };
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
rmSync(BASE, { recursive: true, force: true });
writeFileSync(join(here, "fixtures", "mcp-registry-runs.json"), `${JSON.stringify({ responses, runs: results }, null, 1)}\n`);
console.log(`${results.length} mcp registry runs`);
