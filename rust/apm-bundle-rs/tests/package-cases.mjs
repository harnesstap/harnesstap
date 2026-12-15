// The Agent Plugins packages make-package-fixtures.mjs records. `held` names the reason the
// Rust port refuses a package the original may read (ADR-021).
const AP = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
const MCP = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";
const HT = "com.harnesstap";

export const text = (content) => ({ encoding: "utf8", content });
export const binary = (bytes) => ({ encoding: "base64", content: Buffer.from(bytes).toString("base64") });
export const manifest = (fields = {}, ext, foreign = {}) => JSON.stringify({
  $schema: AP, name: "demo", version: "1.2.3", ...fields,
  ...(ext || Object.keys(foreign).length > 0 ? { extensions: { ...(ext ? { [HT]: ext } : {}), ...foreign } } : {}),
}, null, 2);
/** A package from `{ path: text | entry }`, with a manifest unless one is given. */
export const pkg = (files = {}, plugin = manifest()) => Object.fromEntries(
  Object.entries({ ...(plugin === null ? {} : { "plugin.json": plugin }), ...files })
    .map(([path, value]) => [path, typeof value === "string" ? text(value) : value]),
);
export const skill = (name, body = "Body\n", extra = "") => `---\nname: ${name}\ndescription: About ${name}\n${extra}---\n${body}`;
export const embed = (name, files) => Object.fromEntries(
  Object.entries(files).map(([path, entry]) => [`${HT}/embedded/${name}/${path}`, entry]),
);

const cases = [];
const add = (name, files, held) => cases.push({ name, files, ...(held ? { held } : {}) });
const ext = (e, files = {}) => pkg(files, manifest({}, e));
const mcp = (mcpServers, extra = {}) => JSON.stringify({ $schema: MCP, mcpServers, ...extra });

// ---------------------------------------------------------------- manifest
add("minimal", pkg());
add("no manifest", pkg({ "README.md": "x" }, null));
add("empty package", {});
for (const raw of ["", "{", "[]", "null", "1", "\ufeff{}", "{}", "{\"name\":\"x\",}"]) add(`manifest ${JSON.stringify(raw)}`, pkg({}, raw));
add("manifest as base64", pkg({}, binary(Buffer.from(manifest()))));
add("manifest with invalid bytes", pkg({}, binary([0x7b, 0xff, 0x7d])), "U+FFFD");
add("manifest lone surrogate", pkg({}, '{"name":"demo","description":"\\ud800"}'), "U+FFFD");
add("manifest __proto__", pkg({}, '{"name":"demo","extensions":{"com.harnesstap":{"overrides":{"versions":{"__proto__":"1"}}}}}'), "__proto__");
add("manifest too deep", pkg({}, `{"name":"demo","x":${"[".repeat(200)}${"]".repeat(200)}}`), "depth");
add("manifest number out of range", pkg({}, '{"name":"demo","x":1e999}'), "not finite");
add("every field", pkg({}, manifest({
  description: "All é 😀", author: { name: "A", email: "a@example.test", url: "https://example.test" },
  homepage: "https://example.test/h", repository: "r", license: "MIT", keywords: ["b", "a", "b"],
})));
add("empty fields", pkg({}, manifest({ description: "", author: {}, homepage: "", repository: "", license: "", keywords: [] })));
add("bad fields", pkg({}, manifest({ description: 1, author: "A", homepage: null, keywords: [1], name: "Bad Name" })));
add("bad author", pkg({}, manifest({ author: { name: 1, x: "y" } })));
add("unknown fields", pkg({}, manifest({ zed: 1, 'qu"ote': 2, "": 3, 10: 4, extensionsX: 5 })));
add("extensions not an object", pkg({}, JSON.stringify({ $schema: AP, name: "demo", version: "1.0.0", extensions: [1] })));
for (const schema of [undefined, "", null, 3, "https://example.test/x.json", "https://agent-plugins.org/schemas/9.0.0/plugin.schema.json", "https://agentplugins.org/schemas/v1/plugin.json"]) {
  add(`schema ${JSON.stringify(schema)}`, pkg({}, JSON.stringify({ ...(schema === undefined ? {} : { $schema: schema }), name: "demo", version: "1.0.0" })));
}
for (const version of [undefined, "", "1.0", "v1.2.3", " 1.2.3 ", "1.2.3-rc.1+b", "latest", 2, null]) {
  add(`version ${JSON.stringify(version)}`, pkg({}, manifest({ version })));
}

