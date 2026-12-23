// Records `__complete` and `init completion` of dist/bin.js, built with HT_RELEASE=1, for
// tests/fixtures.rs (`completion_matches_the_original`): every command, option and flag value of
// data/completion.json on a library in use, then edge cases on other states. Completion must
// not change a file, so the runs of a state share one HOME. Every token is made up.
// Writes tests/fixtures/completion-runs.json: outputs once, runs as [state, args, output, code].
import { execFile } from "node:child_process";
import { mkdirSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const run = promisify(execFile);
const here = new URL(".", import.meta.url).pathname;
const repo = resolve(here, "..", "..", "..");
const sandbox = join(repo, "rust", "run-sandboxed.sh");
const bin = join(repo, "dist", "bin.js");
const BASE = "/tmp/ht-cli-completion";
const program = JSON.parse(readFileSync(join(here, "..", "data", "completion.json"), "utf8"));

const insert = (table, row) =>
  `INSERT INTO ${table} (${Object.keys(row).map((k) => `"${k}"`).join(", ")}) VALUES (${Object.values(row).map((v) => (typeof v === "number" ? v : `'${String(v).replaceAll("'", "''")}'`)).join(", ")});`;
const at = (day) => `2024-01-${String(day).padStart(2, "0")}T00:00:00.000Z`;
const plugin = (id, name, version, o = {}) => insert("plugins", {
  id, name, version, org_slug: "", catalog_slug: "", description: "", tags: "[]", created_at: at(1), updated_at: at(1), ...o,
});
const resource = (id, type, name, day, o = {}) => insert("resources", {
  id, type, name, description: "", content: "x", metadata: "{}", namespace: "", created_at: at(1), updated_at: at(day), ...o,
});
const attach = (plugin_id, resource_id, order) => insert("plugin_resources", { plugin_id, resource_id, order, harness_scope: "all" });
const environment = (id, name, description = "") => insert("environments", { id, name, description, created_at: at(1), updated_at: at(1) });
const project = (id, local_path) => insert("projects", { id, local_id: id, name: id, local_path, created_at: at(1) });
const snapshot = (id, project_id, label, day, state = "{}") => insert("snapshots", { id, project_id, label, state, created_at: at(day) });

const library = [
  plugin("P1", "mine", "1.0.0", { description: "First" }), plugin("P2", "mine", "1.10.0", { description: "Tabs\tand\nlines", updated_at: at(3) }),
  plugin("P3", "work", "2.0.0", { tags: '["profile"]', description: "Work profile" }), plugin("P4", "Zed", "0.1.0", { tags: '["profile","x"]' }),
  plugin("P5", "caf\u00e9", "1.0.0"), plugin("P6", "\u65e5\u672c", "1.0.0", { description: "\ud83d\ude00" }), plugin("P7", "mine-too", "1.0.0", { org_slug: "acme", catalog_slug: "main" }),
  plugin("P8", "was", "1.0.0", { tags: '["profile"]' }), plugin("P9", "was", "2.0.0", { updated_at: at(4) }),
  resource("R1", "skill", "review", 5, { description: "Reviews" }), resource("R2", "rule", "review", 4), resource("R3", "skill", "review", 3, { namespace: "acme" }),
  resource("R4", "mcp_server", "Docs", 9), resource("R5", "env_var", "TOKEN", 2, { description: "A made up name" }), resource("R6", "agent", "helper", 2),
  resource("R7", "plugin", "dep", 2, { namespace: "acme/main", origin_ref: "acme/main/dep" }), resource("R8", "plugin", "bare", 2, { namespace: "mk" }),
  attach("P2", "R1", 0), attach("P2", "R4", 1), attach("P2", "R7", 2), attach("P2", "R8", 3), attach("P1", "R2", 0),
  environment("E1", "staging", "Before production"), environment("E2", "Prod"),
  project("J1", "/nowhere"), snapshot("S1", "J1", "before", 1), snapshot("S2", "J1", "", 2),
].join("\n");
const accounts = (o) => ({ ".harnesstap/cloud-accounts.json": typeof o === "string" ? o : JSON.stringify(o) });
const account = (o = {}) => ({ cloudBaseUrl: "http://127.0.0.1:9", scopes: [], ...o });
const active = { ".harnesstap/active-profile.json": '{"name":"work"}\n' };
const states = {
  lib: { sql: library, files: { ...active, ...accounts({ default_account: "me", accounts: { zed: account(), 10: account(), me: account(), 2: account() } }) } },
  nothing: {},
  nodb: { files: active },
  empty: { sql: "", files: active },
  project: { sql: (home) => `${library}\n${project("J2", join(home, "proj"))}\n${snapshot("S3", "J2", "here", 1)}\n${snapshot("S4", "J2", "", 2)}` },
  projectBadState: { sql: (home) => `${library}\n${project("J2", join(home, "proj"))}\n${snapshot("S3", "J2", "here", 1, "{")}` },
  noDefault: { files: accounts({ accounts: { me: account({ accessToken: "fake-access" }), out: account() } }) },
  signedIn: { files: accounts({ default_account: "me", accounts: { me: account({ accessToken: "fake-access" }), out: account(), old: account({ refreshToken: "fake-refresh" }) } }) },
  gone: { files: accounts({ default_account: "me" }) },
  accountsNull: { files: accounts("null") },
  accountsBroken: { files: accounts("{") },
  accountsArray: { files: accounts("[1]") },
  dbBroken: { files: { ".harnesstap/harnesstap.db": "not a database, but long enough to look like something" } },
};
const tree = ["a.md", "b c.md", "caf\u00e9.md", "Upper.md", "plugin.toml", "x.JSONC", ".hidden", "sub/deep.md", "sub/more/x.toml", "[odd].md"];

const lines = [];
const walk = (command, path) => {
  const at = ["ht", ...path].join(" ");
  lines.push(`${at} `, `${at} -`, `${at} x `);
  for (const { flags } of command.options) for (const flag of flags.split(/[ ,|]+/).filter((f) => f.startsWith("-"))) lines.push(`${at} ${flag} `);
  for (const sub of command.commands) for (const name of [sub.name, ...sub.aliases]) walk(sub, [...path, name]);
};
walk(program, []);

const edge = [
  "", " ", "h", "ht", "ht ", "\tht ", "harnesstap ", "ht ht ", "pl", "ht pl", "ht PL", "ht plugin", "ht plugin sh", "ht plugin SH", "ht zzz", "ht zzz ", "ht w", "ht W", "ht z",
  "ht -", "ht --", "ht --f", "ht --F", "ht --format", "ht --format ", "ht --format=", "ht --format=j", "ht --format j", "ht --nope ", "ht --nope=", "ht --nope=x", "ht -v ", "ht -v p", "ht --no-color plugin ", "ht --format json ",
  "ht --format json plugin ", "ht --format=json plugin show ", "ht - ", "ht -- ", "ht --= ", "ht --=", "ht -= ", "ht plugin show --", "ht plugin show --format ", "ht plugin show --format=h", "ht plugin show mine", "ht plugin show mine@", "ht plugin show MINE",
  "ht plugin show 'mi", "ht plugin show \"mine@1", "ht plugin show 'mine' ", "ht plugin 'show' ", "ht plugin show ''", "ht plugin show '' ", "ht plugin show caf\u00e9", "ht plugin show CAF\u00c9", "ht plugin show \u65e5", "ht plugin show mine ",
  "ht layer ", "ht layer show ", "ht plugin validate-package ", "ht __complete ", "ht __c", "ht plugin diff mine ", "ht plugin diff mine s", "ht plugin diff mine x ", "ht apply a", "ht apply m", "ht use ", "ht use w", "ht profile use w", "ht profile show ",
  "ht profile use work --", "ht profile use --harness ", "ht profile use --harness cl", "ht profile use --harness=cl", "ht profile use -h ", "ht profile use -h c", "ht profile use --harness=", "ht profile use --harness claude-code,", "ht profile delete W",
  "ht plugin edit --add ", "ht plugin edit mine --add ", "ht plugin edit mine --add sk", "ht plugin edit mine --add plugin:", "ht plugin edit mine --add SKILL:", "ht plugin edit mine --remove ", "ht plugin edit mine --remove plugin:", "ht plugin edit mine@1.0.0 --remove ", "ht plugin edit mine@1.0.0 --add plugin:",
  "ht plugin edit nope --add ", "ht plugin edit nope --remove ", "ht plugin edit P2 --remove ", "ht plugin edit mine --type ", "ht plugin edit mine --type s", "ht plugin edit mine --environment ", "ht plugin edit mine --environment p", "ht plugin edit --add skill:x mine --remove ",
  "ht plugin pull ", "ht plugin pull --account ", "ht plugin pull --account m", "ht plugin pull --account out ", "ht plugin pull --account=out ", "ht plugin pull --account= ", "ht plugin pull --account nope ", "ht plugin pull --account old ", "ht profile pull ", "ht profile pull --account out x",
  "ht plugin catalog connect ", "ht plugin catalog connect org ", "ht plugin catalog connect ORG a", "ht plugin catalog connect plugin ", "ht plugin catalog connect other ", "ht plugin catalog disconnect org ", "ht plugin publish --org ", "ht auth orgs --switch ", "ht auth orgs --account out --switch ", "ht auth orgs --account old --switch ",
  "ht auth login ", "ht auth login m", "ht auth logout --account ", "ht auth logout --account 1", "ht auth status --account=", "ht revert ", "ht revert S", "ht revert s1", "ht resource list ", "ht resource list s", "ht resource show ", "ht resource show rev", "ht resource show review@", "ht resource delete d", "ht resource sync ",
  "ht environment use ", "ht environment show p", "ht environment delete ST", "ht migrate export ", "ht migrate export --plugin ", "ht migrate export --resource r", "ht migrate export --environment ", "ht migrate export x --environment ", "ht migrate import ", "ht migrate import x", "ht migrate import p", "ht migrate import a", "ht migrate import sub/",
  "ht migrate export a", "ht migrate export b", "ht migrate export 'b c", "ht migrate export u", "ht migrate export U", "ht migrate export caf", "ht migrate export .", "ht migrate export ./", "ht migrate export ./a", "ht migrate export ..", "ht migrate export ../", "ht migrate export .h", "ht migrate export sub", "ht migrate export sub/", "ht migrate export sub/d",
  "ht migrate export $HOME/proj/", "ht migrate export $HOME/proj/s", "ht migrate export $HOME/proj/sub/", "ht migrate export $HOME/proj/sub/d", "ht migrate export $HOME/pr", "ht migrate export /nowhere/x", "ht migrate export /us", "ht migrate export /zz", "ht migrate export /\ud83d\ude00", "ht migrate export [", "ht migrate export l",
  "ht audit --file ", "ht audit --file a", "ht audit --file=a", "ht audit --file $HOME/proj/a", "ht audit --project s", "ht audit --project a", "ht audit --policy p", "ht pack --output s", "ht pack -o s", "ht pack -o a", "ht pack --project $HOME/proj/s", "ht add --project s", "ht add x --plugin m", "ht add x --create-plugin w", "ht lock export --format ", "ht lock export --format=s", "ht lock export -f ", "ht lock export -o a",
  "ht help scenario ", "ht help scenario 1", "ht help scenario 1 ", "ht help ", "ht init --main ", "ht init --harnesses c", "ht init --aliases=c", "ht init completion ", "ht init completion b", "ht init ", "ht harness set --harnesses g", "ht harness project set --harnesses=g", "ht compile --target ", "ht compile -t c", "ht compile -t=c", "ht targets --project s", "ht plugin show  mine", "ht plugin\tshow\tm",
];
const shells = ["ht plugin show m", "ht pl", "ht plugin show --f", "ht zzz", "ht resource show r"];
const library2 = edge.filter((l) => /apply|show|use|edit|revert|sync|ht $|ht w|ht z|account|auth|pull|catalog|publish/.test(l));
const complete = (shell, ...rest) => ["__complete", shell, ...rest];
const argvs = {
  lib: [
    ...[...new Set([...lines, ...edge])].map((l) => complete("zsh", "--", l)),
    ...shells.flatMap((l) => ["bash", "fish", "tcsh", "ZSH", ""].map((s) => complete(s, "--", l))),
    complete("bash"), complete("bash", "--"), complete("bash", "--", ""), complete("bash", "ht", "plugin", "show", "m"), complete("bash", "--", "ht", "plugin", "sh"), complete("bash", "--", "ht", "--", "pl"), complete("bash", "--", "ht plugin", "show "),
    complete("bash", "--", "-v"), complete("bash", "--", "--verbose"), complete("bash", "--format", "json"), complete("bash", "-v", "ht pl"), complete("zsh", "--no-color", "--", "ht pl"), ["__complete"], ["__complete", "--help"], ["__complete", "bash", "--", "--help"], ["__complete", "bash", "--nope"], ["-v", "__complete", "bash", "--", "ht pl"],
    ...["bash", "zsh", "fish", "ZSH", "", "powershell", "a\u001bb"].map((s) => ["init", "completion", s]), ["init", "completion"], ["init", "completion", "--help"], ["init", "completion", "bash", "x"], ["init", "completion", "bash", "--nope"], ["init", "--format", "json", "completion", "bash"], ["init", "completion", "bash", "--format", "json"], ["init", "completion", "nope", "-v"],
  ],
  ...Object.fromEntries(Object.keys(states).filter((s) => s !== "lib").map((s) => [s, library2.map((l) => complete("fish", "--", l))])),
};

const outputs = [];
const known = new Map();
const text = (home, value) => value.split(realpathSync(home)).join("$HOME").split(home).join("$HOME");
const output = (value) => {
  const key = JSON.stringify(value);
  if (!known.has(key)) known.set(key, outputs.push(value) - 1);
  return known.get(key);
};
async function sandboxed(home, args) {
  const options = { timeout: 60000, cwd: join(home, "proj"), env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home } };
  try {
    const { stdout, stderr } = await run("bash", [sandbox, process.execPath, bin, ...args.map((a) => a.replaceAll("$HOME", home))], options);
    return { stdout, stderr, code: 0 };
  } catch (error) {
    return { stdout: error.stdout ?? "", stderr: error.stderr ?? "", code: error.code ?? 1 };
  }
}
// Names and contents, without SQLite's own files next to the database.
const listing = (dir) => readdirSync(dir, { recursive: true }).filter((f) => !/-(shm|wal)$/.test(f)).sort()
  .map((f) => { const s = statSync(join(dir, f), { throwIfNoEntry: false }); return [f, s?.isFile() ? readFileSync(join(dir, f)).toString("base64") : ""]; });

