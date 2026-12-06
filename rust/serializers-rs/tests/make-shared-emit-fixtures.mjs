// Records the pure shared-emit-paths.ts helpers generateFiles does not call, for
// tests/shared_emit_fixtures.rs: preferSharedSkillEmits, skillPlacementsFromPaths and
// flattenUniqueFiles, over random apply results. Record on Linux, under Node, as a user who
// is not root, from the main checkout (node_modules linked as ./node_modules in the worktree):
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 sh -c 'unset SHELL; \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-shared-emit-fixtures.mjs'
import { writeFileSync } from "node:fs";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
if (process.env.SHELL) throw new Error("run with SHELL unset");

// applier.ts loads the modules in an order that avoids an import cycle.
await import("../../../src/services/applier.ts");
const shared = await import("../../../src/services/shared-emit-paths.ts");
const { getPlatformIds } = await import("../../../src/platforms/registry.ts");

let seed = 0x5ae3d;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

const IDS = [...getPlatformIds(), "no-such-harness"];
const consumeDirs = [...new Set(IDS.flatMap((id) => ["project", "global"].flatMap((t) => shared.skillConsumeDirs(id, t))))];
const DIRS = [...consumeDirs, "skills/", "x/skills/", ".agents\\skills\\", "plugins/p/skills/"];
const NAMES = ["alpha", "beta", "gamma", "é", "a b", "SKILL"];
const RESTS = ["SKILL.md", "SKILL.md", "ref/notes.md", "scripts/run.sh", "SKILL.MD"];
const OTHER = ["AGENTS.md", ".claude/commands/x.md", "CLAUDE.md", ".cursor/rules/a.mdc", ".codex\\config.toml"];

function results() {
  const count = int(5);
  return Array.from({ length: count }, () => {
    const files = [];
    for (let i = int(7); i > 0; i--) {
      const path = chance(0.8) ? `${pick(DIRS)}${pick(NAMES)}/${pick(RESTS)}` : pick(OTHER);
      const file = { path, content: `c${int(4)}` };
      if (chance(0.1)) file.encoding = "base64";
      if (chance(0.1)) file.managedKeys = { mcpServers: ["s"] };
      files.push(file);
    }
    return { platformId: pick(IDS), files };
  });
}

const prefer = Array.from({ length: 400 }, () => {
  const input = results();
  const platforms = Array.from({ length: int(5) }, () => pick(IDS));
  for (const r of input) if (chance(0.7)) platforms.push(r.platformId);
  const target = pick(["project", "global"]);
  const skip = chance(0.3) ? NAMES.filter(() => chance(0.4)) : undefined;
  const output = shared.preferSharedSkillEmits(
    structuredClone(input),
    platforms,
    target,
    skip ? { skipSkillNames: new Set(skip) } : undefined,
  );
  return { input, platforms, target, skip: skip ?? null, output: JSON.parse(JSON.stringify(output)) };
});

const placements = Array.from({ length: 200 }, () => {
  const paths = Array.from({ length: int(8) }, () => (chance(0.85) ? `${pick(DIRS)}${pick(NAMES)}/${pick(RESTS)}` : pick(OTHER)));
  return { paths, output: [...shared.skillPlacementsFromPaths(paths)] };
});

const flatten = Array.from({ length: 200 }, () => {
  const input = results();
  return { input, output: JSON.parse(JSON.stringify(shared.flattenUniqueFiles(structuredClone(input)))) };
});

writeFileSync(new URL("./fixtures/shared-emit.json", import.meta.url), `${JSON.stringify({ prefer, placements, flatten })}\n`);
const changed = prefer.filter((c) => JSON.stringify(c.input) !== JSON.stringify(c.output)).length;
console.log(`${prefer.length} prefer (${changed} changed), ${placements.length} placements, ${flatten.length} flatten`);
