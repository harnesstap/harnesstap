import { describe, expect, it } from "bun:test";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
// The plugin model loads before the lockfile, as in the other lockfile tests (the modules import each other).
import "../../src/models/plugin-model.ts";
import {
  diffDeployedFileHashes,
  readLockfile,
  sha256Envelope,
  writeLockfile,
} from "../../src/services/lockfile.ts";
import { managedKeyShape, managedKeysProjection } from "../../src/services/format-preserving-config.ts";
import type { ManagedKeyShape } from "../../src/types.ts";

const shape: ManagedKeyShape = managedKeyShape(
  { mcpServers: { srv: { command: "npx", args: ["-y", "srv"] } } },
  ["mcpServers"],
);

function mcpFile(entry: Record<string, unknown>, others: Record<string, unknown> = {}): string {
  return `${JSON.stringify({ mcpServers: { srv: entry, ...others } }, null, 2)}\n`;
}

function contentHash(content: string): string {
  return sha256Envelope(content.replace(/\r\n/g, "\n"));
}

function managedHashOf(content: string): string {
  return sha256Envelope(managedKeysProjection(".mcp.json", content, shape) ?? "");
}

const applied = mcpFile({ command: "npx", args: ["-y", "srv"] });

describe("lockfile hashes of a shared config file", () => {
  it("does not count keys the user adds to a managed server or a server of their own", () => {
    const withUserKeys = mcpFile({ command: "npx", args: ["-y", "srv"], timeout: 30 }, { mine: { command: "mine" } });
    const issues = diffDeployedFileHashes(
      { ".mcp.json": contentHash(applied) },
      [{ path: ".mcp.json", content: withUserKeys, managedKeys: shape }],
      { expectedManaged: { ".mcp.json": managedHashOf(applied) } },
    );
    expect(issues).toEqual([]);
  });

  it("still counts a change to a key HarnessTap writes", () => {
    const changed = mcpFile({ command: "npx", args: ["-y", "other"] });
    const issues = diffDeployedFileHashes(
      { ".mcp.json": contentHash(applied) },
      [{ path: ".mcp.json", content: changed, managedKeys: shape }],
      { expectedManaged: { ".mcp.json": managedHashOf(applied) } },
    );
    expect(issues.map((issue) => [issue.kind, issue.path])).toEqual([["mismatch", ".mcp.json"]]);
  });

  it("counts a managed key that is gone, or a managed server that is gone", () => {
    for (const content of [mcpFile({ command: "npx" }), `${JSON.stringify({ mcpServers: {} })}\n`]) {
      const issues = diffDeployedFileHashes(
        { ".mcp.json": contentHash(applied) },
        [{ path: ".mcp.json", content, managedKeys: shape }],
        { expectedManaged: { ".mcp.json": managedHashOf(applied) } },
      );
      expect(issues.map((issue) => issue.kind)).toEqual(["mismatch"]);
    }
  });

  it("counts a server HarnessTap starts writing a new key for", () => {
    const wider = managedKeyShape({ mcpServers: { srv: { command: "npx", args: ["-y", "srv"], env: { A: "1" } } } }, ["mcpServers"]);
    const content = mcpFile({ command: "npx", args: ["-y", "srv"], env: { A: "1" } });
    const issues = diffDeployedFileHashes(
      { ".mcp.json": contentHash(applied) },
      [{ path: ".mcp.json", content, managedKeys: wider }],
      { expectedManaged: { ".mcp.json": managedHashOf(applied) } },
    );
    expect(issues.map((issue) => issue.kind)).toEqual(["mismatch"]);
  });

  it("compares the whole file for a lock written before managed hashes", () => {
    const withUserKey = mcpFile({ command: "npx", args: ["-y", "srv"], timeout: 30 });
    const issues = diffDeployedFileHashes(
      { ".mcp.json": contentHash(applied) },
      [{ path: ".mcp.json", content: withUserKey, managedKeys: shape }],
    );
    expect(issues.map((issue) => issue.kind)).toEqual(["mismatch"]);
    expect(diffDeployedFileHashes(
      { ".mcp.json": contentHash(applied) },
      [{ path: ".mcp.json", content: applied, managedKeys: shape }],
    )).toEqual([]);
  });

  it("projects TOML configs too", () => {
    const tomlShape = managedKeyShape({ mcp_servers: { srv: { command: "npx" } } }, ["mcp_servers"]);
    const base = managedKeysProjection(".codex/config.toml", '[mcp_servers.srv]\ncommand = "npx"\n', tomlShape);
    const withUserKey = managedKeysProjection(
      ".codex/config.toml",
      'model = "x"\n[mcp_servers.srv]\ncommand = "npx"\nstartup_timeout_sec = 20\n',
      tomlShape,
    );
    expect(base).toBeDefined();
    expect(withUserKey).toBe(base);
    expect(managedKeysProjection(".codex/config.toml", "[[broken", tomlShape)).toBeUndefined();
  });

  it("writes and reads local_deployed_managed_hashes", () => {
    const dir = mkdtempSync(join(tmpdir(), "lock-managed-"));
    try {
      writeLockfile(dir, {
        root: "demo",
        resolved_at: "2026-01-01T00:00:00.000Z",
        resource_map_hash: "sha256:x",
        plugins: [],
        deployed_file_hashes: { ".mcp.json": "sha256:a" },
        deployed_managed_hashes: { ".mcp.json": "sha256:b" },
      });
      expect(readFileSync(join(dir, "apm.lock.yaml"), "utf-8")).toContain("local_deployed_managed_hashes:");
      expect(readLockfile(dir)?.deployed_managed_hashes).toEqual({ ".mcp.json": "sha256:b" });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

