import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "bun:test";
import { createHtSandbox, type HtSandbox } from "../helpers/ht.ts";

const fixture = join(import.meta.dirname, "../fixtures/skill-packages/mattpocock-minimal");

describe("apply and revert with the built ht", () => {
  let sandbox: HtSandbox | undefined;

  afterEach(() => {
    sandbox?.cleanup();
    sandbox = undefined;
  });

  function run(...args: string[]): unknown {
    const result = sandbox!.ht(...args, "--format", "json");
    // A global apply of a plain plugin warns on stderr, so only the exit code is checked.
    expect(result.exitCode, result.stderr).toBe(0);
    return JSON.parse(result.stdout);
  }

  it("writes a plugin into a project and a home folder, then takes it out again", () => {
    sandbox = createHtSandbox("ht-roundtrip-");
    const written = ".claude/skills/caveman/SKILL.md";
    const targets = [
      { args: ["--project", "."], file: join(sandbox.projectDir, written) },
      { args: ["--global"], file: join(sandbox.homeDir, written) },
    ];
    run("init");
    run("plugin", "create", "rt", "--from", fixture, "--skill", "caveman", "--yes");

    for (const target of targets) {
      // A project apply lists files per harness, a global one at the top.
      const apply = () => {
        const out = run("apply", "rt", ...target.args, "--harness", "claude-code") as {
          snapshot_id?: string;
          written_files?: string[];
          platforms?: { written_files: string[] }[];
        };
        return { snapshot: out.snapshot_id, files: out.written_files ?? out.platforms?.[0]?.written_files };
      };
      const first = apply();
      expect(first.files).toEqual([written]);
      expect(readFileSync(target.file, "utf-8")).toContain("caveman");
      expect(apply().files).toEqual([]);

      const reverted = run("revert", first.snapshot!);
      expect(existsSync(target.file), `${target.args.join(" ")}: ${JSON.stringify(reverted)}`).toBe(false);
    }
  });
});
