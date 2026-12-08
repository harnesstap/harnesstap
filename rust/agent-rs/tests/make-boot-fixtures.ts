// Records the original sidecar boot (`bootAgentDatabase`: assertHomeWritable, then
// bootstrapLocalLibrary) on prepared HOMEs, as fixtures for tests/boot_fixtures.rs.
// Run from the repository root: bun rust/agent-rs/tests/make-boot-fixtures.ts
// Each scenario runs in its own bun process (getDb keeps one connection per process).
import { spawnSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { scenarios } from "./boot-scenarios.ts";

const out = "rust/agent-rs/tests/fixtures/boot.json";

if (process.argv[2] === "--one") {
  const name = process.argv[3] ?? "";
  const home = join("/tmp", `ht-boot-${name}`);
  const { bootstrapLocalLibrary } = await import("../../../src/services/bootstrap-local-library.ts");
  const { applyStep, dumpHome } = await import("./boot-scenarios.ts");
  const runs: unknown[] = [];
  const between = scenarios[name]?.between ?? [];
  for (let run = 0; run <= between.length; run++) {
    if (run > 0) {
      // The next boot sees what the step changed, as a later sidecar start would.
      applyStep(home, between[run - 1] ?? {});
    }
    try {
      const result = await bootstrapLocalLibrary();
      runs.push({ firstRun: result.firstRun });
    } catch (error) {
      runs.push({ error: error instanceof Error ? error.message : String(error) });
    }
  }
  console.log(JSON.stringify({ runs, home: dumpHome(home) }));
  process.exit(0);
}

const fixtures: Record<string, unknown> = {};
for (const [name, scenario] of Object.entries(scenarios)) {
  const home = join("/tmp", `ht-boot-${name}`);
  rmSync(home, { recursive: true, force: true });
  for (const [path, text] of Object.entries(scenario.files)) {
    mkdirSync(dirname(join(home, path)), { recursive: true });
    writeFileSync(join(home, path), text);
  }
  const child = spawnSync(process.execPath, [import.meta.path, "--one", name], {
    env: {
      PATH: process.env.PATH,
      HOME: home,
      HARNESSTAP_TELEMETRY: "0",
      TZ: "UTC",
      LANG: "C.UTF-8",
      HTTP_PROXY: "http://127.0.0.1:9",
      HTTPS_PROXY: "http://127.0.0.1:9",
    },
    encoding: "utf8",
  });
  if (child.status !== 0) {
    throw new Error(`${name}: ${child.stderr}`);
  }
  const lines = child.stdout.trim().split("\n");
  fixtures[name] = { files: scenario.files, between: scenario.between ?? [], ...JSON.parse(lines[lines.length - 1] ?? "null") };
  rmSync(home, { recursive: true, force: true });
}
writeFileSync(out, `${JSON.stringify(fixtures, null, 1)}\n`);
console.log(`wrote ${Object.keys(fixtures).length} scenarios to ${out}`);
