import { describe, expect, it } from "bun:test";
import { existsSync, lstatSync, readFileSync, utimesSync } from "node:fs";
import { join } from "node:path";
import { createInitializedTestContext } from "../helpers/db.ts";
import { writeTextFile } from "../helpers/fs.ts";

describe("syncConfiguredHarnesses", () => {
  it("unions MCP and skills across registered harnesses with last-write", async () => {
    const context = await createInitializedTestContext("harness-union-sync");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "cursor"],
      });

      writeTextFile(
        join(context.projectDir, ".claude/skills/alpha/SKILL.md"),
        "---\nname: alpha\n---\nclaude alpha\n",
      );
      writeTextFile(
        join(context.projectDir, ".agents/skills/alpha/SKILL.md"),
        "---\nname: alpha\n---\ncursor alpha\n",
      );
      writeTextFile(
        join(context.projectDir, ".cursor/mcp.json"),
        JSON.stringify({
          mcpServers: {
            github: { command: "npx", args: ["-y", "@modelcontextprotocol/server-github"] },
          },
        }, null, 2),
      );

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      const result = await syncConfiguredHarnesses({
        scope: "project",
        projectRoot: context.projectDir,
      });

      expect(result.platforms_synced.sort()).toEqual(["claude-code", "cursor"]);
      expect(result.conflicts.some((conflict) => conflict.identity === "skill:alpha:")).toBe(
        true,
      );

      const claudeSkill = readFileSync(
        join(context.projectDir, ".claude/skills/alpha/SKILL.md"),
        "utf8",
      );
      // The user's own Claude skill is not HarnessTap's to overwrite: kept, with a warning.
      expect(claudeSkill).toBe("---\nname: alpha\n---\nclaude alpha\n");
      expect(result.surface_warnings).toContainEqual({
        harness: "claude-code",
        path: ".claude/skills/alpha/SKILL.md",
        category: "unowned-file",
        message: ".claude/skills/alpha/SKILL.md is already there and HarnessTap did not write it. Left it as it is.",
        alias_harnesses: [],
      });
      expect(result.conflict_policy).toBe("last-write");

      const cursorMcp = readFileSync(join(context.projectDir, ".cursor/mcp.json"), "utf8");
      expect(cursorMcp).toContain("github");
      expect(existsSync(join(context.projectDir, ".mcp.json"))).toBe(true);
      const claudeMcp = readFileSync(join(context.projectDir, ".mcp.json"), "utf8");
      expect(claudeMcp).toContain("github");
    } finally {
      await context.cleanup();
    }
  });

  it("updates on a later sync the files it wrote, and only those", async () => {
    const context = await createInitializedTestContext("harness-union-sync-owned");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "cursor"] });
      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      writeTextFile(
        join(context.projectDir, ".agents/skills/alpha/SKILL.md"),
        "---\nname: alpha\n---\nfirst\n",
      );
      await syncConfiguredHarnesses({ scope: "project", projectRoot: context.projectDir });
      const claudePath = join(context.projectDir, ".claude/skills/alpha/SKILL.md");
      expect(readFileSync(claudePath, "utf8")).toContain("first");
      const { classifyManagedPathOwnership } = await import("../../src/services/safe-file-removal.ts");
      expect(classifyManagedPathOwnership(context.projectDir, ".claude/skills/alpha/SKILL.md")).toBe("owned");

      writeTextFile(
        join(context.projectDir, ".agents/skills/alpha/SKILL.md"),
        "---\nname: alpha\n---\nsecond\n",
      );
      const again = await syncConfiguredHarnesses({ scope: "project", projectRoot: context.projectDir });
      expect(readFileSync(claudePath, "utf8")).toContain("second");
      expect(again.surface_warnings.filter((w) => w.category === "unowned-file")).toEqual([]);
    } finally {
      await context.cleanup();
    }
  });

  it("keeps a synced file the user changed afterwards, with a warning", async () => {
    const context = await createInitializedTestContext("harness-union-sync-changed");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "cursor"] });
      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      const agentsPath = join(context.projectDir, ".agents/skills/alpha/SKILL.md");
      const claudePath = join(context.projectDir, ".claude/skills/alpha/SKILL.md");
      writeTextFile(agentsPath, "---\nname: alpha\n---\nfirst\n");
      await syncConfiguredHarnesses({ scope: "project", projectRoot: context.projectDir });
      expect(readFileSync(claudePath, "utf8")).toContain("first");

      // The user edits the synced copy, then the source changes later.
      writeTextFile(claudePath, "---\nname: alpha\n---\nmine\n");
      const past = new Date(Date.now() - 60_000);
      utimesSync(claudePath, past, past);
      writeTextFile(agentsPath, "---\nname: alpha\n---\nsecond\n");

      const again = await syncConfiguredHarnesses({ scope: "project", projectRoot: context.projectDir });
      expect(readFileSync(claudePath, "utf8")).toBe("---\nname: alpha\n---\nmine\n");
      expect(again.surface_warnings).toContainEqual({
        harness: "claude-code",
        path: ".claude/skills/alpha/SKILL.md",
        category: "unowned-file",
        message: ".claude/skills/alpha/SKILL.md changed after HarnessTap wrote it. Left it as it is.",
        alias_harnesses: [],
      });
    } finally {
      await context.cleanup();
    }
  });

  it("does not warn about, or take over, a user file that already holds the synced bytes", async () => {
    const context = await createInitializedTestContext("harness-union-sync-same");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "cursor"] });
      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      const skill = "---\nname: alpha\n---\nsame\n";
      writeTextFile(join(context.projectDir, ".agents/skills/alpha/SKILL.md"), skill);
      writeTextFile(join(context.projectDir, ".claude/skills/alpha/SKILL.md"), skill);

      const result = await syncConfiguredHarnesses({ scope: "project", projectRoot: context.projectDir });
      expect(result.surface_warnings.filter((w) => w.category === "unowned-file")).toEqual([]);
      expect(readFileSync(join(context.projectDir, ".claude/skills/alpha/SKILL.md"), "utf8")).toBe(skill);
      const { classifyManagedPathOwnership } = await import("../../src/services/safe-file-removal.ts");
      expect(classifyManagedPathOwnership(context.projectDir, ".claude/skills/alpha/SKILL.md")).toBe("unowned");
    } finally {
      await context.cleanup();
    }
  });

  it("removes a synced file only as apply would: hash-checked, backed up, user files and their folder kept", async () => {
    const context = await createInitializedTestContext("harness-union-sync-removal");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "cursor"] });
      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      writeTextFile(join(context.projectDir, ".agents/skills/alpha/SKILL.md"), "---\nname: alpha\n---\nsynced\n");
      await syncConfiguredHarnesses({ scope: "project", projectRoot: context.projectDir });
      const notesPath = join(context.projectDir, ".claude/skills/alpha/notes.md");
      writeTextFile(notesPath, "my notes\n");

      const { executeSafeFileRemovals } = await import("../../src/services/safe-file-removal.ts");
      const removal = executeSafeFileRemovals(context.projectDir, [
        ".claude/skills/alpha/SKILL.md",
        ".claude/skills/alpha/notes.md",
      ]);
      expect(removal.removed).toEqual([".claude/skills/alpha/SKILL.md"]);
      expect(removal.skipped.map((entry) => [entry.path, entry.reason])).toEqual([
        [".claude/skills/alpha/notes.md", "unmanaged"],
      ]);
      expect(existsSync(join(context.projectDir, ".claude/skills/alpha/SKILL.md"))).toBe(false);
      expect(readFileSync(join(removal.backupDir, ".claude/skills/alpha/SKILL.md"), "utf8")).toContain("synced");
      expect(readFileSync(notesPath, "utf8")).toBe("my notes\n");
    } finally {
      await context.cleanup();
    }
  });

  it("prefers .agents/skills and does not dual-write Grok native for the same skill", async () => {
    const context = await createInitializedTestContext("harness-union-agents");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["cursor", "grok-build"],
      });

      writeTextFile(
        join(context.projectDir, ".grok/skills/shared/SKILL.md"),
        "---\nname: shared\n---\ngrok body\n",
      );
      const agentsSkill = join(context.projectDir, ".agents/skills/shared/SKILL.md");
      writeTextFile(
        agentsSkill,
        "---\nname: shared\n---\nshared body\n",
      );
      const newer = Date.now() / 1000 + 60;
      utimesSync(agentsSkill, newer, newer);

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      const result = await syncConfiguredHarnesses({
        scope: "project",
        projectRoot: context.projectDir,
      });

      expect(result.files).toContain(".agents/skills/shared/SKILL.md");
      expect(result.files.some((path) => path.startsWith(".grok/skills/shared/"))).toBe(
        false,
      );
      const agents = readFileSync(
        join(context.projectDir, ".agents/skills/shared/SKILL.md"),
        "utf8",
      );
      expect(agents).toContain("shared body");
    } finally {
      await context.cleanup();
    }
  });

  it("copies host plugin install trees between Claude and Cursor on global sync", async () => {
    const context = await createInitializedTestContext("harness-union-plugins");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "cursor"],
      });

      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/.claude-plugin/plugin.json",
        ),
        JSON.stringify({ name: "demo", version: "1.0.0" }),
      );
      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/skills/hello/SKILL.md",
        ),
        "---\nname: hello\n---\nClaude plugin skill\n",
      );
      writeTextFile(
        join(context.homeDir, ".claude/plugins/installed_plugins.json"),
        JSON.stringify({
          version: 2,
          plugins: {
            "demo@demo-market": [
              {
                scope: "user",
                installPath: "cache/demo-market/demo/1.0.0",
                version: "1.0.0",
              },
            ],
          },
        }),
      );

      writeTextFile(
        join(
          context.homeDir,
          ".cursor/plugins/cache/cursor-public/extra/aaaa/.cursor-plugin/plugin.json",
        ),
        JSON.stringify({ name: "extra", version: "9.0.0" }),
      );
      writeTextFile(
        join(
          context.homeDir,
          ".cursor/plugins/cache/cursor-public/extra/aaaa/skills/extra/SKILL.md",
        ),
        "---\nname: extra\n---\nCursor plugin skill\n",
      );
      writeTextFile(
        join(context.homeDir, ".cursor/plugins/installed.json"),
        JSON.stringify({ plugins: ["extra@cursor-public"] }),
      );

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      const result = await syncConfiguredHarnesses({
        scope: "global",
        homeRoot: context.homeDir,
      });

      expect(result.platforms_synced.sort()).toEqual(["claude-code", "cursor"]);

      const cursorCopy = join(
        context.homeDir,
        ".cursor/plugins/local/demo/skills/hello/SKILL.md",
      );
      expect(existsSync(cursorCopy)).toBe(true);
      expect(readFileSync(cursorCopy, "utf8")).toContain("Claude plugin skill");

      const claudeCopy = join(
        context.homeDir,
        ".claude/plugins/cache/cursor-public/extra/9.0.0/skills/extra/SKILL.md",
      );
      expect(existsSync(claudeCopy)).toBe(true);
      expect(readFileSync(claudeCopy, "utf8")).toContain("Cursor plugin skill");

      const installed = JSON.parse(
        readFileSync(
          join(context.homeDir, ".claude/plugins/installed_plugins.json"),
          "utf8",
        ),
      ) as { plugins: Record<string, unknown> };
      expect(installed.plugins["demo@demo-market"]).toBeDefined();
      expect(installed.plugins["extra@cursor-public"]).toBeDefined();
    } finally {
      await context.cleanup();
    }
  });

  it("does not promote Claude local-scope MCP into project .mcp.json on harness sync", async () => {
    const context = await createInitializedTestContext("harness-union-local-mcp");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "cursor"],
      });

      writeTextFile(
        join(context.homeDir, ".claude.json"),
        JSON.stringify(
          {
            mcpServers: { docs: { command: "user-mcp" } },
            projects: {
              [context.projectDir]: {
                mcpServers: {
                  localOnly: { command: "npx", args: ["local-mcp"] },
                },
              },
            },
          },
          null,
          2,
        ),
      );
      writeTextFile(
        join(context.projectDir, ".cursor/mcp.json"),
        JSON.stringify({
          mcpServers: {
            github: { command: "npx", args: ["-y", "github-mcp"] },
          },
        }, null, 2),
      );

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      await syncConfiguredHarnesses({
        scope: "project",
        projectRoot: context.projectDir,
      });

      const claudeMcp = JSON.parse(
        readFileSync(join(context.projectDir, ".mcp.json"), "utf8"),
      ) as { mcpServers: Record<string, unknown> };
      expect(claudeMcp.mcpServers.github).toBeDefined();
      expect(claudeMcp.mcpServers.localOnly).toBeUndefined();
      expect(claudeMcp.mcpServers.docs).toBeUndefined();

      const userJson = JSON.parse(
        readFileSync(join(context.homeDir, ".claude.json"), "utf8"),
      ) as {
        mcpServers: Record<string, unknown>;
        projects: Record<string, { mcpServers?: Record<string, unknown> }>;
      };
      expect(userJson.mcpServers.docs).toBeDefined();
      expect(userJson.mcpServers.localOnly).toBeUndefined();
      expect(userJson.projects[context.projectDir]?.mcpServers?.localOnly).toBeDefined();
    } finally {
      await context.cleanup();
    }
  });

  it("extracts Cursor/Claude plugin skills into .agents for OpenCode", async () => {
    const context = await createInitializedTestContext("harness-union-plugin-agents");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "opencode"],
      });

      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/.claude-plugin/plugin.json",
        ),
        JSON.stringify({ name: "demo", version: "1.0.0" }),
      );
      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/skills/hello/SKILL.md",
        ),
        "---\nname: hello\ndescription: Plugin hello\n---\nHello from a Claude plugin.\n",
      );
      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/agents/reviewer.md",
        ),
        "---\nname: reviewer\n---\nReview carefully.\n",
      );
      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/commands/ping.md",
        ),
        "Ping the plugin.\n",
      );
      writeTextFile(
        join(context.homeDir, ".claude/plugins/installed_plugins.json"),
        JSON.stringify({
          version: 2,
          plugins: {
            "demo@demo-market": [
              {
                scope: "user",
                installPath: "cache/demo-market/demo/1.0.0",
                version: "1.0.0",
              },
            ],
          },
        }),
      );

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      const result = await syncConfiguredHarnesses({
        scope: "global",
        homeRoot: context.homeDir,
        pluginResourceMode: "symlink",
      });

      expect(result.plugin_resource_mode).toBe("symlink");
      expect(result.files).toContain(".agents/skills/hello/SKILL.md");

      const hubSkill = join(context.homeDir, ".agents/skills/hello");
      expect(existsSync(join(hubSkill, "SKILL.md"))).toBe(true);
      expect(lstatSync(hubSkill).isSymbolicLink()).toBe(true);
      expect(readFileSync(join(hubSkill, "SKILL.md"), "utf8")).toContain(
        "Hello from a Claude plugin.",
      );
      expect(existsSync(join(context.homeDir, ".claude/skills/hello/SKILL.md"))).toBe(
        false,
      );

      const agentPath = join(
        context.homeDir,
        ".config/opencode/agents/reviewer.md",
      );
      expect(existsSync(agentPath)).toBe(true);
      expect(readFileSync(agentPath, "utf8")).toContain("Review carefully.");

      const commandPath = join(
        context.homeDir,
        ".config/opencode/commands/ping.md",
      );
      expect(existsSync(commandPath)).toBe(true);
      expect(readFileSync(commandPath, "utf8")).toContain("Ping the plugin.");

      // The hub entry leads into the plugin's cache: nothing is written there.
      expect(existsSync(join(hubSkill, ".harnesstap"))).toBe(false);
      expect(
        existsSync(
          join(context.homeDir, ".claude/plugins/cache/demo-market/demo/1.0.0/skills/hello/.harnesstap"),
        ),
      ).toBe(false);

      const { scanHomeDefaults } = await import("../../src/services/scanner.ts");
      const scanned = await scanHomeDefaults(undefined, context.homeDir);
      const opencode = scanned.find((entry) => entry.platformId === "opencode");
      expect(
        opencode?.resources.some(
          (resource) => resource.type === "skill" && resource.name === "hello",
        ),
      ).toBe(false);
      expect(
        opencode?.resources.some(
          (resource) => resource.type === "agent" && resource.name === "reviewer",
        ),
      ).toBe(false);
      expect(
        opencode?.resources.some(
          (resource) => resource.type === "command" && resource.name === "ping",
        ),
      ).toBe(false);

      const { listResources } = await import("../../src/models/resource.ts");
      expect(
        listResources().some(
          (resource) => resource.type === "skill" && resource.name === "hello",
        ),
      ).toBe(false);

      const { getHarnessInventory } = await import(
        "../../src/services/harness-inventory.ts"
      );
      const inventory = getHarnessInventory(context.homeDir);
      const namesOfType = (harnessId: string, type: string): string[] =>
        inventory.harnesses
          .find((entry) => entry.id === harnessId)
          ?.locations.flatMap((location) =>
            location.resources
              .filter((resource) => resource.type === type)
              .map((resource) => resource.name),
          )
          .sort() ?? [];

      expect(namesOfType("claude-code", "plugin")).toContain("demo");
      expect(namesOfType("claude-code", "skill")).not.toContain("hello");
      expect(namesOfType("opencode", "skill")).not.toContain("hello");
    } finally {
      await context.cleanup();
    }
  });

  it("copies plugin skills into .agents when pluginResources is copy", async () => {
    const context = await createInitializedTestContext("harness-union-plugin-copy");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "opencode"],
      });

      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/.claude-plugin/plugin.json",
        ),
        JSON.stringify({ name: "demo", version: "1.0.0" }),
      );
      writeTextFile(
        join(
          context.homeDir,
          ".claude/plugins/cache/demo-market/demo/1.0.0/skills/hello/SKILL.md",
        ),
        "---\nname: hello\n---\nCopied plugin skill.\n",
      );
      writeTextFile(
        join(context.homeDir, ".claude/plugins/installed_plugins.json"),
        JSON.stringify({
          version: 2,
          plugins: {
            "demo@demo-market": [
              {
                scope: "user",
                installPath: "cache/demo-market/demo/1.0.0",
                version: "1.0.0",
              },
            ],
          },
        }),
      );

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      await syncConfiguredHarnesses({
        scope: "global",
        homeRoot: context.homeDir,
        pluginResourceMode: "copy",
      });

      const hubSkill = join(context.homeDir, ".agents/skills/hello");
      expect(lstatSync(hubSkill).isSymbolicLink()).toBe(false);
      expect(lstatSync(hubSkill).isDirectory()).toBe(true);
      expect(readFileSync(join(hubSkill, "SKILL.md"), "utf8")).toContain(
        "Copied plugin skill.",
      );
      // A copied folder is HarnessTap's own: it holds a marker with the folder's hash.
      const marker = JSON.parse(readFileSync(join(hubSkill, ".harnesstap"), "utf8")) as {
        entries: Array<{ origin_ref: string; name: string; content_hash?: string }>;
      };
      expect(marker.entries[0]?.origin_ref).toBe("demo@demo-market");
      expect(marker.entries[0]?.content_hash).toMatch(/^[0-9a-f]{64}$/);
    } finally {
      await context.cleanup();
    }
  });

  it("makes CLAUDE.md a symlink to AGENTS.md when instruction content matches", async () => {
    const context = await createInitializedTestContext("harness-union-instruction-link");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "opencode"],
      });

      writeTextFile(
        join(context.projectDir, "AGENTS.md"),
        "Use the shared instruction file.\n",
      );

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      await syncConfiguredHarnesses({
        scope: "project",
        projectRoot: context.projectDir,
        pluginResourceMode: "symlink",
      });

      const agents = join(context.projectDir, "AGENTS.md");
      const claude = join(context.projectDir, "CLAUDE.md");
      expect(existsSync(agents)).toBe(true);
      expect(lstatSync(agents).isSymbolicLink()).toBe(false);
      expect(lstatSync(claude).isSymbolicLink()).toBe(true);
      expect(readFileSync(claude, "utf8")).toContain("Use the shared instruction file.");
      expect(readFileSync(agents, "utf8")).toContain("Use the shared instruction file.");
    } finally {
      await context.cleanup();
    }
  });

  it("dry-run succeeds for official Claude cache plugins without plugin.json", async () => {
    const context = await createInitializedTestContext("harness-union-gopls-lsp");
    try {
      const { setHarnessPreference } = await import("../../src/models/harness.ts");
      setHarnessPreference({ registered_harnesses: ["claude-code", "opencode"],
      });

      const installRoot =
        ".claude/plugins/cache/claude-plugins-official/gopls-lsp/1.0.0";
      writeTextFile(
        join(context.homeDir, installRoot, "LICENSE"),
        "Apache-2.0\n",
      );
      writeTextFile(
        join(context.homeDir, installRoot, "README.md"),
        "# gopls-lsp\n",
      );
      writeTextFile(
        join(context.homeDir, ".claude/plugins/installed_plugins.json"),
        JSON.stringify({
          version: 2,
          plugins: {
            "gopls-lsp@claude-plugins-official": [
              {
                scope: "user",
                installPath: "cache/claude-plugins-official/gopls-lsp/1.0.0",
                version: "1.0.0",
              },
            ],
          },
        }),
      );

      const { syncConfiguredHarnesses } = await import(
        "../../src/services/harness-union-sync.ts"
      );
      const result = await syncConfiguredHarnesses({
        scope: "global",
        homeRoot: context.homeDir,
        dryRun: true,
      });

      expect(result.platforms_synced.sort()).toEqual(["claude-code", "opencode"]);
      expect(result.harness_changes.every((row) => row.changes >= 0)).toBe(true);
    } finally {
      await context.cleanup();
    }
  });
});