// ---------------------------------------------------------------- extension
add("extension full", ext({
  sourceName: "My Demo!", profile: true, needs: ["git", 1, "node"], defaultEnvironment: "Work",
  dependencies: [
    { name: "a" }, { name: "b@market", constraint: "^1.0.0", source: "marketplace" }, { name: "acme/cat/c", constraint: "~2", source: "catalog" },
    { name: "https://example.test/o/r.git", constraint: "main", source: "git" }, { name: "d", source: "npm", constraint: 3 },
    { constraint: "1" }, null, "e", [1], { name: "" },
  ],
  overrides: { versions: { b: "1.0.0", 2: "x", 1: "y", c: 3 }, resources: { "skill:x": "a", "rule:y": null } },
  harnessScopes: { "skill:a": ["cursor", "claude-code", "cursor", "", 3], "rule:b": "all", "rule:c": [], "rule:d": "[\"codex\"]", "rule:e": { a: 1 }, "rule:f": null },
}));
for (const e of [null, [], "x", 1, {}, { sourceName: "" }, { sourceName: 2, profile: "true", needs: "x", dependencies: {}, overrides: [], harnessScopes: [] }, { overrides: { versions: [], resources: "x" } }]) {
  add(`extension ${JSON.stringify(e)}`, pkg({}, JSON.stringify({ $schema: AP, name: "demo", version: "1.0.0", extensions: { [HT]: e } })));
}
const link = (kind, ref, at = "1.0.0") => ({ kind, ref, version_at_link: at });
add("extends", ext({ upstream: link("extends", "acme/cat/base@^1.0.0"), exclude: ["skill:b", "rule:a", "skill:b", "bad", 1, "plugin:dep", "nope:x"] }));
add("extends with no exclude", ext({ upstream: link("extends", "acme/cat/base@^1.0.0"), exclude: [] }));
add("fork ignores exclude", ext({ upstream: link("fork", "acme/cat/base@^1.0.0"), exclude: ["skill:b"] }));
for (const u of [link("mirror", "acme/cat/base@1"), link("extends", "base"), link("extends", "acme/cat/base"), link("extends", "acme/cat/base@1", "one"), { kind: "extends" }, "x", null]) {
  add(`upstream ${JSON.stringify(u)}`, ext({ upstream: u, exclude: ["skill:b"] }));
}
add("foreign extensions", pkg({
  "com.other/a.txt": "a", "com.other/b/c.bin": binary([0, 1, 2, 255]), "org.empty/x": "x", "README.md": "readme", ".hidden/x": "h",
  "docs/x.md": "not kept", "vendor/y": "kept by key", 10: "index", "9.txt": "n", "bin/tool": "#!/bin/sh\n", "com.harnesstap/note.txt": "ours",
}, manifest({}, undefined, { "com.other": { z: 1, a: [1, { b: null }], 3: "t" }, vendor: {}, "org.empty": "not an object", "org.list": [1] })));

