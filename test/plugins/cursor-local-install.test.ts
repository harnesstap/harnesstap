import { describe, expect, it } from "bun:test";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { installCursorLocalPlugin } from "../../src/plugins/cursor-local-install.ts";
import { cursorLocalPluginSidecarContent } from "../../src/plugins/cursor-local-plugin.ts";
import { createInitializedTestContext } from "../helpers/db.ts";
import { writeTextFile } from "../helpers/fs.ts";

const ref = "demo@demo-market";

function writeClaudeTree(home: string): void {
  const root = ".claude/plugins/cache/demo-market/demo/1.0.0";
  writeTextFile(
    join(home, root, ".claude-plugin/plugin.json"),
    JSON.stringify({ name: "demo", version: "1.0.0", description: "HarnessTap copy" }),
  );
  writeTextFile(join(home, root, "skills/hello/SKILL.md"), "---\nname: hello\n---\nHello.\n");
  writeTextFile(
    join(home, ".claude/plugins/installed_plugins.json"),
    JSON.stringify({
      version: 2,
      plugins: { [ref]: [{ scope: "user", installPath: join(home, root), version: "1.0.0" }] },
    }),
  );
}

async function withHome(run: (home: string) => void): Promise<void> {
  const ctx = await createInitializedTestContext("cursor-local-install-");
  try {
    writeClaudeTree(ctx.homeDir);
    run(ctx.homeDir);
  } finally {
    await ctx.cleanup();
  }
}

function install(home: string) {
  return installCursorLocalPlugin(
    { projectRoot: home, homeRoot: home, harnesstapDir: join(home, ".harnesstap") },
    { ref },
  );
}

describe("installCursorLocalPlugin", () => {
  it("copies the tree into a new local folder with its sidecar", async () => {
    await withHome((home) => {
      expect(install(home).status).toBe("installed");
      expect(readFileSync(join(home, ".cursor/plugins/local/demo/skills/hello/SKILL.md"), "utf8"))
        .toContain("Hello.");
      expect(readFileSync(join(home, ".cursor/plugins/local/demo/.harnesstap-plugin.json"), "utf8"))
        .toBe(cursorLocalPluginSidecarContent(ref));
    });
  });

  it("leaves a local folder the user made alone", async () => {
    await withHome((home) => {
      const mine = join(home, ".cursor/plugins/local/demo");
      const manifest = JSON.stringify({ name: "demo", description: "mine" });
      writeTextFile(join(mine, ".cursor-plugin/plugin.json"), manifest);
      writeTextFile(join(mine, "skills/hello/SKILL.md"), "my own skill\n");

      const result = install(home);

      expect(result.status).toBe("failed");
      expect(result.message).toBe(
        "~/.cursor/plugins/local/demo already holds a plugin HarnessTap did not install. Left it in place.",
      );
      expect(readFileSync(join(mine, ".cursor-plugin/plugin.json"), "utf8")).toBe(manifest);
      expect(readFileSync(join(mine, "skills/hello/SKILL.md"), "utf8")).toBe("my own skill\n");
      expect(existsSync(join(mine, ".harnesstap-plugin.json"))).toBe(false);
      expect(existsSync(join(mine, ".claude-plugin"))).toBe(false);
    });
  });

  it("leaves a local folder another plugin's install made alone", async () => {
    await withHome((home) => {
      const other = join(home, ".cursor/plugins/local/demo");
      writeTextFile(join(other, ".harnesstap-plugin.json"), cursorLocalPluginSidecarContent("demo@other"));
      writeTextFile(join(other, "skills/hello/SKILL.md"), "other\n");

      expect(install(home).status).toBe("failed");
      expect(readFileSync(join(other, "skills/hello/SKILL.md"), "utf8")).toBe("other\n");
      expect(readFileSync(join(other, ".harnesstap-plugin.json"), "utf8"))
        .toBe(cursorLocalPluginSidecarContent("demo@other"));
    });
  });

  it("updates the folder its own earlier install made", async () => {
    await withHome((home) => {
      expect(install(home).status).toBe("installed");
      writeTextFile(
        join(home, ".claude/plugins/cache/demo-market/demo/1.0.0/skills/hello/SKILL.md"),
        "---\nname: hello\n---\nHello again.\n",
      );
      expect(install(home).status).toBe("installed");
      expect(readFileSync(join(home, ".cursor/plugins/local/demo/skills/hello/SKILL.md"), "utf8"))
        .toContain("Hello again.");
    });
  });
});
