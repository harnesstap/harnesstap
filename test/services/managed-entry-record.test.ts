import { afterEach, beforeEach, describe, expect, it } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createGlobalApplySnapshot } from "../../src/models/global-apply-snapshot.ts";
import { createResource } from "../../src/models/resource.ts";
import {
  clearManagedEntriesAt,
  listMaterializationsForRoot,
  managedEntryRecordsAt,
  recordResourceMaterialization,
  setManagedEntriesAt,
} from "../../src/models/resource-materialization.ts";
import { GrokBuildSerializer } from "../../src/platforms/grok-build.ts";
import { applyToProject } from "../../src/services/applier.ts";
import { backupAndRewriteFile } from "../../src/services/safe-file-removal.ts";
import { executeRevert, resolveRevertPlan } from "../../src/services/snapshot-revert.ts";
import type { ManagedEntryRecord, SerializeOptions } from "../../src/types.ts";
import { resolveHomeRoot } from "../../src/utils/home-root.ts";
import { createInitializedTestContext, type TestContext } from "../helpers/db.ts";
import { cleanupDir, createTempDir, writeTextFile } from "../helpers/fs.ts";

let ctx: TestContext;
beforeEach(async () => {
  ctx = await createInitializedTestContext("managed-entries-");
});
afterEach(async () => {
  await ctx.cleanup();
});

const CONFIG = ".grok/config.toml";

function own(root: string, path: string, resourceId: string, platformId = "grok-build"): void {
  recordResourceMaterialization({
    resource_id: resourceId,
    scope: "global",
    root_path: root,
    platform_id: platformId,
    path,
    action: "edit-file",
    ownership_key: `mcp_server:${resourceId}`,
    generated_hash: "sha256:x",
  });
}

function resource(name: string) {
  return createResource({
    type: "mcp_server",
    name,
    description: "",
    content: "",
    metadata: { transport: "stdio", command: name },
    source: "manual",
  });
}

describe("the record of entries HarnessTap added to a shared config", () => {
  it("is the union of what the path's ownership rows hold, per platform", () => {
    const root = "/r";
    const a = resource("a");
    const b = resource("b");
    own(root, CONFIG, a.id);
    own(root, CONFIG, b.id);
    own(root, "other.json", a.id);
    own(root, CONFIG, a.id, "codex");
    expect(managedEntryRecordsAt(root, "grok-build")).toEqual({});

    setManagedEntriesAt(root, "grok-build", CONFIG, { "permission.allow": ["h2", "h1", "h1"], empty: [] });
    expect(managedEntryRecordsAt(root, "grok-build")).toEqual({ [CONFIG]: { "permission.allow": ["h1", "h2"] } });
    expect(managedEntryRecordsAt(root, "codex")).toEqual({});

    clearManagedEntriesAt(root, [CONFIG]);
    expect(managedEntryRecordsAt(root, "grok-build")).toEqual({});
  });

  it("is never part of a materialization row's fields", () => {
    const a = resource("a");
    own("/r", CONFIG, a.id);
    setManagedEntriesAt("/r", "grok-build", CONFIG, { k: ["h"] });
    const rows = listMaterializationsForRoot("/r");
    expect(rows).toHaveLength(1);
    expect(Object.keys(rows[0] ?? {})).not.toContain("managed_entries");
  });

  it("is saved when an apply writes the file, and passed back to the next serialize", async () => {
    const projectDir = createTempDir("managed-entries-apply");
    const original = GrokBuildSerializer.prototype.serialize;
    const seen: Array<Record<string, ManagedEntryRecord> | undefined> = [];
    GrokBuildSerializer.prototype.serialize = async function (this: GrokBuildSerializer, resources, root, options?: SerializeOptions) {
      // The ownership pass serializes each resource alone, without warnings.
      if (options?.surfaceWarnings) seen.push(options.managedEntryRecords);
      const files = await original.call(this, resources, root, options);
      return files.map((file) =>
        file.path === CONFIG ? { ...file, managedEntries: { "mcp_servers.a.command": [`run${seen.length}`] } } : file,
      );
    };
    try {
      const a = resource("a");
      await applyToProject([a], ["grok-build"], projectDir);
      expect(seen).toEqual([undefined]);
      expect(managedEntryRecordsAt(projectDir, "grok-build")).toEqual({
        [CONFIG]: { "mcp_servers.a.command": ["run1"] },
      });
      await applyToProject([a], ["grok-build"], projectDir);
      expect(seen[1]).toEqual({ [CONFIG]: { "mcp_servers.a.command": ["run1"] } });
      expect(managedEntryRecordsAt(projectDir, "grok-build")).toEqual({
        [CONFIG]: { "mcp_servers.a.command": ["run2"] },
      });
    } finally {
      GrokBuildSerializer.prototype.serialize = original;
      cleanupDir(projectDir);
    }
  });

  it("is forgotten for the files a revert restores", () => {
    const home = resolveHomeRoot();
    const a = resource("a");
    writeTextFile(join(home, CONFIG), '[mcp_servers.mine]\ncommand = "m"\n');
    own(home, CONFIG, a.id);
    own(home, "kept.json", a.id);
    setManagedEntriesAt(home, "grok-build", CONFIG, { "mcp_servers.a.command": ["h"] });
    setManagedEntriesAt(home, "grok-build", "kept.json", { k: ["h"] });

    const snapshot = createGlobalApplySnapshot({ profile_name: "two", plugin_ids: [] });
    backupAndRewriteFile({
      rootPath: home,
      relativePath: CONFIG,
      nextContent: null,
      applyId: snapshot.id,
      snapshotId: snapshot.id,
    });
    const plan = resolveRevertPlan(snapshot.id);
    if ("error" in plan) throw new Error(plan.error);
    executeRevert(plan);

    expect(readFileSync(join(home, CONFIG), "utf8")).toBe('[mcp_servers.mine]\ncommand = "m"\n');
    expect(managedEntryRecordsAt(home, "grok-build")).toEqual({ "kept.json": { k: ["h"] } });
  });
});