for (const key of Object.keys(process.env)) if (key.startsWith("HARNESSTAP_")) throw new Error(`unset ${key}`);
rmSync(BASE, { recursive: true, force: true });
const runs = [];
const saved = {};
for (const [state, { sql, files = {} }] of Object.entries(states)) {
  const home = join(BASE, state);
  mkdirSync(join(home, "proj"), { recursive: true });
  for (const [path, content] of [...tree.map((f) => [`proj/${f}`, "x"]), ...Object.entries(files)]) {
    mkdirSync(resolve(home, path, ".."), { recursive: true });
    writeFileSync(join(home, path), content);
  }
  symlinkSync("nowhere", join(home, "proj", "link-broken"));
  symlinkSync("sub", join(home, "proj", "link-sub"));
  const rows = typeof sql === "function" ? sql(home) : sql;
  if (rows !== undefined) {
    await sandboxed(home, ["zzz-setup"]);
    const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
    db.exec(rows);
    db.close();
  }
  saved[state] = { files, ...(rows === undefined ? {} : { sql: text(home, rows) }) };
  const before = JSON.stringify(listing(home));
  const found = new Array(argvs[state].length);
  let next = 0;
  await Promise.all(Array.from({ length: 10 }, async () => {
    while (next < found.length) {
      const i = next++;
      found[i] = await sandboxed(home, argvs[state][i]);
    }
  }));
  found.forEach((o, i) => runs.push([state, argvs[state][i], output(text(home, o.stdout)), output(text(home, o.stderr)), o.code]));
  if (JSON.stringify(listing(home)) !== before) console.log(`${state}: a run changed files`);
}
rmSync(BASE, { recursive: true, force: true });
const list = (items) => `[\n${items.map((i) => JSON.stringify(i)).join(",\n")}\n]`;
writeFileSync(join(here, "fixtures", "completion-runs.json"), `{"tree": ${JSON.stringify(tree)},\n"states": ${JSON.stringify(saved, null, 1)},\n"outputs": ${list(outputs)},\n"runs": ${list(runs)}}\n`);
console.log(`${runs.length} runs, ${outputs.length} outputs`);