// ---------------------------------------------------------------- skills
add("skills", pkg({
  "skills/alpha/SKILL.md": skill("alpha", "# Alpha\n\ntext\n"), "skills/alpha/scripts/run.sh": "#!/bin/sh\n", "skills/alpha/scripts/deep/x.sh": "x",
  "skills/alpha/reference/b.md": "b", "skills/alpha/references/a.md": "a", "skills/alpha/references/b.md": "b2", "skills/alpha/.hidden": "h",
  "skills/alpha/assets/.x/y": "h", "skills/alpha/assets/logo.png": binary([137, 80, 78, 71, 0]),
  "skills/beta/SKILL.md": `\ufeff---  \r\nname: beta\r\ndescription: "Beta: two"\r\nmetadata:\r\n  a: 1\r\n---\r\nCRLF body\r\n`,
  "skills/loose.md": "x", "skills/deep/er/SKILL.md": skill("er"), "skills/nofile/notes.md": "x",
}));
add("renamed skills", ext({ skillNames: { "my-skill": "My Skill", other: "", third: 3 } }, {
  "skills/my-skill/SKILL.md": skill("my-skill"), "skills/other/SKILL.md": skill("other"), "skills/third/SKILL.md": skill("third"),
}));
add("skipped skills", pkg({
  "skills/binary/SKILL.md": binary([0, 1, 2]), "skills/plain/SKILL.md": "no frontmatter", "skills/unclosed/SKILL.md": "---\nname: unclosed\ndescription: d\n",
  "skills/colon/SKILL.md": "---\nname: colon\ndescription: Steps: one, two\n---\nx", "skills/tabs/SKILL.md": "---\nname: tabs\n\tdescription: x\n---\nx",
  "skills/dup/SKILL.md": "---\nname: dup\nname: dup\ndescription: x\n---\n", "skills/list/SKILL.md": "---\n- a\n---\n", "skills/text/SKILL.md": "---\njust text\n---\n",
  "skills/badflow/SKILL.md": "---\nname: [a\n---\n", "skills/unkquote/SKILL.md": "---\nname: \"a\n---\n", "skills/tag/SKILL.md": "---\nname: !foo bar\n---\n",
  "skills/noname/SKILL.md": "---\ndescription: d\n---\n", "skills/numname/SKILL.md": "---\nname: 12\ndescription: d\n---\n", "skills/mismatch/SKILL.md": skill("other"),
  "skills/Upper/SKILL.md": skill("Upper"), "skills/nodesc/SKILL.md": "---\nname: nodesc\n---\n", "skills/datedesc/SKILL.md": "---\nname: datedesc\ndescription: 2024-01-02\n---\n",
  "skills/long/SKILL.md": `---\nname: long\ndescription: ${"é".repeat(1025)}\n---\n`, "skills/empty/SKILL.md": "", "skills/blank/SKILL.md": "---\n---\nbody",
  "skills/comment/SKILL.md": "---\n# only\n---\nbody", "skills/dashes/SKILL.md": "----\nname: dashes\n----\n",
}));
add("skill description at the limit", pkg({
  "skills/long/SKILL.md": `---\nname: long\ndescription: ${"é".repeat(1024)}\n---\n`, "skills/wide/SKILL.md": `---\nname: wide\ndescription: ${"😀".repeat(513)}\n---\n`,
}));
add("skill named constructor", pkg({ "skills/constructor/SKILL.md": skill("constructor") }), "Object.prototype");
add("skill named constructor, renamed", ext({ skillNames: { constructor: "Ctor" } }, { "skills/constructor/SKILL.md": skill("constructor") }));
add("skill with a lone surrogate", pkg({ "skills/a/SKILL.md": "---\nname: a\ndescription: \"\\ud800\"\n---\n" }), "U+FFFD");
add("unsupported roots", pkg({
  "rules/a.md": "a", "rules/sub/b.MDC": "b", "rules/.x": "x", "instructions/c.txt": "c", "mcp-servers/d.json": "{}", "mcp_servers/e.json": "{}", rules: "a file",
}));

