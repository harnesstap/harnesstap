// Records the version name helpers of src/services/host-plugin-versions.ts for
// tests/host_versions_fixtures.rs: `isCacheVersionDirectoryName(name)`,
// `resolvedVersionFromInstallRoot(root, manifestVersion)` and
// `sortHostPluginVersionNames(versions)` over random names (semvers with
// prereleases, build metadata, `v` prefixes, padding and leading zeros, git
// commit hashes of every length and case, accented, CJK, emoji and punctuation
// names, empty strings and duplicates).
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-host-versions-fixtures.mjs
import { writeFileSync } from "node:fs";

const { isCacheVersionDirectoryName, resolvedVersionFromInstallRoot, sortHostPluginVersionNames } =
  await import("../../../src/services/host-plugin-versions.ts");

let seed = 0x5ab1;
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

const FIXED = [
  "", "1.0.0", "1.0.0", "v1.0.0", "=1.0.0", " 1.0.0", "1.0.0 ", "01.0.0", "1.0", "1", "1.0.0-alpha",
  "1.0.0-alpha.1", "1.0.0-beta", "1.0.0-0", "1.0.0-rc.10", "1.0.0-rc.2", "1.0.0+build", "1.0.0+other",
  "2.0.0", "10.0.0", "1.10.0", "1.2.3-x.7.z.92", "abcdef0", "ABCDEF0", "abcdef", "abcdefg1234567",
  "0123456789abcdef0123456789abcdef01234567", "0123456789abcdef0123456789abcdef012345678", "1234567",
  "deadbeef", "DeadBeef", "main", "Main", "latest", "unknown", "é", "e", "z", "Z", "日本", "😀", "-",
  "_", ".", "a b", "a\tb", "1.0.0\n", "abcdef0\n", "\u00e91.0", "v", "latest-1", "1.0.0.0",
  "9007199254740992.0.0", "1.0.0-", "1.0.0-a..b", "x.y.z",
];
const HEX = "0123456789abcdefABCDEF";
function name() {
  const r = int(6);
  if (r === 0) return pick(FIXED);
  if (r === 1) return `${chance(0.2) ? "v" : ""}${int(12)}.${int(12)}.${int(12)}${chance(0.3) ? `-${pick(["alpha", "beta", "rc", "0", "1"])}${chance(0.5) ? `.${int(5)}` : ""}` : ""}${chance(0.1) ? `+${pick(["b", "1", "x.y"])}` : ""}`;
  if (r === 2) {
    let s = "";
    const n = pick([5, 6, 7, 8, 12, 39, 40, 41]);
    for (let i = 0; i < n; i++) s += HEX[int(chance(0.9) ? 16 : HEX.length)];
    return s;
  }
  if (r === 3) return pick(["main", "dev", "Main", "é", "e", "日本", "😀", "a", "B", "-x", "_y", "1a"]) + (chance(0.3) ? String(int(20)) : "");
  return pick(FIXED);
}

const isCache = [];
for (let i = 0; i < 1500; i++) {
  const n = name();
  isCache.push({ name: n, out: isCacheVersionDirectoryName(n) });
}
const resolved = [];
const PARENTS = ["/tmp/x", "/tmp/x/", "", "/", "a/b", "/tmp/cache/mp/p"];
for (let i = 0; i < 1500; i++) {
  const n = name();
  const root = chance(0.1) ? pick(["/", "", "/tmp/x/", "a//"]) : `${pick(PARENTS)}${chance(0.5) ? "/" : ""}${n}${chance(0.1) ? "/" : ""}`;
  const manifest = pick([undefined, null, "", "unknown", "Unknown", "1.2.3", "v9", " ", name()]);
  resolved.push({ root, manifest: manifest ?? null, out: resolvedVersionFromInstallRoot(root, manifest) });
}
const sorted = [];
for (let i = 0; i < 1500; i++) {
  const list = [];
  const n = int(14);
  for (let j = 0; j < n; j++) list.push(chance(0.15) && list.length ? pick(list) : name());
  sorted.push({ list, out: sortHostPluginVersionNames(list) });
}
writeFileSync(
  new URL("./fixtures/host-versions.json", import.meta.url),
  `${JSON.stringify({ isCache, resolved, sorted }, null, 1)}\n`,
);
console.log(`isCache ${isCache.filter((c) => c.out).length}/${isCache.length}, resolved ${resolved.length}, sorted ${sorted.length}`);
