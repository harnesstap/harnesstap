import { describe, expect, it } from "bun:test";
import { fileURLToPath } from "node:url";

const repoRoot = fileURLToPath(new URL("../../", import.meta.url));

// The test runner shares one module cache across files, so the import order is checked in a
// fresh process: loading a provider module first used to reach registry.ts through an import
// cycle while the provider class was still uninitialized.
describe("plugin registry import order", () => {
  it("loads when copilot-cli.ts is imported first", () => {
    const script = [
      'await import("./src/plugins/providers/copilot-cli.ts");',
      'const { getPluginProvider } = await import("./src/plugins/registry.ts");',
      'console.log(getPluginProvider("copilot-cli")?.constructor.name);',
    ].join("\n");
    const run = Bun.spawnSync([process.execPath, "-e", script], {
      cwd: repoRoot,
      env: { ...process.env, HARNESSTAP_TELEMETRY: "0" },
    });
    expect(run.stderr.toString()).not.toContain("before initialization");
    expect(run.exitCode).toBe(0);
    expect(run.stdout.toString().trim()).toBe("CopilotPluginProvider");
  });
});
