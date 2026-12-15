// Records parseApPackageFiles (src/services/agent-plugins/import.ts) for
// tests/package_fixtures.rs. Run from the repo root under Node:
//   TZ=UTC node --no-warnings --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-bundle-rs/tests/make-package-fixtures.mjs
import { writeFileSync } from "node:fs";
import { parseApPackageFiles } from "../../../src/services/agent-plugins/import.ts";
import { cases } from "./package-cases.mjs";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

const out = cases.map(({ name, files, held }) => {
  const recorded = { name, files: Object.entries(files).map(([path, e]) => [path, e.encoding, e.content]) };
  if (held) return { ...recorded, held };
  try {
    const parsed = parseApPackageFiles(files);
    // A resource is a struct in Rust: one field order for all of them.
    parsed.resources = parsed.resources.map(({ type, name, description, content, metadata, source, ...rest }) => ({
      type, name, description, content, metadata, source, ...rest,
    }));
    // The text, so key order is compared too.
    return { ...recorded, parsed: JSON.stringify(parsed) };
  } catch (error) {
    return { ...recorded, error: error.message };
  }
});
writeFileSync(new URL("./fixtures/package.json", import.meta.url), `${JSON.stringify(out, null, 1)}\n`);
console.log(`${out.length} packages, ${out.filter((c) => c.error).length} errors, ${out.filter((c) => c.held).length} held`);
