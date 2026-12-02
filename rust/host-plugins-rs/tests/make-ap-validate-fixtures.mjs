// Records src/services/agent-plugins/validate.ts (diagnoseApManifest in both modes,
// validateApManifest, withDefaultedApSchema with and without --verbose) for
// tests/ap_validate_fixtures.rs. Run from the repo root under Node:
//   TZ=UTC node --import ./rust/apm-rs/tests/ts-resolve.mjs rust/host-plugins-rs/tests/make-ap-validate-fixtures.mjs
import { writeFileSync } from "node:fs";
import {
  diagnoseApManifest,
  validateApManifest,
  withDefaultedApSchema,
} from "../../../src/services/agent-plugins/validate.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

let seed = 0x5a11d8;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);

const CURRENT = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
const values = {
  $schema: [CURRENT, CURRENT, CURRENT, "https://agentplugins.org/schema/v1/plugin.schema.json", "https://agentplugins.org/schemas/v1/plugin.json",
    "https://agent-plugins.org/schemas/2.0.0/plugin.schema.json", "https://agent-plugins.org/schemas/", "https://example.com/x.json", "", " ", 1, null, [], {}, true],
  name: ["my-plugin", "a", "a.b", "a-b.c-d", "x".repeat(64), "x".repeat(65), "A", "a--b", "a..b", "-a", "a-", ".a", "é", "", "a b", "a_b", "9", 1, null, [], {}],
  version: ["1.0.0", "1.0.0", "0.0.1-beta.1+build.5", "1.0", "v1.0.0", "=1.0.0", " 1.0.0 ", "", "01.0.0", "1.0.0-01", "1.2.3-α", `1.0.0-${"a".repeat(300)}`, "9007199254740992.0.0", 1, 1.5, null, [], {}, false],
  description: ["A plugin", "", "é\nline", 3, null, [], {}],
  homepage: ["https://example.com", "", 0, null, []],
  repository: ["https://github.com/a/b", "", { url: "x" }, null, 2],
  license: ["MIT", "", null, false],
  keywords: [[], ["a"], ["a", "b"], ["a", 1], "a", null, {}, [null]],
  author: [{ name: "N" }, { name: "N", email: "e@x", url: "https://x" }, { name: 1 }, { foo: "x" }, { "0": "x", name: "y", "1": 2 },
    { email: null }, {}, "str", [], null, 3, { url: "u", name: "n", zz: [] }],
  extensions: [{}, { "com.harnesstap": {} }, { "com.harnesstap": { a: 1 }, "org.x": [] }, [], "x", null, 1],
};
const unknownKeys = ["foo", "__proto__", "0", "10", "1", "constructor", "toString", "Name", "$Schema", "extensions ", "hasOwnProperty", "4294967295", "4294967294", "-1", "01"];
const unknownValues = ["x", 1, null, [], {}, { name: "n" }];

function randomManifestText() {
  const entries = [];
  const keys = Object.keys(values);
  for (const key of keys) {
    if (rand() < (key === "$schema" || key === "name" || key === "version" ? 0.85 : 0.3)) entries.push([key, pick(values[key])]);
  }
  const extra = rand() < 0.4 ? 1 + int(3) : 0;
  for (let i = 0; i < extra; i++) {
    const key = pick(unknownKeys);
    if (!entries.some(([k]) => k === key)) entries.push([key, pick(unknownValues)]);
  }
  for (let i = entries.length - 1; i > 0; i--) {
    const j = int(i + 1);
    [entries[i], entries[j]] = [entries[j], entries[i]];
  }
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${JSON.stringify(v)}`).join(",")}}`;
}

