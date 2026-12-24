import { describe, expect, it } from "bun:test";
import {
  diskCaptureHarnessScope,
  linkedHarnessGroups,
  normalizeScopeToRegistered,
  originHarnessesFromSourcePath,
  originHarnessFromSourcePath,
  parseHarnessScope,
  serializeHarnessScope,
} from "../../apps/desktop/src/shared/services/harness-scope.ts";
import { getAllPlatforms } from "../../apps/desktop/src/shared/platforms/registry.ts";

describe("harness-scope", () => {
  it("maps disk-captured sources to their origin harness", () => {
    expect(originHarnessFromSourcePath("~/.claude/CLAUDE.md")).toBe("claude-code");
    expect(originHarnessFromSourcePath("~/.cursor/mcp.json")).toBe("cursor");
    expect(originHarnessFromSourcePath("~/.codex/config.toml")).toBe("codex");
    expect(originHarnessesFromSourcePath("~/.copilot/mcp-config.json")).toEqual(
      expect.arrayContaining(["copilot-cli", "github-copilot"]),
    );
    expect(originHarnessFromSourcePath("~/.cursor/skills/cursor-only-skill/SKILL.md")).toBe(
      "cursor",
    );
    expect(diskCaptureHarnessScope({ source: "~/.claude/settings.json", origin_ref: "" }).kind)
      .toBe("subset");
  });

  it("treats missing and empty as All", () => {
    expect(parseHarnessScope(undefined).kind).toBe("all");
    expect(parseHarnessScope("all").kind).toBe("all");
    expect(serializeHarnessScope(parseHarnessScope(["claude-code"]))).toBe(
      JSON.stringify(["claude-code"]),
    );
  });

  it("normalizes a full registered list to All", () => {
    const scope = parseHarnessScope(["cursor", "claude-code"]);
    expect(normalizeScopeToRegistered(scope, ["claude-code", "cursor"]).kind).toBe("all");
  });

  it("groups harnesses that share a native folder per resource type", () => {
    const platforms = getAllPlatforms().map((platform) => platform.id);
    const globalSkills = linkedHarnessGroups(platforms, "skill", "global")
      .filter((group) => group.linked)
      .map((group) => ({
        path: group.emitPath,
        harnesses: [...group.harnessIds].sort(),
      }));
    const projectSkills = linkedHarnessGroups(platforms, "skill", "project")
      .filter((group) => group.linked)
      .map((group) => ({
        path: group.emitPath,
        harnesses: [...group.harnessIds].sort(),
      }));
    const projectInstructions = linkedHarnessGroups(platforms, "instruction", "project")
      .filter((group) => group.linked)
      .map((group) => ({
        path: group.emitPath,
        harnesses: [...group.harnessIds].sort(),
      }));

    expect(globalSkills.some((group) => group.path === "~/.agents/skills")).toBe(true);
    const agentsGlobal = globalSkills.find((group) => group.path === "~/.agents/skills");
    expect(agentsGlobal?.harnesses).toEqual(expect.arrayContaining(["codex", "cline", "goose"]));
    expect(agentsGlobal?.harnesses).not.toContain("cursor");
    expect(agentsGlobal?.harnesses).not.toContain("claude-code");

    const agentsProject = projectSkills.find((group) => group.path === ".agents/skills");
    expect(agentsProject).toBeDefined();
    expect(agentsProject?.harnesses).toEqual(expect.arrayContaining(["codex", "cursor"]));
    expect(agentsProject?.harnesses).not.toContain("claude-code");

    const agentsMd = projectInstructions.find((group) => group.path === "AGENTS.md");
    expect(agentsMd).toBeDefined();
    expect(agentsMd?.harnesses).toEqual(expect.arrayContaining(["codex", "cursor"]));
    expect(agentsMd?.harnesses).not.toContain("claude-code");
  });
});
