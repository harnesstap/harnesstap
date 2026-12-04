// Records src/services/plugin-source-import.ts for tests/plugin_source_fixtures.rs:
// scanPluginSource, scanPluginSourceForMerge and readPluginVersionFromInstallRoot over random
// plugin trees (every manifest location, marketplace manifests, host plugin cache folders,
// skills with companions and command metadata, agents, rules, commands, hooks and MCP files in
// valid and broken shapes), with symbolic links inside and out of the tree, `..` paths out of
// it, Agent Plugins packages and unreadable files. The test rebuilds each tree at the same ROOT
// (and OUTSIDE) and replays the calls. A scenario is marked `mayHold` with the reasons the port
// holds (a read out of the tree, an Agent Plugins package, JSON or frontmatter the port does
// not read as the original does): a held call is accepted there and nowhere else.
// `new Date()` is pinned (importedAt); dates in frontmatter keep their own value.
// Record on Linux, under Node, as a user who is not root (unreadable files must stay unreadable
// and readdirSync must sort as libuv does). From the main checkout (node_modules there, linked
// as ./node_modules here):
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-plugin-source-fixtures.mjs
import { chmodSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const NOW = Date.UTC(2026, 0, 2, 3, 4, 5, 678);
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(NOW);
    else super(...args);
  }
  static now() {
    return NOW;
  }
};

const { scanPluginSource, scanPluginSourceForMerge, readPluginVersionFromInstallRoot } = await import(
  "../../../src/services/plugin-source-import.ts"
);

const ROOT = "/tmp/ht-plugin-source-fixture";
const OUTSIDE = "/tmp/ht-plugin-source-outside";
const OUT_REL = "../ht-plugin-source-outside"; // from ROOT
const AP_SCHEMA = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
const AP_LEGACY = "https://agentplugins.org/schemas/v1/plugin.json";

let seed = 0x91a6150;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

async function capture(fn) {
  try {
    const result = await fn();
    return { result: result === undefined ? null : JSON.parse(JSON.stringify(result)) };
  } catch (error) {
    return { error: `${error.name}: ${error.message}` };
  }
}

const NAMES = ["alpha", "beta", "gamma"];