const texts = ["null", "[]", "[1]", "\"x\"", "1", "true", "{}",
  `{"$schema":"${CURRENT}","name":"ok","version":"1.0.0"}`,
  `{"$schema":"${CURRENT}","name":"ok"}`,
  `{"$schema":"${CURRENT}","name":"ok","version":""}`,
  `{"name":"ok","version":"1.0.0"}`,
  `{"$schema":"","name":"ok","version":"1.0.0"}`,
  `{"$schema":null,"name":"ok","version":"1.0.0"}`,
  `{"$schema":"https://agentplugins.org/schemas/v1/plugin.json","name":"ok","version":"1.0.0","0":1}`,
  `{"z":1,"$schema":"${CURRENT}","2":1,"name":"ok","1":1,"version":"1.0.0","__proto__":{"a":1}}`,
];
const valid = {
  $schema: [CURRENT], name: ["my-plugin", "a", "a.b", "x".repeat(64), "9"], version: ["1.0.0", "0.0.1-beta.1+build.5", "10.20.30"],
  description: ["A plugin", "", "é\nline"], homepage: ["https://example.com", ""], repository: ["https://github.com/a/b", ""],
  license: ["MIT", ""], keywords: [[], ["a"], ["a", "b"]], author: [{ name: "N" }, { name: "N", email: "e@x", url: "https://x" }, {}],
  extensions: [{}, { "com.harnesstap": {} }, { "com.harnesstap": { a: 1 }, "org.x": [] }],
};
function nearlyValidText() {
  const entries = [];
  for (const key of Object.keys(valid)) {
    if (key === "$schema" || key === "name" || rand() < (key === "version" ? 0.9 : 0.4)) entries.push([key, pick(valid[key])]);
  }
  const faults = int(3) === 0 ? 0 : 1;
  for (let f = 0; f < faults; f++) {
    if (rand() < 0.3) {
      const key = pick(unknownKeys);
      if (!entries.some(([k]) => k === key)) entries.push([key, pick(unknownValues)]);
    } else {
      const key = pick(Object.keys(values));
      const at = entries.findIndex(([k]) => k === key);
      const value = pick(values[key]);
      if (at >= 0) entries[at][1] = value;
      else entries.push([key, value]);
    }
  }
  if (rand() < 0.2) entries.reverse();
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${JSON.stringify(v)}`).join(",")}}`;
}
for (let i = 0; i < 1500; i++) texts.push(randomManifestText());
for (let i = 0; i < 1500; i++) texts.push(nearlyValidText());

const err = (e) => ({ name: e.name, message: String(e.message) });
const entries = (m) => (m === null ? null : Object.entries(m));
function defaulted(manifest, verbose) {
  const lines = [];
  const original = console.error;
  const argv = process.argv;
  console.error = (...args) => lines.push(args.join(" "));
  if (verbose) process.argv = [...argv, verbose];
  try {
    const out = withDefaultedApSchema(manifest);
    const isObject = typeof out.manifest === "object" && out.manifest !== null && !Array.isArray(out.manifest);
    return {
      manifest: isObject ? Object.entries(out.manifest) : out.manifest,
      same: out.manifest === manifest,
      defaulted: out.defaulted,
      upgradedFrom: out.upgradedFrom ?? null,
      stderr: lines,
    };
  } finally {
    console.error = original;
    process.argv = argv;
  }
}

const cases = [];
for (const text of texts) {
  const manifest = () => JSON.parse(text);
  const diagnose = (mode) => {
    const d = diagnoseApManifest(manifest(), mode);
    return { manifest: entries(d.manifest), fatal: d.fatal, reported: d.reported };
  };
  let validate;
  try {
    validateApManifest(manifest());
    validate = { ok: true };
  } catch (e) {
    validate = { err: { ...err(e), problems: e.problems } };
  }
  const input = manifest();
  const plain = defaulted(input, null);
  const verbose = defaulted(manifest(), pick(["-v", "--verbose"]));
  cases.push({ text, import: diagnose("import"), strict: diagnose("strict"), validate, defaulted: plain, verbose });
}
writeFileSync(new URL("./fixtures/ap-validate.json", import.meta.url), `${JSON.stringify(cases)}\n`);
console.log(`${cases.length} manifests, ${cases.filter((c) => c.validate.ok).length} valid, ${cases.filter((c) => c.import.manifest).length} imported`);
