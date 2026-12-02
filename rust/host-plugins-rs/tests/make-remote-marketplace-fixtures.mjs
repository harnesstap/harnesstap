// Records `remoteMarketplaceUrl(homeRoot, marketplace)` of
// src/services/claude-marketplace-registration.ts for tests/remote_marketplace_fixtures.rs:
// HarnessTap settings (config.jsonc or config.json, under `HARNESSTAP_HOME` or the home's
// `.harnesstap`, missing or broken) registering marketplaces with remote, local and blank URLs,
// padded names and every platform list, asked for registered, built-in (`cursor-public`), well
// known, `local`, empty, unknown and Object.prototype names (the original's TypeError recorded
// as `${name}: ${message}`).
// Run from the repo root under Node:
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-remote-marketplace-fixtures.mjs
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const ROOT = "/tmp/ht-remote-marketplace";
rmSync(ROOT, { recursive: true, force: true });
const { remoteMarketplaceUrl } = await import("../../../src/services/claude-marketplace-registration.ts");

let seed = 0x3e3e;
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

const NAMES = ["mp", " mp ", "local", "", "cursor-public", "claude-plugins-official", "ecc", "other", "Mp"];
const URLS = ["https://github.com/a/b.git", " https://x.dev/r.git ", "git@github.com:a/b.git", "file:///tmp/m", "/abs/m", "./m", "../m", "~/m", "C:\\m", "c:/m", "", "  ", 5, null, "https://github.com/cursor/plugins.git"];
const PLATFORMS = [["claude-code"], ["cursor"], [], ["nope"], "claude-code", null, ["cursor", "claude-code"]];

const cases = [];
for (let i = 0; i < 1800; i++) {
  // The last 300 use Object.prototype names, registered or not.
  if (i === 1500) NAMES.splice(0, NAMES.length, "constructor", "__proto__", "toString", "valueOf", "mp", "hasOwnProperty");
  const home = `${ROOT}/h${i}`;
  const useEnv = chance(0.5);
  const ht = useEnv ? `${home}/.ht` : `${home}/.harnesstap`;
  if (useEnv) process.env.HARNESSTAP_HOME = ht;
  else delete process.env.HARNESSTAP_HOME;
  let config = null;
  let file = null;
  if (chance(0.85)) {
    file = chance(0.8) ? "config.jsonc" : "config.json";
    if (chance(0.05)) config = "{ broken";
    else {
      const marketplaces = [];
      for (let k = int(4); k > 0; k--) {
        const row = {};
        if (chance(0.95)) row.name = pick(NAMES);
        if (chance(0.95)) row.url = pick(URLS);
        if (chance(0.95)) row.platforms = pick(PLATFORMS);
        marketplaces.push(chance(0.05) ? pick([null, 5, "x"]) : row);
      }
      config = `// settings\n${JSON.stringify({ plugins: { marketplaces } }, null, 2)}\n`;
    }
    mkdirSync(ht, { recursive: true });
    writeFileSync(join(ht, file), config);
  }
  const marketplace = pick(NAMES);
  let out;
  try {
    out = remoteMarketplaceUrl(home, marketplace) ?? null;
  } catch (e) {
    out = { error: `${e.name}: ${e.message}` };
  }
  cases.push({ home, htEnv: useEnv ? ht : null, file, config, marketplace, out });
  rmSync(home, { recursive: true, force: true });
}
rmSync(ROOT, { recursive: true, force: true });
writeFileSync(new URL("./fixtures/remote-marketplace.json", import.meta.url), `${JSON.stringify(cases)}\n`);
console.log(`cases ${cases.length}, remote ${cases.filter((c) => c.out).length}`);
