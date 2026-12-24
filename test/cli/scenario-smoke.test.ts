import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "bun:test";
import { initGitRepo } from "../helpers/git.ts";
import { createHtSandbox, type HtSandbox } from "../helpers/ht.ts";
import { writeTextFile } from "../helpers/fs.ts";

interface ScenarioSmokeCase {
  id: number;
  argv: string[];
  requiresGitOrigin?: boolean;
  requiresProjectConfig?: boolean;
  expectFailure?: boolean;
}

const repoRoot = join(import.meta.dirname, "../..");
const skillPackageFixture = join(repoRoot, "test/fixtures/skill-packages/mattpocock-minimal");
const smokeCases = JSON.parse(
  readFileSync(join(repoRoot, "docs/scenarios/scenario-smoke.json"), "utf-8"),
) as ScenarioSmokeCase[];

const VALID_PROJECT_CONFIG = `name: demo
version: "1.0.0"
default_profile: dev
profiles:
  - name: dev
    source: local
    selector: default
`;

function resolveSmokeArgv(argv: string[], sandbox: HtSandbox): string[] {
  return argv.map((arg) => {
    if (arg === "__MIGRATE_OUT__") return join(sandbox.rootDir, "migrate-smoke.json");
    if (arg === "__MISSING_ARCHIVE__") return join(sandbox.rootDir, "missing-migrate-archive.tar.gz");
    if (arg === "__SKILL_PACKAGE_FIXTURE__") return skillPackageFixture;
    return arg;
  });
}

describe("scenario smoke harness", () => {
  for (const scenario of smokeCases) {
    it(`scenario ${scenario.id} runs ${scenario.argv.join(" ")}`, () => {
      const sandbox = createHtSandbox(`scenario-smoke-${scenario.id}-`);
      try {
        if (scenario.requiresGitOrigin) {
          initGitRepo(sandbox.projectDir, "git@github.com:acme/smoke.git");
        }
        if (scenario.requiresProjectConfig) {
          writeTextFile(join(sandbox.projectDir, "apm.yml"), VALID_PROJECT_CONFIG);
        }
        if (scenario.id !== 1) {
          expect(sandbox.ht("init", "--format", "json").exitCode).toBe(0);
        }
        if (scenario.requiresGitOrigin) {
          sandbox.ht("harness", "set", "--main", "claude-code");
        }
        const result = sandbox.ht(...resolveSmokeArgv(scenario.argv, sandbox));
        expect(result.exitCode, result.stderr).toBe(scenario.expectFailure ? 1 : 0);
      } finally {
        sandbox.cleanup();
      }
    });
  }
});
