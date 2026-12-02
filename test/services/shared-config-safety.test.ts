import { describe, expect, it } from "bun:test";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ClaudeCodeSerializer } from "../../src/platforms/claude-code.ts";
import { CodexSerializer } from "../../src/platforms/codex.ts";
import { GrokBuildSerializer } from "../../src/platforms/grok-build.ts";
import { MiniMaxCodeSerializer } from "../../src/platforms/minimax-code.ts";
import { MuseCodeSerializer } from "../../src/platforms/muse-code.ts";
import { OpenCodeSerializer } from "../../src/platforms/opencode.ts";
import type { BaseSerializer } from "../../src/platforms/base-serializer.ts";
import { listApplyRemovalBackups } from "../../src/models/apply-removal-backup.ts";
import { getDb } from "../../src/db/connection.ts";
import { writeFiles } from "../../src/services/applier.ts";
import {
  UnparseableConfigError,
  overlayJsonPreservingFormat,
  overlayTomlPreservingFormat,
} from "../../src/services/format-preserving-config.ts";
import type { McpServerMetadata, Resource, SerializerTarget, SurfaceWarning } from "../../src/types.ts";
import { createInitializedTestContext } from "../helpers/db.ts";
import { cleanupDir, createTempDir, writeTextFile } from "../helpers/fs.ts";
import { makeResource } from "../helpers/resources.ts";

const stdio: McpServerMetadata = { transport: "stdio", command: "npx", args: ["-y", "srv"] };

function mcp(name: string, metadata: McpServerMetadata): Resource {
  return makeResource({ type: "mcp_server", name, content: "", metadata });
}

const envVar = makeResource({ type: "env_var", name: "E", content: "", metadata: { key: "E", value: "1" } });

async function withDir(run: (dir: string) => Promise<void>): Promise<void> {
  const dir = createTempDir("shared-config-safety");
  try {
    await run(dir);
  } finally {
    cleanupDir(dir);
  }
}

describe("overlayJsonPreservingFormat", () => {
  it("throws instead of replacing a file it cannot parse", () => {
    for (const live of ["{ not json", "[1, 2]", "\"text\""]) {
      expect(() => overlayJsonPreservingFormat(live, { mcpServers: {} }, { mergeObjectKeys: ["mcpServers"] }))
        .toThrow(UnparseableConfigError);
    }
  });

  it("writes a new file when the live one is missing or blank", () => {
    for (const live of [undefined, null, "", "  \n"]) {
      expect(overlayJsonPreservingFormat(live, { a: 1 })).toBe('{\n  "a": 1\n}\n');
    }
  });

  it("keeps the keys of a managed entry that HarnessTap does not write", () => {
    const live = '{\n  "mcpServers": {\n    "srv": { "command": "old", "timeout": 30, "cwd": "/x" },\n    "mine": { "command": "keep" }\n  }\n}\n';
    const out = overlayJsonPreservingFormat(
      live,
      { mcpServers: { srv: { type: "stdio", command: "npx" } } },
      { mergeObjectKeys: ["mcpServers"] },
    );
    expect(JSON.parse(out)).toEqual({
      mcpServers: {
        srv: { type: "stdio", command: "npx", timeout: 30, cwd: "/x" },
        mine: { command: "keep" },
      },
    });
  });

  it("leaves the file as it is when the managed keys already match", () => {
    const live = '{\n  // mine\n  "mcpServers": { "srv": { "command": "npx", "timeout": 30 } }\n}\n';
    expect(overlayJsonPreservingFormat(
      live,
      { mcpServers: { srv: { command: "npx" } } },
      { mergeObjectKeys: ["mcpServers"] },
    )).toBe(live);
  });
});

describe("overlayTomlPreservingFormat", () => {
  it("throws instead of replacing a file it cannot parse", () => {
    expect(() => overlayTomlPreservingFormat("[[not toml", { model: "x" }, (a, b) => ({ ...a, ...b })))
      .toThrow(UnparseableConfigError);
  });
});

const unparseableCases: Array<{
  name: string;
  serializer: () => BaseSerializer;
  target: SerializerTarget;
  path: string;
  broken: string;
  resources: Resource[];
}> = [
  { name: "Claude Code .mcp.json", serializer: () => new ClaudeCodeSerializer(), target: "project", path: ".mcp.json", broken: "{ not json", resources: [mcp("srv", stdio)] },
  { name: "Claude Code ~/.claude.json", serializer: () => new ClaudeCodeSerializer(), target: "global", path: ".claude.json", broken: "{ not json", resources: [mcp("srv", stdio)] },
  { name: "Claude Code settings.json", serializer: () => new ClaudeCodeSerializer(), target: "project", path: ".claude/settings.json", broken: "{ not json", resources: [envVar] },
  { name: "Codex config.toml", serializer: () => new CodexSerializer(), target: "project", path: ".codex/config.toml", broken: "[[not toml", resources: [mcp("srv", stdio)] },
  { name: "Grok Build config.toml", serializer: () => new GrokBuildSerializer(), target: "project", path: ".grok/config.toml", broken: "[[not toml", resources: [mcp("srv", stdio)] },
  { name: "OpenCode opencode.json", serializer: () => new OpenCodeSerializer(), target: "project", path: "opencode.json", broken: "{ not json", resources: [mcp("srv", stdio)] },
  { name: "MiniMax ~/.minimax/mcp.json", serializer: () => new MiniMaxCodeSerializer(), target: "global", path: ".minimax/mcp.json", broken: "{ not json", resources: [mcp("srv", stdio)] },
  { name: "Muse settings.json", serializer: () => new MuseCodeSerializer(), target: "global", path: ".config/muse/settings.json", broken: "{ not json", resources: [mcp("srv", stdio)] },
];