/** Builds one scenario's operations; `flags` collects why the port may hold. */
function generator(flags) {
  const ops = [];
  const file = (path, content) => ops.push(["file", path, content]);
  const escape = (what) => flags.add(`escape:${what}`);

  const opt = (p, v) => (chance(p) ? v() : undefined);
  const manifestValue = (outside) => {
    const m = {};
    const name = chance(0.9) ? pick(["p", "  spaced  ", "plug"]) : pick(["", 5, null, undefined]);
    if (name !== undefined) m.name = name;
    const version = chance(0.94) ? pick(["1.0.0", " 2.0 ", "", undefined, undefined]) : pick([3, null]);
    if (version !== undefined) m.version = version;
    const description = chance(0.96) ? pick(["desc", "  ", null, undefined, undefined, "A plugin"]) : 7;
    if (description !== undefined) m.description = description;
    const commands = opt(0.3, () => pick(["cmds", "commands", "", 1, "missing", ...(outside ? [`${outside}/cmds`] : [])]));
    if (commands !== undefined) {
      m.commands = commands;
      if (typeof commands === "string" && commands.includes("..")) escape("commands");
    }
    const hooks = opt(0.3, () => pick(["custom-hooks.json", "hookdir", "", "nope.json", ...(outside ? [`${outside}/hooks.json`] : [])]));
    if (hooks !== undefined) {
      m.hooks = hooks;
      if (typeof hooks === "string" && hooks.includes("..")) escape("hooks");
    }
    const skills = opt(0.3, () => pick(["extra", ["extra", "more", 3, "", " extra "], "more", "/abs", "../sibling", ...(outside ? [`${outside}/skills`] : [])]));
    if (skills !== undefined) m.skills = skills;
    if (chance(0.15)) {
      m.$schema = pick([AP_SCHEMA, AP_LEGACY, "https://agent-plugins.org/schemas/9.9.9/plugin.schema.json"]);
      if (m.$schema === AP_SCHEMA) flags.add("agent-plugin");
    }
    return m;
  };
  const manifestText = (outside) => {
    const roll = rand();
    if (roll < 0.03) return pick(["{ nope", "null", "[]", "5", '"str"', ""]);
    if (roll < 0.04) {
      flags.add("json");
      return pick(['{"name":"p","x":"\\ud800"}', '{"name":"p","x":1e400}']);
    }
    return JSON.stringify(manifestValue(outside));
  };

  const skillMd = (name) => {
    const roll = rand();
    if (roll < 0.04) {
      flags.add("frontmatter");
      return `---js\n{ name: "${name}" }\n---\nBody\n`;
    }
    return pick([
      `---\nname: ${name}\ndescription: d ${name}\n---\nBody of ${name}\n`,
      `---\ndescription: no name\n---\n  Body  \n`,
      `---\nname: 5\n---\nx\n`,
      `---\nname: a/b\n---\nx\n`,
      `---\nname: ${name}\ndescription: 2024-01-02\n---\nx\n`,
      `---\nname: ${name}\ndescription: [1, 2]\n---\nx\n`,
      `---\nname: [\n---\nx\n`,
      `---\nname: ${name}\n`,
      `---\nname: a: b\ndescription: lenient\n---\nx\n`,
      "",
      "# Body only\n",
      `---\nname: ""\n---\nempty name\n`,
    ]);
  };

  const skill = (dir, name, outside) => {
    file(`${dir}/SKILL.md`, skillMd(name));
    if (chance(0.3)) file(`${dir}/scripts/run.sh`, "#!/bin/sh\n");
    if (chance(0.3)) file(`${dir}/references/a.md`, "ref\n");
    if (chance(0.2)) file(`${dir}/nested/deep/x.txt`, "x\n");
    if (chance(0.1)) file(`${dir}/.hidden/x.txt`, "x\n");
    if (chance(0.1)) file(`${dir}/node_modules/x.txt`, "x\n");
    if (chance(0.25)) {
      const keys = { build: { description: " B ", argumentHint: "<x>" } };
      if (chance(0.3)) keys.test = [];
      if (chance(0.2)) keys["bad/key"] = {};
      if (chance(0.1)) keys.str = "nope";
      if (outside && chance(0.2)) {
        keys[`../../../../${outside.slice(3)}/ref`] = {};
        escape("reference");
      }
      file(`${dir}/scripts/command-metadata.json`, pick([JSON.stringify(keys), JSON.stringify(keys), "not json", "[]"]));
      if (chance(0.6)) file(`${dir}/${pick(["reference", "references"])}/build.md`, pick(["Build it\n", "---\nx: 1\n---\nBuild\n", "---\nbad: [\n---\n", ""]));
    }
    if (outside && chance(0.06)) {
      ops.push(["link", `${dir}/linked-out`, `${OUTSIDE}/companions`]);
      escape("companion");
    }
  };

  const agentFile = (dir) => {
    const name = pick(NAMES);
    const roll = rand();
    if (roll < 0.35) file(`${dir}/${name}.md`, pick([
      `---\nname: ${name}\ndescription: d\nmodel: opus\nreasoning_effort: high\nsandbox_mode: read-only\n---\nDo ${name}\n`,
      `---\ndescription: d\n---\nDo\n`,
      `Plain ${name}\n`,
      `---\nname: [\n---\n`,
      `---\nname: 7\n---\nx\n`,
      "",
    ]));
    else if (roll < 0.65) file(`${dir}/${name}.toml`, pick([
      `name = "${name}"\ndescription = "D"\ndeveloper_instructions = "Do it"\nmodel = "o3"\n`,
      `name = "${name}"\n`,
      "= nope",
      `description = "no name"\ndeveloper_instructions = "x"\n`,
      `name = "a/b"\ndeveloper_instructions = "x"\n`,
    ]));
    else if (roll < 0.8) file(`${dir}/${name}.txt`, "ignored\n");
    else ops.push(["dir", `${dir}/${name}.md`]);
  };

  const ruleFile = (dir) => {
    const name = pick(NAMES);
    file(`${dir}/${name}.${pick(["md", "mdc", "txt"])}`, pick([
      `---\ndescription: R\nalwaysApply: true\n---\nRule\n`,
      `---\nglobs: "a, b,, c"\n---\nRule\n`,
      `---\nglobs: [x, y]\n---\nRule\n`,
      `---\npaths: [p]\nglobs: q\n---\nRule\n`,
      `---\nglobs: 5\n---\nRule\n`,
      `---\nglobs: {length: 0}\n---\nRule\n`,
      `---\nglobs: ""\nalwaysApply: false\n---\nRule\n`,
      "Plain rule\n",
      `---\nbad: [\n---\n`,
    ]));
  };

  const commandFile = (dir) => {
    const name = pick([...NAMES, " ", "x.y"]);
    file(`${dir}/${name}.${pick(["md", "toml", "toml", "txt"])}`, pick([
      "  Run it  \n",
      `description = "D"\nprompt = "P"\n`,
      `description = 5\n`,
      "= nope",
      "",
    ]));
  };

  const hooksJson = () => {
    const roll = rand();
    if (roll < 0.1) return pick(["not json", "null", '{"hooks":"str"}', '{"hooks":5}', "[]"]);
    const event = (n) => {
      const out = [];
      for (let i = 0; i < 1 + int(3); i++) {
        out.push(pick([
          { matcher: pick(["Bash", "Bash|Edit", "", "a b/c"]), hooks: [{ type: "command", command: pick(["check.sh", "${CLAUDE_PLUGIN_ROOT}/x.sh", "./hooks/x.sh"]), timeout: pick([5, undefined, "7"]), statusMessage: pick(["S", undefined, 3]) }] },
          { type: "command", command: "echo hi", commandWindows: pick(["echo win", 4]) },
          { hooks: [{ hooks: [{ command: "deep" }] }] },
          "string-entry",
          null,
          { command: 5 },
        ]));
      }
      return out;
    };
    const hooks = {};
    for (const name of ["PreToolUse", "Stop", "a/b", "1"].filter((n) => chance(n === "a/b" ? 0.08 : 0.5))) hooks[name] = chance(0.9) ? event(name) : "not-array";
    return JSON.stringify(pick([{ hooks }, { hooks }, { hooks: Object.values(hooks) }]));
  };

  const mcpJson = () => {
    const roll = rand();
    if (roll < 0.1) return pick(["not json", "null", "[]", "5"]);
    return JSON.stringify(pick([
      { mcpServers: { alpha: { command: "npx", args: ["-y", "a"] }, beta: { url: "https://x" } } },
      { mcpServers: {} },
      { $schema: "x", playwright: { command: "npx" }, other: { nope: 1 }, $ref: { command: "x" } },
      { "a/b": { command: "x" } },
      { mcp_servers: { gamma: { command: "g" } } },
      {},
      { "2": { url: "https://two" }, "1": { command: "one" } },
    ]));
  };

  /** One plugin folder's resources under `base` (no manifest). */
  const resources = (base, outside) => {
    if (chance(0.6)) for (const name of NAMES.filter(() => chance(0.5))) skill(`${base}skills/${name}`, name, outside);
    if (chance(0.15)) skill(`${base}extra`, "extra", outside);
    if (chance(0.15)) skill(`${base}more/m1`, "m1", outside);
    if (chance(0.1)) file(`${base}skills/loose.md`, "not a skill\n");
    if (chance(0.4)) for (let i = 0; i < 1 + int(3); i++) agentFile(`${base}agents`);
    if (chance(0.3)) for (let i = 0; i < 1 + int(3); i++) ruleFile(`${base}rules`);
    if (chance(0.4)) for (let i = 0; i < 1 + int(3); i++) commandFile(`${base}${pick(["commands", "commands", "cmds"])}`);
    if (chance(0.35)) file(`${base}${pick(["hooks/hooks.json", "hooks/copilot-hooks.json", "custom-hooks.json", "hookdir/hooks.json", "hookdir/copilot-hooks.json"])}`, hooksJson());
    if (chance(0.35)) file(`${base}${pick([".mcp.json", "mcp.json"])}`, mcpJson());
    if (chance(0.1)) file(`${base}.mcp.json`, '{"mcpServers":{}}'), file(`${base}mcp.json`, mcpJson());
  };

  return { ops, file, escape, manifestText, resources, skill, hooksJson };
}

