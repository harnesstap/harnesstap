import { join } from "node:path";
import { describe, expect, it } from "bun:test";
import { OpenCodeSerializer } from "../../src/platforms/opencode.ts";
import { cleanupDir, createTempDir, writeTextFile } from "../helpers/fs.ts";
import { makeResource } from "../helpers/resources.ts";

const live = {
  $schema: "https://opencode.ai/config.json",
  mcp: {
    local: { type: "local", command: ["node", "server.js"], environment: { TOKEN: "user" }, enabled: true },
    bare: { type: "local", command: "user-cmd", enabled: true },
    web: { type: "remote", url: "https://user.example.com", enabled: true },
  },
};

describe("OpenCode keeps live fields HarnessTap does not set", () => {
  it("keeps url, command and environment the resource leaves unset, and does not claim them", async () => {
    const dir = createTempDir("opencode-unset-");
    try {
      writeTextFile(join(dir, "opencode.json"), `${JSON.stringify(live, null, 2)}\n`);
      const files = await new OpenCodeSerializer().serialize(
        [
          // No env: the user's environment stays.
          makeResource({ type: "mcp_server", name: "local", metadata: { transport: "stdio", command: "node", args: ["server.js"] } }),
          // No command: the user's command stays.
          makeResource({ type: "mcp_server", name: "bare", metadata: { transport: "stdio" } }),
          // No url: the user's url stays.
          makeResource({ type: "mcp_server", name: "web", metadata: { transport: "http" } }),
        ],
        dir,
      );
      const config = files.find((f) => f.path === "opencode.json");
      if (!config) throw new Error("Expected opencode.json");
      expect(JSON.parse(config.content).mcp).toEqual({
        local: { type: "local", command: ["node", "server.js"], environment: { TOKEN: "user" }, enabled: true },
        bare: { type: "local", command: "user-cmd", enabled: true },
        web: { type: "remote", url: "https://user.example.com", enabled: true },
      });
      expect(config.managedKeys).toEqual({
        $schema: true,
        mcp: { local: ["type", "command", "enabled"], bare: ["type", "enabled"], web: ["type", "enabled"] },
      });
    } finally {
      cleanupDir(dir);
    }
  });

  it("still writes the fields the resource sets", async () => {
    const dir = createTempDir("opencode-unset-");
    try {
      writeTextFile(join(dir, "opencode.json"), `${JSON.stringify(live, null, 2)}\n`);
      const files = await new OpenCodeSerializer().serialize(
        [
          makeResource({ type: "mcp_server", name: "local", metadata: { transport: "stdio", command: "npx", env: { TOKEN: "managed" } } }),
          makeResource({ type: "mcp_server", name: "web", metadata: { transport: "http", url: "https://managed.example.com" } }),
        ],
        dir,
      );
      const config = files.find((f) => f.path === "opencode.json");
      if (!config) throw new Error("Expected opencode.json");
      const mcp = JSON.parse(config.content).mcp;
      expect(mcp.local).toEqual({ type: "local", command: "npx", environment: { TOKEN: "managed" }, enabled: true });
      expect(mcp.web).toEqual({ type: "remote", url: "https://managed.example.com", enabled: true });
    } finally {
      cleanupDir(dir);
    }
  });
});
