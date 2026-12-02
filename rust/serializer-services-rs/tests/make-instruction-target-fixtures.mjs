// Records src/services/instruction-target.ts for tests/instruction_target_fixtures.rs:
// filterInstructionsForTargetPath on generated resources and allowed paths drawn from the
// registry's instruction paths. Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializer-services-rs/tests/make-instruction-target-fixtures.mjs
import { mkdirSync, writeFileSync } from "node:fs";
import { getAllPlatforms } from "../../../src/platforms/registry.ts";
import { filterInstructionsForTargetPath } from "../../../src/services/instruction-target.ts";

let seed = 0x51d3e;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

const known = ["~/.agents/AGENTS.md", ".agents/AGENTS.md"];
for (const p of getAllPlatforms()) {
  for (const c of [p.projectPaths.instructions, p.projectPaths.legacy_instructions, p.globalPaths.instructions]) if (c) known.push(c);
  for (const r of p.relatedLocations ?? []) known.push(r.path);
}
const OTHER = ["", " ", "manual", " manual ", "MANUAL", "notes/README.md", "x/AGENTS.md", "x/CLAUDE.md", "CLAUDE.md", "AGENTS.md", "pkg/apm.yml", "~/", "docs\\AGENTS.md", ".github\\copilot-instructions.md", "\tmanual\n", "\u00a0"];
function variant(path) {
  const r = rand();
  if (r < 0.15 && !path.startsWith("~/")) return `~/${path}`;
  if (r < 0.3 && path.startsWith("~/")) return path.slice(2);
  if (r < 0.4) return `./${path.replace(/^~\//, "")}`;
  if (r < 0.5) return path.replace(/\//g, "\\");
  if (r < 0.55) return path.toUpperCase();
  return path;
}
const source = () => (chance(0.1) ? pick([undefined, null]) : chance(0.6) ? variant(pick(known)) : pick(OTHER));

const cases = [];
for (let i = 0; i < 800; i++) {
  const resources = Array.from({ length: 1 + int(6) }, () => {
    const r = { type: chance(0.85) ? "instruction" : pick(["skill", "rule", "agent"]), name: `r${int(1000)}` };
    const s = source();
    if (s !== undefined) r.source = s;
    return r;
  });
  const allowed = Array.from({ length: int(3) }, () => (chance(0.8) ? variant(pick(known)) : pick(OTHER)));
  const kept = filterInstructionsForTargetPath(resources, allowed).map((r) => resources.indexOf(r));
  cases.push({ resources, allowed, kept });
}
mkdirSync(new URL("./fixtures/", import.meta.url), { recursive: true });
writeFileSync(new URL("./fixtures/instruction-target.json", import.meta.url), `${JSON.stringify(cases)}\n`);
console.log(`instruction-target ${cases.length} kept ${cases.reduce((n, c) => n + c.kept.length, 0)} of ${cases.reduce((n, c) => n + c.resources.length, 0)}`);
