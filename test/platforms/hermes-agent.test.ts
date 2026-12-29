import { describe, expect, it } from "bun:test";
import { getPlatform } from "../../apps/desktop/src/shared/platforms/registry.ts";

describe("hermes-agent registry paths", () => {
  it("keeps MCP on the global config.yaml and skills on native Hermes folders", () => {
    const hermes = getPlatform("hermes-agent");
    expect(hermes).toBeDefined();
    expect(hermes?.projectPaths.mcp).toBeUndefined();
    expect(hermes?.globalPaths.mcp).toBe("~/.hermes/config.yaml");
    expect(hermes?.globalPaths.settings).toBe(hermes?.globalPaths.mcp);
    expect(hermes?.projectPaths.skills).toBe(".hermes/skills/");
    expect(hermes?.globalPaths.skills).toBe("~/.hermes/skills/");
  });

  it("does not claim unsupported resource types", () => {
    const hermes = getPlatform("hermes-agent");
    expect([...(hermes?.supports ?? [])].sort()).toEqual([
      "instructions",
      "mcp",
      "skills",
    ]);
  });
});
