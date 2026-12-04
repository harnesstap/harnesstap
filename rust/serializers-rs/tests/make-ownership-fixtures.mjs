// Records the serializer step of src/services/materialization-ownership.ts for
// tests/ownership_fixtures.rs: for each case, the paths
// `getPlatformSerializer(platformId).serialize([resource], rootPath, { target })` writes for each
// resource alone, and `attachResourceOwnership` over the combined output (plus files no resource
// writes). Every platform id, dedicated or generic, an unknown one, project and global targets,
// on an empty tree at a fixed HOME (the test rebuilds it), outside a status read (no memo).
// Run from the repo root under Node (engine error texts are V8's) with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-ownership-fixtures.mjs
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { getPlatformSerializer } from "../../../src/services/platform-serializers.ts";
import { attachResourceOwnership } from "../../../src/services/materialization-ownership.ts";
import { getPlatformIds } from "../../../src/platforms/registry.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
const HOME = "/tmp/ht-ownership-fixture";
process.env.HOME = HOME;
process.env.HARNESSTAP_HOME = `${HOME}/.harnesstap`;
delete process.env.DSH_HOME;

let seed = 0x0fa11ed;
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
    return { ok: JSON.parse(JSON.stringify(await fn())) };
  } catch (error) {
    return { err: `${error?.name}: ${error?.message}` };
  }
}

const T = "2026-01-01T00:00:00.000Z";
let n = 0;
function resource(fields) {
  const id = chance(0.08) && n > 0 ? `r${int(n)}` : `r${n}`;
  n++;
  return {
    id,
    type: fields.type,
    name: fields.name,
    description: fields.description ?? pick(["", "Does a thing"]),
    content: fields.content ?? "",
    metadata: fields.metadata ?? {},
    source: fields.source ?? "",
    namespace: pick(["", "", "", "acme", "team/x"]),
    origin_kind: "manual",
    origin_ref: "",
    content_hash: "",
    content_blob_ref: "",
    created_at: T,
    updated_at: T,
  };
}

const MAKERS = [
  () => resource({ type: "instruction", name: pick(["main", "i1", "AGENTS"]), content: pick(["# Do this\n", "Second", ""]), source: pick(["", "AGENTS.md", "CLAUDE.md"]) }),
  () => resource({ type: "rule", name: pick(["style", "tests", "ts rules", "é"]), content: pick(["Use tabs.", "", "---\nglobs: ['*.ts']\n---\nTyped"]), metadata: pick([{}, { globs: ["*.ts"] }, { alwaysApply: true }, { paths: ["src/**"] }, { description: "d" }]) }),
  () => {
    const name = pick(["review", "deploy", "lint-it", "Big Skill"]);
    return resource({ type: "skill", name, content: pick([`---\nname: ${name}\ndescription: S\n---\nSkill body\n`, "Plain skill\n"]), metadata: pick([{}, { files: { "scripts/run.sh": "echo hi\n" } }]) });
  },
  () => resource({ type: "agent", name: pick(["helper", "planner", "rev"]), content: pick(["You help.", "---\nname: x\n---\nLive doc"]), metadata: pick([{}, { model: "sonnet", tools: ["Read"] }, { color: "blue" }]) }),
  () => resource({ type: "command", name: pick(["deploy", "review", "ship"]), content: pick(["Run it.", "", "---\ndescription: D\n---\nB"]) }),
  () => resource({ type: "hook", name: pick(["lint", "fmt check"]), metadata: pick([
    { event: "PostToolUse", script: "npm run lint", matcher: "*", timeout: 30 },
    { event: "PreToolUse", script: "x", matcher: "Bash" },
    { event: "Stop", script: "done" },
    { event: "SessionStart", script: "" },
  ]) }),
  () => resource({ type: "mcp_server", name: pick(["one", "two", "docs", "10"]), metadata: pick([
    { transport: "stdio", command: "npx", args: ["-y", "pkg"] },
    { transport: "stdio", command: "uvx", args: ["srv"], env: { K: "v" } },
    { transport: "http", url: "https://mcp.example" },
    { transport: "sse", url: "https://sse.example", headers: { A: "b" } },
  ]) }),
  () => resource({ type: "permission", name: pick(["p1", "p2"]), metadata: pick([{ action: "allow", pattern: "Bash(ls)" }, { action: "deny", pattern: "Write" }, { action: "ask", pattern: "Read" }]) }),
  () => resource({ type: "env_var", name: pick(["e1", "e2"]), metadata: pick([{ key: "HT", value: "1" }, { key: "API_URL", value: "https://x" }]) }),
  () => resource({ type: "model_config", name: "default", metadata: pick([{ model: "sonnet" }, { model: "gpt-5" }, {}]) }),
];

const DEDICATED = ["claude-code", "cursor", "codex", "goose", "opencode", "github-copilot", "copilot-cli", "gemini-cli", "grok-build", "deepseek-harness", "muse-code", "minimax-code"];
const GENERIC = getPlatformIds().filter((id) => !DEDICATED.includes(id));
const ALL = [...DEDICATED, ...GENERIC, "no-such-harness"];

const cases = [];
for (let c = 0; c < 12 * ALL.length; c++) {
  const platformId = ALL[c % ALL.length];
  const target = c % 2 === 0 ? "project" : "global";
  rmSync(HOME, { recursive: true, force: true });
  mkdirSync(`${HOME}/proj`, { recursive: true });
  const root = target === "project" ? `${HOME}/proj` : HOME;
  n = 0;
  const resources = Array.from({ length: int(10) }, () => pick(MAKERS)());
  const out = { platformId, target, root, resources };
  let serializer;
  try {
    serializer = getPlatformSerializer(platformId);
  } catch (error) {
    out.serializerErr = `${error?.name}: ${error?.message}`;
    cases.push(out);
    continue;
  }
  const combined = await capture(() => serializer.serialize(resources, root, { target }));
  out.combined = combined;
  out.paths = [];
  for (const r of resources) {
    out.paths.push(await capture(async () => (await serializer.serialize([r], root, { target })).map((f) => f.path)));
  }
  out.extra = chance(0.5) ? [{ path: pick(["uncovered.md", "AGENTS.md", ".mcp.json"]), content: "u" }] : [];
  const files = [...(combined.ok ?? []), ...out.extra];
  out.owned = await capture(() => attachResourceOwnership(files, resources, { platformId, rootPath: root, target }));
  cases.push(out);
}
rmSync(HOME, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/ownership.json", import.meta.url), `${JSON.stringify({ home: HOME, cases })}\n`);
const errs = cases.filter((c) => c.owned?.err).length;
console.log(`${cases.length} cases, ${cases.reduce((a, c) => a + c.resources.length, 0)} resources, ${errs} ownership errors, ${cases.filter((c) => c.serializerErr).length} serializer errors`);
