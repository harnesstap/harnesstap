import { join } from "node:path";
import { describe, expect, it } from "bun:test";
import { parse } from "smol-toml";
import { GrokBuildSerializer } from "../../src/platforms/grok-build.ts";
import type { SurfaceWarning } from "../../src/types.ts";
import { cleanupDir, createTempDir, writeTextFile } from "../helpers/fs.ts";
import { makeResource } from "../helpers/resources.ts";

const server = (name: string, command: string) =>
  makeResource({
    type: "mcp_server",
    name,
    metadata: { transport: "stdio", command },
  });

async function serializeOver(live: string, name: string) {
  const dir = createTempDir("grok-inline-servers");
  try {
    writeTextFile(join(dir, ".grok/config.toml"), live);
    const surfaceWarnings: SurfaceWarning[] = [];
    const files = await new GrokBuildSerializer().serialize([server(name, "new")], dir, {
      surfaceWarnings,
    });
    return {
      config: files.find((file) => file.path === ".grok/config.toml"),
      surfaceWarnings,
    };
  } finally {
    cleanupDir(dir);
  }
}

describe("Grok Build config.toml with servers the user wrote inline", () => {
  it("updates an inline server in place, keeping its other keys and the comments", async () => {
    const { config } = await serializeOver(
      '# mine\n[mcp_servers]\n"10" = { command = "old", cwd = "/srv" }\nkeep = { command = "k" }\n',
      "10",
    );
    expect(config).toBeDefined();
    const parsed = parse(config?.content ?? "") as {
      mcp_servers: Record<string, Record<string, unknown>>;
    };
    expect(parsed.mcp_servers["10"]).toEqual({ command: "new", cwd: "/srv" });
    expect(parsed.mcp_servers.keep).toEqual({ command: "k" });
    expect(config?.content).toContain("# mine");
    expect(config?.content).not.toContain("[mcp_servers.10]");
  });

  it("updates a server whose table header quotes its name", async () => {
    const { config, surfaceWarnings } = await serializeOver(
      '[mcp_servers."one"]\ncommand = "old"\nstartup_timeout_sec = 9\n',
      "one",
    );
    if (config) {
      const parsed = parse(config.content) as {
        mcp_servers: Record<string, Record<string, unknown>>;
      };
      expect(parsed.mcp_servers.one).toEqual({ command: "new", startup_timeout_sec: 9 });
    } else {
      expect(surfaceWarnings.map((w) => w.category)).toEqual(["uneditable-config"]);
    }
  });

  it("never writes a config.toml that does not parse back to the merged document", async () => {
    const lives = [
      'mcp_servers = { one = { command = "old" } }\n',
      "[mcp_servers]\none.command = \"old\"\n",
      '[mcp_servers]\n"10" = { command = "old" }\n',
    ];
    for (const live of lives) {
      const { config, surfaceWarnings } = await serializeOver(live, live.includes("10") ? "10" : "one");
      if (!config) {
        expect(surfaceWarnings.map((w) => w.category)).toEqual(["uneditable-config"]);
        expect(surfaceWarnings[0]?.message).not.toMatch(/\brun\b|`/);
        continue;
      }
      const parsed = parse(config.content) as {
        mcp_servers: Record<string, Record<string, unknown>>;
      };
      const name = live.includes("10") ? "10" : "one";
      expect(parsed.mcp_servers[name]?.command).toBe("new");
    }
  });
});
