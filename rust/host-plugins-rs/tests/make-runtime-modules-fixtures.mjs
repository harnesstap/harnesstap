// Records src/services/host-plugin-runtime-modules.ts for tests/runtime_modules_fixtures.rs:
// `filterHostPluginRuntimeFiles(files, allowRuntimeModules)` over random plugin trees (module
// files under hooks/, hooks.json loaders naming modules or declarative hooks, plugin manifests
// with a `hooks` path, base64 files, odd paths (absolute ones too) and JSON). A case whose JSON serde_json may
// read differently is marked `held`.
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-runtime-modules-fixtures.mjs
import { writeFileSync } from "node:fs";
import { filterHostPluginRuntimeFiles } from "../../../src/services/host-plugin-runtime-modules.ts";

let seed = 0x7a11;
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

const MODULE_PATHS = [
  "hooks/index.js", "hooks/run.TS", "hooks/lib/util.mjs", "hooks/a.cjs", "hooks/x.tsx", "hooks/y.mts",
  "hooks", "hooks/readme.md", "scripts/run.js", "lib/mod.ts", "hooks\\win.js", "hooksx/a.js",
  "hooks/é.js", "hooks/😀.js", "hooks/\uff5e.js", "hooks/Z.js", "hooks/a b.js",
];
const REFS = [
  "./index.js", "index.js", "./lib/util.mjs", "../scripts/run.js", "../../up.js", "./a b.js", "*.js",
  "mod?.ts", "./hooks/index.js", "hooks/index.js", "a//b.js", "/abs.js", "dir/", "run.sh", "x.JSX",
  "./././c.js", ".\\win.js", "scripts\\run.js", "./", "", "lib/mod.ts", "x.js\n", "\u00a0y.js",
  "${CLAUDE_PLUGIN_ROOT}/hooks/index.js", "node ./hooks/index.js",
];
const hookEntry = () => pick([
  () => ({ type: "command", command: pick(["./hooks/index.js", "echo hi", "node x.js"]) }),
  () => ({ type: "http", url: "https://h" }),
  () => ({ type: "prompt", prompt: "./p.js" }),
  () => ({ type: "module", module: pick(REFS) }),
  () => pick(REFS),
  () => ({ command: 5, path: pick(REFS) }),
  () => ({ hooks: [pick(REFS)] }),
])();
const loaderJson = () => {
  const r = rand();
  if (r < 0.08) return pick(["{ nope", "", "null", "5", "\"./index.js\"", "[\"./a.js\"]", "{\"hooks\":\"\\ud800.js\"}", "{\"n\":1e400}"]);
  const doc = {};
  if (chance(0.85)) {
    const hooks = pick([
      () => ({ [pick(["PreToolUse", "Stop", "10", "__proto__"])]: Array.from({ length: int(3) }, () => ({ matcher: pick(["Bash", "*"]), hooks: Array.from({ length: int(3) }, hookEntry) })) }),
      () => Array.from({ length: int(3) }, hookEntry),
      () => pick(REFS),
      () => ({}),
      () => ({ Stop: pick(REFS) }),
    ])();
    doc.hooks = hooks;
  }
  if (chance(0.3)) doc.description = pick(["d", "./x.js"]);
  if (chance(0.2)) doc.__proto__x = pick(REFS);
  if (chance(0.1)) doc.n = pick([1.0, -0, 12345678901234567890, 1e21, 0.1]);
  let text = JSON.stringify(doc, null, pick([0, 2]));
  if (chance(0.1)) text = text.replace("{", "{\"__proto__\": {\"hooks\": [\"./p.js\"]},");
  if (chance(0.05)) text = text.replace("{", "{\"10\": \"./ten.js\", \"2\": 1,");
  return text;
};
const manifest = () => pick([
  () => JSON.stringify({ name: "p", hooks: pick(REFS) }),
  () => JSON.stringify({ name: "p", hooks: { Stop: [] } }),
  () => JSON.stringify({ name: "p" }),
  () => JSON.stringify(["./a.js"]),
  () => "{ nope",
])();

function tree() {
  const files = [];
  const add = (relativePath, content, encoding) => files.push({ relativePath, content, ...(encoding ? { encoding } : {}) });
  for (let i = 0; i < int(5); i++) add(pick(MODULE_PATHS), "module.exports = {}", chance(0.1) ? pick(["base64", "utf8"]) : undefined);
  for (let i = 0; i < int(3); i++) add(pick(["hooks/hooks.json", "hooks.json", "sub/hooks.json", "hooks\\hooks.json", "a/b/hooks.json", "xhooks.json", "./hooks.json", "/hooks.json", "//hooks.json", "/x/hooks.json"]), loaderJson(), chance(0.1) ? pick(["base64", "utf8"]) : undefined);
  if (chance(0.5)) add(pick(["plugin.json", ".claude-plugin/plugin.json", ".cursor-plugin/plugin.json", "x/plugin.json"]), manifest(), chance(0.05) ? "base64" : undefined);
  for (let i = 0; i < int(3); i++) add(pick(["index.js", "lib/mod.ts", "scripts/run.js", "skills/s/SKILL.md", "up.js", "ten.js", "p.js", "c.js", "abs.js", "/abs.js", "/x/abs.js"]), "x");
  return files.sort(() => rand() - 0.5);
}

const cases = [];
for (let i = 0; i < 3000; i++) {
  const files = tree();
  const allow = chance(0.1);
  const held = !allow && files.some((f) => f.encoding !== "base64" && /\\ud800|1e400/.test(f.content) && /(^|\/)(hooks\.json|plugin\.json)$/.test(f.relativePath.replaceAll("\\", "/")));
  const c = { files, allow };
  if (held) c.held = true;
  else c.result = JSON.parse(JSON.stringify(filterHostPluginRuntimeFiles(files, allow)));
  cases.push(c);
}
// Hand-built: an absolute ref in a loader at the plugin root resolves as it is written
// (`posix.normalize`), not joined under ".".
for (const loader of ["hooks.json", "./hooks.json", "/hooks.json", "//hooks.json"]) {
  for (const file of ["abs.js", "/abs.js", "hooks/abs.js"]) {
    for (const ref of ["/abs.js", "./abs.js", "//abs.js"]) {
      const files = [
        { relativePath: loader, content: JSON.stringify({ hooks: [ref] }) },
        { relativePath: file, content: "x" },
      ];
      cases.push({ files, allow: false, result: JSON.parse(JSON.stringify(filterHostPluginRuntimeFiles(files, false))) });
    }
  }
}
writeFileSync(new URL("./fixtures/runtime-modules.json", import.meta.url), `${JSON.stringify(cases)}\n`);
const skipped = cases.filter((c) => c.result?.skippedModules.length).length;
const rewritten = cases.filter((c) => c.result?.files.some((f) => !c.files.includes(f) && /hooks\.json$/.test(f.relativePath) && c.files.find((o) => o.relativePath === f.relativePath)?.content !== f.content)).length;
console.log(`${cases.length} cases, ${cases.filter((c) => c.held).length} held, ${skipped} with skipped modules, ${rewritten} with a rewritten loader`);