// ---------------------------------------------------------------- MCP
const stdio = (fields) => ({ type: "stdio", command: "node", ...fields });
const remote = (fields) => ({ type: "streamable-http", url: "https://example.test/mcp", ...fields });
add("mcp spec", pkg({ "mcp.json": mcp({
  zed: stdio({ args: ["-e", "1"], env: { B: "2", A: "${X}" }, cwd: "./srv" }), web: remote({ headers: { "X-A": "1", Accept: "b" } }), old: remote({ type: "sse" }),
  bare: stdio({ args: [], env: {} }), local: remote({ url: "http://127.1:80/x" }), six: remote({ url: "http://[::1]/" }), host: remote({ url: "http://LOCALHOST/" }),
  hash: remote({ url: "https://example.test/#" }), noauth: remote({ url: "https://:@example.test/" }), root: stdio({ cwd: "${PLUGIN_ROOT}" }), data: stdio({ cwd: "${PLUGIN_DATA}/a/../b" }), rel: stdio({ command: "./bin/../x" }),
}) }));
add("mcp skipped", pkg({ "mcp.json": mcp({
  a: 1, b: {}, c: { type: "http" }, d: stdio({ x: 1 }), e: { type: "stdio" }, f: stdio({ command: "" }), g: stdio({ command: "a b" }), h: stdio({ command: "/bin/x" }),
  i: stdio({ command: "./../x" }), j: stdio({ command: "./" }), k: stdio({ command: ".." }), l: stdio({ command: "a\\b" }), m: stdio({ command: "a\nb" }), n: stdio({ args: "x" }),
  o: stdio({ args: [1] }), p: stdio({ env: [] }), q: stdio({ env: { A: 1 } }), r: stdio({ env: { PLUGIN_ROOT: "x" } }), s: stdio({ cwd: 1 }), t: stdio({ cwd: "/x" }),
  u: stdio({ cwd: "./a/../../b" }), v: stdio({ cwd: "${PLUGIN_ROOT}x" }), w: stdio({ args: null }), aa: remote({ command: "x" }), bb: remote({ url: "" }), cc: remote({ url: "x" }),
  dd: remote({ url: "ftp://example.test/" }), ee: remote({ url: "https://u:p@example.test/" }), ff: remote({ url: "https://example.test/#a" }), gg: remote({ url: "http://example.test/" }),
  hh: remote({ headers: [] }), ii: remote({ headers: { "a b": "1" } }), jj: remote({ headers: { a: 1 } }), kk: remote({ headers: { a: "x\ny" } }), ll: remote({ headers: { Ab: "1", aB: "2" } }),
  mm: remote({ url: "http://128.0.0.1/" }), nn: remote({ headers: null }), oo: stdio({ command: "a\u00a0b" }),
}) }));
add("mcp non-ASCII url", pkg({ "mcp.json": mcp({ a: remote({ url: "https://exämple.test/" }) }) }), "IDNA");
add("mcp not JSON", pkg({ "mcp.json": "{" }));
add("mcp extra field", pkg({ "mcp.json": mcp({ a: stdio() }, { other: 1 }) }));
add("mcp no servers", pkg({ "mcp.json": JSON.stringify({ $schema: MCP }) }));
for (const doc of [[], null, "x", {}, { mcpServers: {} }]) add(`mcp document ${JSON.stringify(doc)}`, pkg({ "mcp.json": JSON.stringify(doc) }));
add("mcp legacy shape", pkg({ "mcp.json": JSON.stringify({ mcpServers: {
  a: { command: "x", args: ["1", 2], env: { A: "1", B: 2 }, cwd: "/w" }, b: { url: "http://h/x", type: "sse", headers: { a: "b" } }, c: { command: ["npx", "-y", "p"] }, d: 1, 7: { command: "seven" },
} }) }));
const extras = `schema = "x"
[servers.a.env]
TOKEN = "t"
[servers.b]
connection_type = "ws"
[servers.b.headers]
authorization = "z"
[servers.c]
url = "http://only.extra"
enabled_tools = ["x"]
[servers.d]
transport = "other"
n = 1.0
[servers.bad]
x = 1
[servers]
text = "not a table"
`;
add("mcp extras", pkg({ "mcp.json": mcp({ a: stdio({ env: { X: "1" } }), b: remote(), bad: { type: "no" } }), [`${HT}/mcp.toml`]: extras }));
add("mcp extras over the legacy shape", pkg({ "mcp.json": JSON.stringify({ mcpServers: { a: { command: "x" }, b: { url: "https://h" }, bad: 1 } }), [`${HT}/mcp.toml`]: extras }));
add("mcp extras without mcp.json", pkg({ [`${HT}/mcp.toml`]: extras }));
add("mcp extras that do not parse", pkg({ "mcp.json": mcp({ a: stdio() }), [`${HT}/mcp.toml`]: "x = " }), "TOML");
add("mcp extras beside a disabled mcp.json", pkg({ "mcp.json": mcp([]), [`${HT}/mcp.toml`]: extras }));

// ---------------------------------------------------------------- native folders and hooks
const agent = "---\nname: Rev\ndescription: Reviews\nmodel: opus\ntools: [Read, Grep]\n10: ten\n2: two\nwhen: 2024-01-02\nnested: {b: 1, a: ~}\n---\nBe careful.\n";
add("native agents and commands", pkg({
  "agents/review.agent.md": agent, "agents/plain.md": "No frontmatter\n", "agents/sub/Deep.PROMPT.MD.md": "x", "agents/x.txt": "x", "agents/numbered.md": "---\nname: 3\ndescription: [a]\n---\n",
  "commands/go.prompt.md": "---\ndescription: Go\nargument-hint: \"[x]\"\n---\nRun $1\n", "commands/a/b.instructions.md": "b", "commands/.md": "dot", "agents/list.md": "---\n- a\n---\nlist\n",
}));
add("native agent with broken YAML", pkg({ "agents/a.md": "---\na: b: c\n---\n" }));
add("native agent in an unknown language", pkg({ "agents/a.md": "---toml\na = 1\n---\n" }));
add("native agent as JSON", pkg({ "agents/a.md": "---json\n{\"name\":\"j\",\"k\":1}\n---\nx" }));
add("native agent as broken JSON", pkg({ "agents/a.md": "---json\n{\n---\nx" }), "JSON error text");
add("native agent as JavaScript", pkg({ "agents/a.md": "---js\n({})\n---\nx" }), "engine");
add("native agent with invalid bytes", pkg({ "agents/a.md": binary([97, 255]) }), "U+FFFD");
const hooks = JSON.stringify({ hooks: {
  PreToolUse: [{ matcher: "Bash|Edit", hooks: [{ type: "command", command: "./hooks/x.sh", timeout: 5, statusMessage: "Checking" }, { type: "prompt" }] }],
  Stop: [{ command: "echo 1", commandWindows: "echo w" }, { command: "echo 2" }], 1: [{ command: "n" }], Bad: {},
} });
add("native hooks", pkg({
  "hooks.json": hooks, "hooks/hooks.json": hooks, "hooks/sub/more.json": "{\"hooks\":{}}", "hooks/broken.json": "{", "hooks/x.sh": "#!/bin/sh\n", "hooks/.json": "{}", "hooks/Up.JSON": "{}",
}));
add("native hooks with a lone surrogate", pkg({ "hooks.json": "{\"hooks\":{\"Stop\":[{\"command\":\"\\ud800\"}]}}" }), "U+FFFD");

