import { join } from "node:path";
import { describe, expect, it } from "bun:test";
import { CopilotSerializer } from "../../src/platforms/copilot.ts";
import { GenericAgentsSerializer } from "../../src/platforms/generic-agents.ts";
import { MuseCodeSerializer } from "../../src/platforms/muse-code.ts";
import type { Resource } from "../../src/models/resource.ts";
import { cleanupDir, createTempDir, writeTextFile } from "../helpers/fs.ts";
import { makeResource } from "../helpers/resources.ts";

const docs = makeResource({
  type: "mcp_server",
  name: "docs",
  metadata: { transport: "stdio", command: "docs-mcp" },
});

const hook = makeResource({
  type: "hook",
  name: "SessionStart-1",
  content: "echo start",
  metadata: { event: "SessionStart", script: "echo start" },
});

const liveMcp = {
  theme: "dark",
  mcpServers: {
    mine: { command: "my-mcp", args: ["--x"] },
    docs: { command: "old-docs", args: ["--user"], env: { TOKEN: "user" }, alwaysAllow: ["read"] },
  },
};

async function serializeWith(
  serializer: { serialize: GenericAgentsSerializer["serialize"] },
  live: Record<string, string>,
  resources: Resource[],
  options: Parameters<GenericAgentsSerializer["serialize"]>[2] = {},
) {
  const dir = createTempDir("shared-merge-");
  try {
    for (const [path, content] of Object.entries(live)) writeTextFile(join(dir, path), content);
    return await serializer.serialize(resources, dir, options);
  } finally {
    cleanupDir(dir);
  }
}

function fileAt(files: Array<{ path: string; content: string; managedKeys?: unknown }>, path: string) {
  const file = files.find((f) => f.path === path);
  if (!file) throw new Error(`Expected ${path}`);
  return file;
}

describe("MCP files the user also edits are merged server by server", () => {
  for (const [id, path, target] of [
    ["roo", ".roo/mcp.json", "project"],
    ["continue", ".continue/mcp.json", "project"],
    ["amazon-q", ".aws/amazonq/mcp.json", "global"],
    ["cody", ".config/sourcegraph/cody.json", "global"],
    ["cline", ".cline/data/settings/cline_mcp_settings.json", "global"],
  ] as const) {
    it(`${id} keeps other keys, other servers and live fields HarnessTap does not set`, async () => {
      const files = await serializeWith(
        new GenericAgentsSerializer(id),
        { [path]: `${JSON.stringify(liveMcp, null, 2)}\n` },
        [docs],
        { target },
      );
      const file = fileAt(files, path);
      expect(JSON.parse(file.content)).toEqual({
        theme: "dark",
        mcpServers: {
          mine: { command: "my-mcp", args: ["--x"] },
          docs: { command: "docs-mcp", args: ["--user"], env: { TOKEN: "user" }, alwaysAllow: ["read"] },
        },
      });
      expect(file.managedKeys).toEqual({ mcpServers: { docs: ["command"] } });
    });
  }

  it("leaves an MCP file it cannot read unchanged and warns", async () => {
    const warnings: unknown[] = [];
    const files = await serializeWith(
      new GenericAgentsSerializer("roo"),
      { ".roo/mcp.json": "{ not json" },
      [docs],
      { surfaceWarnings: warnings as never },
    );
    expect(files.some((f) => f.path === ".roo/mcp.json")).toBe(false);
    expect(warnings).toEqual([expect.objectContaining({ category: "unreadable-config", path: ".roo/mcp.json" })]);
  });

  it("writes no MCP into Aider's own YAML config", async () => {
    const files = await serializeWith(
      new GenericAgentsSerializer("aider"),
      { ".aider.conf.yml": "model: sonnet\n" },
      [docs],
      { target: "global" },
    );
    expect(files.some((f) => f.path.includes("aider.conf"))).toBe(false);
  });

  it("Copilot keeps the user's servers and fields in ~/.copilot/mcp-config.json", async () => {
    const files = await serializeWith(
      new CopilotSerializer("copilot-cli"),
      { ".copilot/mcp-config.json": `${JSON.stringify(liveMcp, null, 2)}\n` },
      [docs],
      { target: "global" },
    );
    const file = fileAt(files, ".copilot/mcp-config.json");
    expect(JSON.parse(file.content)).toEqual({
      theme: "dark",
      mcpServers: {
        mine: { command: "my-mcp", args: ["--x"] },
        docs: {
          type: "local",
          command: "docs-mcp",
          tools: ["*"],
          args: ["--user"],
          env: { TOKEN: "user" },
          alwaysAllow: ["read"],
        },
      },
    });
    expect(file.managedKeys).toEqual({ mcpServers: { docs: ["type", "command", "tools"] } });
  });
});

describe("Muse hooks are merged event by event", () => {
  const userHooks = {
    version: 2,
    hooks: {
      Stop: [{ hooks: [{ type: "command", command: "my-stop" }] }],
      SessionStart: [{ hooks: [{ type: "command", command: "old-start" }] }],
    },
  };

  it("keeps the user's other events and keys in .muse/hooks.json", async () => {
    const files = await serializeWith(
      new MuseCodeSerializer(),
      { ".muse/hooks.json": `${JSON.stringify(userHooks, null, 2)}\n` },
      [hook],
    );
    const file = fileAt(files, ".muse/hooks.json");
    const parsed = JSON.parse(file.content);
    expect(parsed.version).toBe(2);
    expect(parsed.hooks.Stop).toEqual(userHooks.hooks.Stop);
    expect(JSON.stringify(parsed.hooks.SessionStart)).toContain("echo start");
    expect(file.managedKeys).toEqual({ hooks: { SessionStart: true } });
  });

  it("keeps the user's other events in the settings.json hooks key", async () => {
    const files = await serializeWith(
      new MuseCodeSerializer(),
      { ".config/muse/settings.json": `${JSON.stringify({ schema_version: 1, ...userHooks }, null, 2)}\n` },
      [hook],
      { target: "global" },
    );
    const file = fileAt(files, ".config/muse/settings.json");
    const parsed = JSON.parse(file.content);
    expect(parsed.hooks.Stop).toEqual(userHooks.hooks.Stop);
    expect(JSON.stringify(parsed.hooks.SessionStart)).toContain("echo start");
    expect(file.managedKeys).toEqual({ schema_version: true, hooks: { SessionStart: true } });
  });
});
