// Records the planning half of src/services/host-plugin-material.ts for
// tests/skill_hub_fixtures.rs: portableHarnessesForPluginFanout, nativeSkillDir and
// planPluginSkillHub over every registry platform, both targets, generated skill names.
// Pure (no file system). Run from the repository root:
//   bun rust/serializers-rs/tests/make-skill-hub-fixtures.ts
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { getAllPlatforms } from "../../../src/platforms/registry.ts";
import {
  nativeSkillDir,
  planPluginSkillHub,
  portableHarnessesForPluginFanout,
} from "../../../src/services/host-plugin-material.ts";

let seed = 0x5b1d4e;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = <T>(xs: T[]): T => xs[Math.floor(rand() * xs.length)];
const int = (n: number) => Math.floor(rand() * n);

const ids = [...getAllPlatforms().map((p) => p.id), "unknown", ""];
const NAMES = ["review", "a", "Ünï", "x y", "", "sub/dir", "back\\slash", "trail/", "trail//", "dup", "dup"];
const DIRS = ["/home/u/.claude/plugins/cache/m/p/1.0.0/skills/review", "/s", "C:\\x\\skills\\a", ""];

const native: unknown[] = [];
for (const id of ids) {
  for (const target of ["global", "project"] as const) {
    native.push({ id, target, out: nativeSkillDir(id, target) ?? null });
  }
}
const cases: unknown[] = [];
for (let i = 0; i < 800; i++) {
  const platforms = Array.from({ length: int(6) }, () => pick(ids));
  const target = pick(["global", "project"] as const);
  const skills = Array.from({ length: int(4) }, () => ({ name: pick(NAMES), sourceDir: pick(DIRS), plugin: {} }));
  cases.push({
    platforms,
    target,
    skills,
    portable: portableHarnessesForPluginFanout(platforms),
    plans: planPluginSkillHub(skills as never, portableHarnessesForPluginFanout(platforms), target),
  });
}
const here = dirname(new URL(import.meta.url).pathname);
writeFileSync(join(here, "fixtures/skill-hub.json"), `${JSON.stringify({ native, cases })}\n`);
console.log(`${native.length} native, ${cases.length} plans`);