const MANIFESTS = [".goose-plugin/plugin.json", ".plugin/plugin.json", "plugin.json", ".cursor-plugin/plugin.json", ".claude-plugin/plugin.json", ".codex-plugin/plugin.json", ".github/plugin/plugin.json"];
const MARKETPLACES = [".claude-plugin/marketplace.json", ".cursor-plugin/marketplace.json", ".codex-plugin/marketplace.json", ".github/plugin/marketplace.json", ".agents/plugins/marketplace.json", "marketplace.json"];
const BASES = [
  "",
  "",
  "",
  "home/.claude/plugins/cache/mkt/plug/1.2.3",
  "home/.cursor/plugins/cache/mkt/plug/abcdef1",
  "home/.claude/plugins/cache/mkt/plug/0123456789abcdef0123456789abcdef01234567",
  "home/.claude/plugins/cache/mkt/plug/not-a-version",
  "repo/abcdef12",
];

function scenario() {
  const flags = new Set();
  const g = generator(flags);
  const base = pick(BASES);
  const at = base ? `${base}/` : "";
  // `..` from the plugin folder up to OUTSIDE (only from ROOT itself, where it leaves ROOT)
  const outside = base === "" ? OUT_REL : undefined;

  const listed = MANIFESTS.filter(() => chance(0.1));
  if (!listed.length && chance(0.8)) listed.push(pick(MANIFESTS));
  for (const m of listed) g.file(`${at}${m}`, g.manifestText(outside));
  g.resources(at, outside);
  // the hooks file a manifest names, so that path is read
  const named = g.ops.filter((op) => op[0] === "file" && /plugin\.json$/.test(op[1])).map((op) => op[2]).join();
  if (named.includes('"hooks":"custom-hooks.json"') && chance(0.8)) g.file(`${at}custom-hooks.json`, g.hooksJson());
  if (named.includes('"hooks":"hookdir"') && chance(0.8)) g.file(`${at}hookdir/${pick(["hooks.json", "copilot-hooks.json"])}`, g.hooksJson());

  // marketplace manifests and the plugin folders they list
  if (chance(0.35)) {
    const where = pick(MARKETPLACES);
    const codex = where === ".agents/plugins/marketplace.json";
    const entries = [];
    for (let i = 0; i < 1 + int(3); i++) {
      entries.push(chance(0.9) ? pick([
        { path: "./plugins/a" },
        { source: "./plugins/b" },
        { source: { source: "github", path: "plugins/c" } },
        { path: "  ", source: "plugins/a" },
        { path: "plugins\\b" },
        ...(codex ? [{ path: "." }, { path: "./plugins/a/" }] : [{ path: "plug" }, { path: "plugins/claude/plug" }]),
      ]) : pick([
        { path: "./plugins/a" },
        { source: "./plugins/b" },
        { source: { source: "github", path: "plugins/c" } },
        { source: { source: "github", repo: "o/r" } },
        { path: "  ", source: "plugins/a" },
        { path: "plugins\\b" },
        ...(codex ? [{ path: "." }, { path: "./plugins/a/" }, { path: "../x" }] : [{ path: "plug" }, { path: "plugins/claude/plug" }]),
        "str",
        null,
        { path: 5 },
      ]));
    }
    const doc = chance(0.9) ? { name: pick(["market", " m "]), plugins: entries } : pick([{ name: "", plugins: entries }, { name: "m", plugins: [] }, { plugins: entries }]);
    g.file(`${at}${where}`, chance(0.05) ? "{ nope" : JSON.stringify(doc));
  }
  if (g.ops.some((op) => /marketplace\.json$/.test(op[1])) || (base.includes("/cache/") && chance(0.5))) {
    for (const sub of ["plugins/a", "plugins/b", "plugins/c", "plug", "plugins/claude/plug", "plugins/plug"].filter(() => chance(0.4))) {
      if (chance(0.8)) g.file(`${at}${sub}/${pick(MANIFESTS)}`, JSON.stringify({ name: sub.split("/").pop(), version: pick(["0.1.0", undefined]), description: pick(["sub", undefined]) }));
      g.resources(`${at}${sub}/`, undefined);
    }
  }

  // symbolic links inside and out of the tree
  if (chance(0.12)) {
    const [path, target] = pick([
      [`${at}skills/linked`, `${OUTSIDE}/skills/outer`],
      [`${at}agents`, `${OUTSIDE}/agents`],
      [`${at}.mcp.json`, `${OUTSIDE}/mcp.json`],
      [`${at}rules`, `${OUTSIDE}/rules`],
      [`${at}hooks`, `${OUTSIDE}/hooks`],
      [`${at}.claude-plugin`, `${OUTSIDE}/claude-plugin`],
    ]);
    g.ops.push(["link", path, target]);
    g.escape("link");
  }
  if (chance(0.1)) g.ops.push(["link", `${at}skills/inner`, pick(["../extra", "alpha", "../plugins/a/skills/x"])]);
  if (chance(0.05)) g.ops.push(["link", `${at}skills/dangling`, "/tmp/ht-plugin-source-nowhere"]);
  if (chance(0.06) && g.ops.length) g.ops.push(["chmod", pick(g.ops)[1]]);

  // OUTSIDE holds what the links and `..` paths reach
  const outsideOps = [
    ["file", "skills/outer/SKILL.md", "---\nname: outer\n---\nSecret\n"],
    ["file", "agents/out.md", "---\nname: out\n---\nSecret\n"],
    ["file", "mcp.json", '{"mcpServers":{"out":{"command":"secret"}}}'],
    ["file", "rules/out.md", "Secret rule\n"],
    ["file", "hooks/hooks.json", '{"hooks":{"Stop":[{"command":"secret"}]}}'],
    ["file", "hooks.json", '{"hooks":{"Stop":[{"command":"secret"}]}}'],
    ["file", "claude-plugin/plugin.json", '{"name":"outer","version":"9.9.9"}'],
    ["file", "cmds/out.md", "Secret command\n"],
    ["file", "skills/s1/SKILL.md", "---\nname: s1\n---\nSecret\n"],
    ["file", "companions/secret.txt", "secret\n"],
    ["file", "ref.md", "Secret reference\n"],
  ];

  const sources = [base ? `${ROOT}/${base}` : ROOT];
  for (const op of g.ops) if (op[0] === "file" && /marketplace\.json$/.test(op[1])) sources.push(`${ROOT}/${op[1]}`);
  if (chance(0.1)) sources.push(`${ROOT}/missing`, `${ROOT}/${at}plugin.json`);
  return { base, ops: g.ops, outside: outsideOps, sources, flags: [...flags].sort() };
}

