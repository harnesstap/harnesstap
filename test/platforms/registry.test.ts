import { describe, expect, it } from "bun:test";

describe("platform registry", () => {
  it("returns known platforms and their capabilities", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");

    const claude = registry.getPlatform("claude-code");
    const cursor = registry.getPlatform("cursor");
    const codex = registry.getPlatform("codex");
    const warp = registry.getPlatform("warp");

    expect(claude?.supports.has("commands")).toBe(true);
    expect(claude?.globalPaths.mcp).toBe("~/.claude.json");
    expect(cursor?.projectPaths.rules).toBe(".cursor/rules/");
    expect(cursor?.globalPaths.plugins).toBe("~/.cursor/plugins/");
    expect(cursor?.relatedLocations).toEqual([
      { path: "~/.claude/plugins/", surfaces: ["plugins"] },
      { path: "~/.claude/skills/", surfaces: ["skills"] },
    ]);
    expect(codex?.projectPaths.agents).toBe(".codex/agents/");
    expect(codex?.supports.has("hooks")).toBe(true);
    expect(warp?.projectPaths.instructions).toBe("AGENTS.md");
    expect(warp?.projectPaths.skills).toBe(".agents/skills/");
    expect(warp?.detectionPaths?.global).toEqual(["~/.warp"]);
    expect(registry.getPlatformIds()).toEqual(
      expect.arrayContaining(["claude-code", "codex", "cursor", "warp"]),
    );
    expect(registry.getAllPlatforms().length).toBeGreaterThan(10);
  });

  it("returns undefined for unknown platform", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");
    expect(registry.getPlatform("unknown-platform")).toBeUndefined();
  });

  it("returns an independent copy of platforms", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");
    const platforms = registry.getAllPlatforms();
    const ids = platforms.map((p) => p.id);

    // Mutating the returned array should not affect subsequent calls
    platforms.length = 0;

    const nextPlatforms = registry.getAllPlatforms();
    expect(nextPlatforms.length).toBeGreaterThan(0);
    expect(nextPlatforms.map((p) => p.id)).toEqual(ids);
  });

  it("includes opencode and copilot platforms", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");

    const opencode = registry.getPlatform("opencode");
    expect(opencode).toBeDefined();
    expect(opencode?.projectPaths.instructions).toBe("AGENTS.md");
    expect(opencode?.projectPaths.mcp).toBe("opencode.json");
    expect(opencode?.projectPaths.skills).toBe(".opencode/skills/");
    expect(opencode?.projectPaths.pathAlternates?.skills).toEqual([
      ".agents/skills/",
    ]);
    expect(opencode?.relatedLocations).toEqual([
      { path: "~/.agents/skills/", surfaces: ["skills"] },
      { path: "~/.claude/skills/", surfaces: ["skills"] },
      { path: "~/.agents/AGENTS.md", surfaces: ["instructions"] },
    ]);

    const githubCopilot = registry.getPlatform("github-copilot");
    expect(githubCopilot).toBeDefined();
    expect(githubCopilot?.projectPaths.instructions).toBe(".github/copilot-instructions.md");

    const copilotCli = registry.getPlatform("copilot-cli");
    expect(copilotCli).toBeDefined();
    expect(copilotCli?.projectPaths.instructions).toBe("AGENTS.md");
    expect(copilotCli?.projectPaths.mcp).toBe(".mcp.json");
    expect(copilotCli?.globalPaths.plugins).toBe("~/.copilot/installed-plugins/");
    expect(copilotCli?.globalPaths.pathAlternates?.settings).toEqual([
      "~/.copilot/settings.json",
    ]);
  });

  it("includes kiro and pi harness entries", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");

    const kiro = registry.getPlatform("kiro");
    expect(kiro).toBeDefined();
    expect(kiro?.projectPaths.rules).toBe(".kiro/steering/");
    expect(kiro?.projectPaths.skills).toBe(".kiro/skills/");
    expect(kiro?.projectPaths.pathAlternates?.skills).toEqual([".agents/skills/"]);
    expect(kiro?.globalPaths.skills).toBe("~/.kiro/skills/");
    expect(kiro?.supports.has("rules")).toBe(true);
    expect(kiro?.projectPaths.mcp).toBe(".kiro/settings/mcp.json");
    expect(kiro?.projectPaths.hooks).toBe(".kiro/hooks/");

    const pi = registry.getPlatform("pi");
    expect(pi).toBeDefined();
    expect(pi?.projectPaths.instructions).toBe("AGENTS.md");
    expect(pi?.projectPaths.skills).toBe(".agents/skills/");
    expect(pi?.supports.has("rules")).toBe(false);
  });

  it("includes newly added top harnesses", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");

    const antigravity = registry.getPlatform("antigravity");
    expect(antigravity).toBeDefined();
    expect(antigravity?.projectPaths.rules).toBe(".agents/rules/");
    expect(antigravity?.projectPaths.commands).toBe(".agents/skills/");
    expect(antigravity?.projectPaths.pathAlternates?.commands).toEqual([".agents/workflows/"]);
    expect(antigravity?.globalPaths.commands).toBe("~/.gemini/skills/");
    expect(registry.getPlatform("roo")?.projectPaths.rules).toBe(".roo/rules/");
    expect(antigravity?.projectPaths.mcp).toBe(".agents/mcp_config.json");
    expect(antigravity?.globalPaths.instructions).toBe("~/.gemini/GEMINI.md");
    expect(antigravity?.supports.has("commands")).toBe(true);

    const amazonQ = registry.getPlatform("amazon-q");
    expect(amazonQ?.projectPaths.rules).toBe(".amazonq/rules/");
    expect(amazonQ?.projectPaths.mcp).toBe(".amazonq/mcp.json");
    expect(amazonQ?.projectPaths.instructions).toBe("AmazonQ.md");

    const aider = registry.getPlatform("aider");
    expect(aider?.projectPaths.instructions).toBe("CONVENTIONS.md");
    expect(aider?.projectPaths.settings).toBe(".aider.conf.yml");

    const zed = registry.getPlatform("zed");
    expect(zed?.globalPaths.instructions).toBe("~/.config/zed/AGENTS.md");
    expect(zed?.projectPaths.pathAlternates?.instructions).toContain(".rules");

    const devin = registry.getPlatform("devin");
    expect(devin?.projectPaths.settings).toBe(".devin/config.json");
    expect(devin?.globalPaths.instructions).toBe("~/.config/devin/AGENTS.md");

    const jules = registry.getPlatform("jules");
    expect(jules?.projectPaths.pathAlternates?.instructions).toContain("JULES.md");
    expect(jules?.detectionPaths?.global).toEqual(["~/.jules", "~/JULES.md"]);

    const cody = registry.getPlatform("cody");
    expect(cody?.projectPaths.settings).toBe("cody.json");
    expect(cody?.globalPaths.settings).toBe("~/.config/sourcegraph/cody.json");

    const grok = registry.getPlatform("grok-build");
    expect(grok?.projectPaths.skills).toBe(".grok/skills/");
    expect(grok?.projectPaths.pathAlternates?.skills).toEqual([
      ".agents/skills/",
    ]);
    expect(grok?.relatedLocations).toEqual([
      { path: "~/.claude/skills/", surfaces: ["skills"] },
    ]);
    expect(grok?.projectPaths.settings).toBe(".grok/config.toml");
    expect(grok?.projectPaths.agents).toBe(".grok/agents/");
    expect(grok?.projectPaths.hooks).toBe(".grok/hooks/");
    expect(grok?.supports.has("mcp")).toBe(true);
    expect(grok?.supports.has("permissions")).toBe(true);
    expect(grok?.supports.has("hooks")).toBe(true);
    expect(grok?.supports.has("agents")).toBe(true);
    expect(grok?.supports.has("commands")).toBe(true);
    expect(grok?.supports.has("model_config")).toBe(true);

    const dsh = registry.getPlatform("deepseek-harness");
    expect(dsh?.name).toBe("DeepSeek Harness");
    expect(dsh?.projectPaths.skills).toBe(".dsh/skills/");
    expect(dsh?.projectPaths.hooks).toBe(".dsh/hooks/");
    expect(dsh?.projectPaths.pathAlternates?.skills).toEqual([".agents/skills/"]);
    expect(dsh?.projectPaths.pathAlternates?.instructions).toBeUndefined();
    expect(dsh?.globalPaths.mcp).toBe("~/.dsh/cordis.patch.yml");
    expect(dsh?.globalPaths.settings).toBe("~/.dsh/settings.yaml");
    expect(dsh?.globalPaths.agents).toBe("~/.dsh/.agent-presets/");
    expect(dsh?.globalPaths.plugins).toBe("~/.dsh/profiles/web/");
    expect(dsh?.supports.has("mcp")).toBe(true);
    expect(dsh?.supports.has("hooks")).toBe(true);
    expect(dsh?.supports.has("agents")).toBe(true);
    expect(dsh?.supports.has("permissions")).toBe(true);
    expect(dsh?.supports.has("model_config")).toBe(true);
    expect(dsh?.supports.has("commands")).toBe(false);
    expect(dsh?.supports.has("rules")).toBe(false);

    const muse = registry.getPlatform("muse-code");
    expect(muse?.name).toBe("Muse Code");
    expect(muse?.projectPaths.instructions).toBe("AGENTS.md");
    expect(muse?.projectPaths.skills).toBe(".agents/skills/");
    expect(muse?.projectPaths.hooks).toBe(".muse/hooks.json");
    expect(muse?.projectPaths.mcp).toBeUndefined();
    expect(muse?.globalPaths.settings).toBe("~/.config/muse/settings.json");
    expect(muse?.globalPaths.mcp).toBe("~/.config/muse/settings.json");
    expect(muse?.globalPaths.skills).toBe("~/.config/muse/skills/");
    expect(muse?.globalPaths.pathAlternates?.settings).toEqual(["~/.config/muse/"]);
    expect(muse?.supports.has("mcp")).toBe(true);
    expect(muse?.supports.has("hooks")).toBe(true);
    expect(muse?.supports.has("skills")).toBe(true);
    expect(muse?.supports.has("instructions")).toBe(true);
    expect(muse?.supports.has("agents")).toBe(false);
    expect(muse?.supports.has("commands")).toBe(false);

    const minimax = registry.getPlatform("minimax-code");
    expect(minimax?.name).toBe("MiniMax Code");
    expect(minimax?.projectPaths.instructions).toBe("AGENTS.md");
    expect(minimax?.projectPaths.skills).toBe(".minimax/skills/");
    expect(minimax?.projectPaths.plugins).toBe(".minimax-plugin/");
    expect(minimax?.projectPaths.mcp).toBeUndefined();
    expect(minimax?.projectPaths.pathAlternates?.skills).toEqual([".agents/skills/"]);
    expect(minimax?.globalPaths.settings).toBe("~/.minimax/config.yaml");
    expect(minimax?.globalPaths.mcp).toBe("~/.minimax/mcp.json");
    expect(minimax?.globalPaths.skills).toBe("~/.minimax/skills/");
    expect(minimax?.globalPaths.plugins).toBe("~/.minimax/plugins/");
    expect(minimax?.globalPaths.pathAlternates?.settings).toEqual([
      "~/.minimax/",
      "~/.mavis/",
    ]);
    expect(minimax?.supports.has("mcp")).toBe(true);
    expect(minimax?.supports.has("skills")).toBe(true);
    expect(minimax?.supports.has("instructions")).toBe(true);
    expect(minimax?.supports.has("hooks")).toBe(false);
    expect(minimax?.supports.has("agents")).toBe(false);

    const hermes = registry.getPlatform("hermes-agent");
    expect(hermes?.name).toBe("Hermes Agent");
    expect(hermes?.projectPaths.instructions).toBe("AGENTS.md");
    expect(hermes?.projectPaths.skills).toBe(".hermes/skills/");
    expect(hermes?.projectPaths.mcp).toBeUndefined();
    expect(hermes?.projectPaths.pathAlternates?.instructions).toEqual([
      ".hermes.md",
      "HERMES.md",
      "AGENTS.override.md",
    ]);
    expect(hermes?.projectPaths.pathAlternates?.skills).toEqual([".agents/skills/"]);
    expect(hermes?.globalPaths.settings).toBe("~/.hermes/config.yaml");
    expect(hermes?.globalPaths.mcp).toBe("~/.hermes/config.yaml");
    expect(hermes?.globalPaths.skills).toBe("~/.hermes/skills/");
    expect(hermes?.globalPaths.plugins).toBe("~/.hermes/plugins/");
    expect(hermes?.globalPaths.pathAlternates?.settings).toEqual([
      "~/.hermes/",
      "~/AppData/Local/hermes/",
    ]);
    expect(hermes?.detectionPaths?.project).toEqual([".hermes/", ".hermes.md", "HERMES.md"]);
    expect(hermes?.detectionPaths?.global).toEqual([
      "~/.hermes",
      "~/.hermes/config.yaml",
      "~/.hermes/skills/",
      "~/AppData/Local/hermes",
    ]);
    expect(hermes?.supports.has("mcp")).toBe(true);
    expect(hermes?.supports.has("skills")).toBe(true);
    expect(hermes?.supports.has("instructions")).toBe(true);
    expect(hermes?.supports.has("hooks")).toBe(false);
    expect(hermes?.supports.has("rules")).toBe(false);
    expect(hermes?.supports.has("agents")).toBe(false);
    expect(hermes?.supports.has("commands")).toBe(false);

    expect(registry.getAllPlatforms().length).toBe(45);
  });

  it("detectPlatforms returns empty array (stub)", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");
    expect(registry.detectPlatforms("/some/path")).toEqual([]);
  });

  it("enables host plugin runtime modules only on Claude Code", async () => {
    const registry = await import("../../apps/desktop/src/shared/platforms/registry.ts");
    expect(registry.getPlatform("claude-code")?.hostPluginRuntimeModules).toBe(true);
    expect(registry.getPlatform("cursor")?.hostPluginRuntimeModules).toBeUndefined();
    expect(registry.getPlatform("codex")?.hostPluginRuntimeModules).toBeUndefined();
  });
});