describe("serializers and a shared config file they cannot parse", () => {
  for (const testCase of unparseableCases) {
    it(`${testCase.name}: emits nothing for the file and warns`, async () => {
      await withDir(async (dir) => {
        writeTextFile(join(dir, testCase.path), testCase.broken);
        const surfaceWarnings: SurfaceWarning[] = [];
        const serializer = testCase.serializer();
        const files = await serializer.serialize(testCase.resources, dir, {
          target: testCase.target,
          surfaceWarnings,
        });
        expect(files.find((file) => file.path === testCase.path)).toBeUndefined();
        expect(surfaceWarnings.filter((w) => w.category === "unreadable-config").map((w) => [w.harness, w.path]))
          .toEqual([[serializer.platformId, testCase.path]]);
        expect(readFileSync(join(dir, testCase.path), "utf-8")).toBe(testCase.broken);
      });
    });
  }
});

describe("per-server keys HarnessTap does not write", () => {
  it("MiniMax keeps timeout, tools, and cwd on a managed server", async () => {
    await withDir(async (dir) => {
      writeTextFile(
        join(dir, ".minimax/mcp.json"),
        JSON.stringify({ mcpServers: { srv: { command: "old", timeout: 9, tools: ["a"], cwd: "/w" } } }),
      );
      const files = await new MiniMaxCodeSerializer().serialize([mcp("srv", stdio)], dir, { target: "global" });
      const srv = JSON.parse(files.find((f) => f.path === ".minimax/mcp.json")?.content ?? "{}").mcpServers.srv;
      expect(srv).toMatchObject({ command: "npx", timeout: 9, tools: ["a"], cwd: "/w" });
    });
  });

  it("OpenCode keeps a server the user turned off, its headers, and its timeout through scan and sync", async () => {
    await withDir(async (dir) => {
      const live = {
        mcp: {
          remote: { type: "remote", url: "https://e.com/mcp", headers: { A: "b" }, enabled: false, timeout: 5 },
        },
      };
      writeTextFile(join(dir, "opencode.json"), JSON.stringify(live, null, 2));
      const serializer = new OpenCodeSerializer();
      const scanned = (await serializer.scan(dir)).filter((r) => r.type === "mcp_server");
      const resources = scanned.map((input) => makeResource({ ...input, content: input.content ?? "" }));
      const files = await serializer.serialize(resources, dir);
      const out = JSON.parse(files.find((f) => f.path === "opencode.json")?.content ?? "{}");
      expect(out.mcp.remote).toEqual(live.mcp.remote);
    });
  });
});

describe("applier and shared config files", () => {
  it("backs up a shared config file before it rewrites it", async () => {
    const ctx = await createInitializedTestContext("shared-config-backup");
    try {
      const before = '{\n  "mcpServers": { "mine": { "command": "keep" } }\n}\n';
      writeFileSync(join(ctx.projectDir, ".mcp.json"), before);
      writeFiles([{ path: ".mcp.json", content: '{\n  "mcpServers": { "mine": { "command": "keep" }, "srv": { "command": "npx" } }\n}\n' }], ctx.projectDir);
      const applyIds = (getDb().prepare("SELECT DISTINCT apply_id FROM apply_removal_backups").all() as Array<{ apply_id: string }>)
        .map((row) => row.apply_id);
      expect(applyIds).toHaveLength(1);
      const backups = listApplyRemovalBackups({ apply_id: applyIds[0] });
      expect(backups.map((row) => [row.relative_path, row.content.toString("utf8")])).toEqual([[".mcp.json", before]]);
    } finally {
      await ctx.cleanup();
    }
  });

  it("does not back up a shared config file it leaves unchanged", async () => {
    const ctx = await createInitializedTestContext("shared-config-no-backup");
    try {
      const before = '{\n  "mcpServers": {}\n}\n';
      writeFileSync(join(ctx.projectDir, ".mcp.json"), before);
      writeFiles([{ path: ".mcp.json", content: before }], ctx.projectDir);
      expect(getDb().prepare("SELECT COUNT(*) AS n FROM apply_removal_backups").get()).toEqual({ n: 0 });
    } finally {
      await ctx.cleanup();
    }
  });
});