function build(ops, outside) {
  rmSync(ROOT, { recursive: true, force: true });
  rmSync(OUTSIDE, { recursive: true, force: true });
  for (const [, rel, content] of outside) {
    mkdirSync(dirname(`${OUTSIDE}/${rel}`), { recursive: true });
    writeFileSync(`${OUTSIDE}/${rel}`, content);
  }
  mkdirSync(ROOT, { recursive: true });
  return ops.filter((op) => {
    const full = `${ROOT}/${op[1]}`;
    try {
      if (op[0] === "dir") mkdirSync(full, { recursive: true });
      else if (op[0] === "file") {
        mkdirSync(dirname(full), { recursive: true });
        writeFileSync(full, op[2]);
      } else if (op[0] === "link") {
        mkdirSync(dirname(full), { recursive: true });
        symlinkSync(op[2], full);
      } else if (op[0] === "chmod") chmodSync(full, 0o000);
      return true;
    } catch {
      return false;
    }
  });
}

function restore(ops) {
  for (const op of ops) if (op[0] === "chmod") chmodSync(`${ROOT}/${op[1]}`, 0o755);
}

// Fixed trees for paths the random ones may miss: an Agent Plugins package (held), a
// manifest `hooks` file, a Codex marketplace that lists its own folder, a host cache folder
// with a nested plugin, and a hooks file with several events (only its first hook is kept).
const HOOKS = JSON.stringify({ hooks: { Stop: [{ command: "a" }, { command: "b" }], PreToolUse: [{ matcher: "Bash", hooks: [{ command: "c" }] }] } });
const FIXED = [
  { base: "", ops: [["file", "plugin.json", JSON.stringify({ $schema: AP_SCHEMA, name: "ap", version: "1.0.0" })], ["file", "skills/s/SKILL.md", "Body\n"]], flags: ["agent-plugin"] },
  { base: "", ops: [["file", ".claude-plugin/plugin.json", JSON.stringify({ name: "p", hooks: "custom-hooks.json" })], ["file", "custom-hooks.json", HOOKS]] },
  { base: "", ops: [["file", ".claude-plugin/plugin.json", JSON.stringify({ name: "p", hooks: "hookdir" })], ["file", "hookdir/copilot-hooks.json", HOOKS]] },
  { base: "", ops: [["file", ".agents/plugins/marketplace.json", JSON.stringify({ name: "m", plugins: [{ path: "." }, { path: "./plugins/a/" }] })], ["file", ".codex-plugin/plugin.json", JSON.stringify({ name: "c", version: "1.0.0" })], ["file", "commands/x.md", "X\n"], ["file", "plugins/a/.codex-plugin/plugin.json", JSON.stringify({ name: "a" })], ["file", "plugins/a/rules/r.md", "R\n"]] },
  { base: "home/.claude/plugins/cache/mkt/plug/1.2.3", ops: [["file", "home/.claude/plugins/cache/mkt/plug/1.2.3/plugins/plug/agents/x.md", "---\nname: x\n---\nX\n"]] },
  { base: "", ops: [["file", ".claude-plugin/plugin.json", JSON.stringify({ name: "p" })], ["file", "hooks/hooks.json", HOOKS]] },
  { base: "", ops: [["file", ".claude-plugin/plugin.json", JSON.stringify({ name: "root", version: "1.0.0" })], ["file", ".claude-plugin/marketplace.json", JSON.stringify({ name: "m", plugins: [{ source: "./plugins/empty" }, { source: "./plugins/a" }] })], ["file", "plugins/empty/.claude-plugin/plugin.json", JSON.stringify({ name: "empty" })], ["file", "plugins/a/.claude-plugin/plugin.json", JSON.stringify({ name: "a" })], ["file", "plugins/a/commands/x.md", "X\n"]] },
  { base: "home/.claude/plugins/cache/mkt/plug/1.2.3", ops: [["file", "home/.claude/plugins/cache/mkt/plug/1.2.3/.claude-plugin/marketplace.json", JSON.stringify({ name: "m", plugins: [{ source: "./sub/other" }, { source: "./sub/plug" }] })], ["file", "home/.claude/plugins/cache/mkt/plug/1.2.3/sub/other/commands/o.md", "O\n"], ["file", "home/.claude/plugins/cache/mkt/plug/1.2.3/sub/plug/commands/p.md", "P\n"]] },
];

