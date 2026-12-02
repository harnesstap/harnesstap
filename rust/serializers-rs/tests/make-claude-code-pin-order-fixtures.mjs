// Records `ClaudeCodeSerializer.serialize` of src/platforms/claude-code.ts for
// tests/claude_code_pin_order_fixtures.rs where a plugin whose pin check throws (an
// `origin_ref` that is neither text nor a list) sits among host plugin pins: the pins before it
// are copied first, and their throw (a `resolved_version` that is not text) or warnings (a
// foreign install, an unreadable `installed_plugins.json`, a disabled plugin) come before the
// pin check's TypeError. Homes have install trees, HarnessTap or Claude records, and settings.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --no-warnings --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-claude-code-pin-order-fixtures.mjs
import { chmodSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-claude-code-pin-order";
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = `${HOME}/.harnesstap`;
const { ClaudeCodeSerializer } = await import("../../../src/platforms/claude-code.ts");

let seed = 0x0bde;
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

const cases = [];
for (let i = 0; i < 400; i++) {
  rmSync(HOME, { recursive: true, force: true });
  const tree = [];
  const file = (path, text, mode) => tree.push({ path, text, ...(mode ? { mode } : {}) });
  const installed = {};
  const resources = [];
  const n = 1 + int(4);
  const throwAt = int(n + 1);
  for (let k = 0; k < n; k++) {
    if (k === throwAt) resources.push({ type: "plugin", name: "bad", content: "", origin_ref: pick([5, true, {}]), metadata: pick([{}, { source_kind: "git" }]) });
    const name = pick(["alpha", "beta", "gamma"]);
    const mp = pick(["m", "team"]);
    const dir = `${HOME}/.claude/plugins/cache/${mp}/${name}/1.0.0`;
    if (chance(0.8)) {
      file(`${dir}/.claude-plugin/plugin.json`, JSON.stringify({ name, version: "1.0.0" }));
      if (chance(0.5)) file(`${dir}/skills/s/SKILL.md`, "---\nname: s\n---\nbody\n");
      const row = { scope: "user", installPath: dir, version: "1.0.0" };
      if (chance(0.2)) Object.assign(row, { installedAt: "2025-01-01T00:00:00.000Z", gitCommitSha: "abc" });
      installed[`${name}@${mp}`] = [row];
    }
    const metadata = { source_kind: "marketplace", marketplace_name: mp, resolved_version: chance(0.9) ? "1.0.0" : pick([5, null]) };
    resources.push({ type: "plugin", name, content: "", origin_ref: `${name}@${mp}`, metadata });
  }
  if (throwAt === n) resources.push({ type: "plugin", name: "bad", content: "", origin_ref: 7, metadata: {} });
  if (chance(0.5)) resources.splice(int(resources.length + 1), 0, { type: "command", name: "c", content: "Run it.\n", metadata: {} });
  const ir = int(10);
  if (ir === 0) file(`${HOME}/.claude/plugins/installed_plugins.json`, "{ bad");
  else if (ir === 1) file(`${HOME}/.claude/plugins/installed_plugins.json`, JSON.stringify({ plugins: installed }), 0o000);
  else if (ir < 8) file(`${HOME}/.claude/plugins/installed_plugins.json`, JSON.stringify({ version: 2, plugins: installed }));
  if (chance(0.3)) file(`${HOME}/.claude/settings.json`, pick(['{"enabledPlugins":{"alpha@m":false}}', "{", '{"theme":"x"}']));
  for (const e of tree) {
    mkdirSync(dirname(e.path), { recursive: true });
    writeFileSync(e.path, e.text);
    if (e.mode !== undefined) chmodSync(e.path, e.mode);
  }
  const warnings = [];
  const options = { target: "global", projectRoot: HOME };
  let out;
  try {
    out = { result: await new ClaudeCodeSerializer().serialize(resources, HOME, { ...options, surfaceWarnings: warnings }) };
  } catch (e) {
    out = { error: `${e.name}: ${e.message}` };
  }
  out.warnings = warnings;
  cases.push({ tree, resources, out });
  for (const e of tree) if (e.mode !== undefined) chmodSync(e.path, 0o644);
}
rmSync(HOME, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/claude-code-pin-order.json", import.meta.url), `${JSON.stringify({ home: HOME, cases })}\n`);
const count = (f) => cases.filter(f).length;
console.log(JSON.stringify({
  cases: cases.length,
  pinCheck: count((c) => c.out.error?.includes("includes is not a function")),
  otherErrors: count((c) => c.out.error && !c.out.error.includes("includes is not a function")),
  ok: count((c) => c.out.result),
  warned: count((c) => c.out.warnings.length),
}));