// ---------------------------------------------------------------- com.harnesstap components
const ht = (files) => Object.fromEntries(Object.entries(files).map(([p, v]) => [`${HT}/${p}`, v]));
add("markdown components", pkg(ht({
  "instructions/main.md": "---\nname: Main\ndescription: d\npaths:\n  - a\n---\nInstructions\n", "instructions/sub/no.md": "x", "rules/r.md": "Rule\n", "rules/.md": "x",
  "rules/z.mdc": "x", "agents/a.md": agent, "commands/c.md": "c",
})));
add("markdown component with broken YAML", pkg(ht({ "rules/r.md": "---\na: [\n---\n" })));
add("TOML components", pkg(ht({
  "hooks.toml": "[[hooks]]\nname = \"h\"\ncontent = \"echo\"\nevent = \"Stop\"\ntimeout = 5\nratio = 1.5\n[hooks.hook_entry]\ncommand = \"echo\"\n[[hooks]]\nevent = \"no name\"\n[[hooks]]\nname = \"typed\"\ndescription = 3\ncontent = true\n",
  "permissions.toml": "[[permissions]]\nname = \"p\"\ndescription = \"d\"\nallow = [\"Read\", \"Bash(ls)\"]\n10 = 1\n2 = 2\nnan = nan\n",
  "env.toml": "[vars]\nB = \"2\"\nA = \"\"\nN = 1.0\nF = 1.25\nZ = -0.0\nT = true\na = \"low\"\n",
  "model.toml": "modelConfig = [{ name = \"m\", model = \"x\" }, 3, { name = 4 }]\n",
})));
add("TOML components of the wrong type", pkg(ht({ "hooks.toml": "hooks = 1\n", "permissions.toml": "permissions = \"x\"\n", "env.toml": "vars = [1]\n", "model.toml": "" })));
add("TOML error", pkg(ht({ "hooks.toml": "[[hooks]\n" })), "TOML");
add("TOML byte order mark", pkg(ht({ "env.toml": "\ufeff[vars]\nA = \"1\"\n" })), "TOML");
add("TOML unsafe integer", pkg(ht({ "hooks.toml": "x = 9007199254740993\n" })), "TOML");
add("TOML date", pkg(ht({ "hooks.toml": "[[hooks]]\nname = \"h\"\nat = 2024-01-02\n" })), "date");
add("TOML __proto__", pkg(ht({ "permissions.toml": "[[permissions]]\nname = \"p\"\n\"__proto__\" = 1\n" })), "__proto__");
for (const v of ["nan", "inf", "[1]", "{ a = 1 }"]) add(`env value ${v}`, pkg(ht({ "env.toml": `[vars]\nA = ${v}\n` })), "env value");
add("claude config", pkg(ht({ "claude.toml": "schema = \"s\"\n[marketplaces.acme]\nsource = \"github\"\nrepo = \"a/b\"\n[[plugins]]\nid = \"x@acme\"\nenabled = true\n" })));
add("claude config with a schema only", pkg(ht({ "claude.toml": "schema = \"s\"\n" })));
add("claude config that does not parse", pkg(ht({ "claude.toml": "=" })), "TOML");

// ---------------------------------------------------------------- paths
add("__proto__ path", { ...pkg(), ["__proto__"]: text("x") }, "__proto__");
add("U+FFFD path", pkg({ "a\ufffd.txt": "x" }), "U+FFFD");
add("sorted by UTF-16", pkg({ "agents/\uffee.md": "a", "agents/😀.md": "b", "agents/Z.md": "c", "agents/a.md": "d", "agents/é.md": "e" }));
add("embedded packages are not read", pkg(embed("child", pkg({ "skills/a/SKILL.md": skill("a") }))));

export { cases, HT };