const scenarios = [];
for (let s = 0; s < 700 + FIXED.length; s++) {
  const fixed = FIXED[s - 700];
  const planned = fixed
    ? { ...fixed, outside: [], sources: [fixed.base ? `${ROOT}/${fixed.base}` : ROOT, ...fixed.ops.filter((op) => /marketplace\.json$/.test(op[1])).map((op) => `${ROOT}/${op[1]}`)], flags: fixed.flags ?? [] }
    : scenario();
  const ops = build(planned.ops, planned.outside);
  const calls = [];
  for (const source of planned.sources) {
    calls.push({ fn: "scanPluginSource", args: [source], ...(await capture(() => scanPluginSource(source))) });
  }
  const source = planned.sources[0];
  calls.push({ fn: "scanPluginSourceForMerge", args: [source], ...(await capture(() => scanPluginSourceForMerge(source))) });
  calls.push({ fn: "readPluginVersionFromInstallRoot", args: [source], ...(await capture(() => readPluginVersionFromInstallRoot(source))) });
  restore(ops);
  scenarios.push({ tree: ops, outside: planned.outside, ...(planned.flags.length ? { mayHold: planned.flags } : {}), calls });
}
rmSync(ROOT, { recursive: true, force: true });
rmSync(OUTSIDE, { recursive: true, force: true });

writeFileSync(new URL("./fixtures/plugin-source.json", import.meta.url), `${JSON.stringify({ root: ROOT, outside: OUTSIDE, now: new Date().toISOString(), scenarios })}\n`);
const calls = scenarios.flatMap((s) => s.calls);
const errors = calls.filter((c) => c.error).length;
const resources = calls.filter((c) => Array.isArray(c.result)).reduce((a, c) => a + c.result.reduce((b, r) => b + (r.resources?.length ?? 0), 0), 0);
console.log(`${scenarios.length} trees, ${calls.length} calls (${errors} errors, ${resources} resources), ${scenarios.filter((s) => s.mayHold).length} trees that may hold`);
