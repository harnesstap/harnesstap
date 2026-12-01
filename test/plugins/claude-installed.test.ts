import { describe, expect, it } from "bun:test";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  listInstalledPluginPinCreateInputs,
  writeInstalledPluginRecord,
} from "../../src/plugins/claude-installed.ts";
import { listApplyRemovalBackups } from "../../src/models/apply-removal-backup.ts";
import { createInitializedTestContext } from "../helpers/db.ts";

const fixtureHome = join(import.meta.dirname, "../fixtures/claude-plugins-home");

describe("listInstalledPluginPinCreateInputs", () => {
  it("imports unique plugin pins from installed_plugins.json", () => {
    const pins = listInstalledPluginPinCreateInputs(fixtureHome);

    expect(pins.map((pin) => pin.origin_ref)).toEqual([
      "demo@demo-market",
      "formatter@acme-marketplace",
      "security@claude-code-marketplace",
      "user-only@demo",
    ]);

    const demo = pins.find((pin) => pin.origin_ref === "demo@demo-market");
    expect(demo).toMatchObject({
      type: "plugin",
      name: "demo",
      namespace: "demo-market",
      origin_kind: "marketplace_link",
      source: "~/.claude/plugins/installed_plugins.json",
    });
    expect(demo?.metadata).toMatchObject({
      source_kind: "marketplace",
      marketplace_name: "demo-market",
      sync_status: "never_synced",
      portable: "reference",
    });
  });
});

describe("writeInstalledPluginRecord safety", () => {
  const installedPath = (home: string) => join(home, ".claude", "plugins", "installed_plugins.json");
  const writeInstalledText = (home: string, text: string) => {
    mkdirSync(join(home, ".claude", "plugins"), { recursive: true });
    writeFileSync(installedPath(home), text);
  };
  const existing = {
    version: 2,
    plugins: {
      "demo@mkt": [
        {
          scope: "user",
          installPath: "cache/mkt/demo/1.0.0",
          version: "1.0.0",
          installedAt: "2026-01-01T00:00:00.000Z",
          gitCommitSha: "abc123",
          hostOnlyKey: { keep: true },
        },
        { scope: "project", installPath: "cache/mkt/demo/0.9.0", version: "0.9.0", projectPath: "/work" },
      ],
      "other@mkt": [{ scope: "user", installPath: "cache/mkt/other/2.0.0", version: "2.0.0" }],
    },
    hostSchema: "claude-installed/3",
    lastSync: { at: "2026-01-02T00:00:00.000Z" },
  };

  it("keeps unknown top-level keys, other refs and scopes, and merges the row key by key", async () => {
    const ctx = await createInitializedTestContext("installed-record-merge");
    try {
      writeInstalledText(ctx.homeDir, JSON.stringify(existing, null, 2));
      writeInstalledPluginRecord(ctx.homeDir, "demo@mkt", {
        scope: "user",
        installPath: "cache/mkt/demo/2.0.0",
        version: "2.0.0",
      }, { applyId: "apply-merge" });
      const written = JSON.parse(readFileSync(installedPath(ctx.homeDir), "utf8"));
      expect(Object.keys(written)).toEqual(["version", "plugins", "hostSchema", "lastSync"]);
      expect(written.hostSchema).toBe("claude-installed/3");
      expect(written.lastSync).toEqual(existing.lastSync);
      expect(written.plugins["other@mkt"]).toEqual(existing.plugins["other@mkt"]);
      expect(written.plugins["demo@mkt"]).toEqual([
        {
          ...existing.plugins["demo@mkt"][0],
          installPath: "cache/mkt/demo/2.0.0",
          version: "2.0.0",
        },
        existing.plugins["demo@mkt"][1],
      ]);
    } finally {
      await ctx.cleanup();
    }
  });

  it("backs up the file before it rewrites it", async () => {
    const ctx = await createInitializedTestContext("installed-record-backup");
    try {
      const before = JSON.stringify(existing, null, 2);
      writeInstalledText(ctx.homeDir, before);
      writeInstalledPluginRecord(ctx.homeDir, "other@mkt", {
        scope: "user",
        installPath: "cache/mkt/other/3.0.0",
        version: "3.0.0",
      }, { applyId: "apply-backup", snapshotId: null });
      const backups = listApplyRemovalBackups({ apply_id: "apply-backup" });
      expect(backups.map((row) => row.relative_path)).toEqual([".claude/plugins/installed_plugins.json"]);
      expect(backups[0]?.content.toString("utf8")).toBe(before);
    } finally {
      await ctx.cleanup();
    }
  });

  it("never overwrites a file it cannot read as an installed plugins file", async () => {
    const ctx = await createInitializedTestContext("installed-record-refuse");
    try {
      for (const text of ["{ not json", "[]", "\"text\"", JSON.stringify({ plugins: [] }), JSON.stringify({ plugins: { "demo@mkt": { scope: "user" } } })]) {
        writeInstalledText(ctx.homeDir, text);
        expect(() =>
          writeInstalledPluginRecord(ctx.homeDir, "demo@mkt", {
            scope: "user",
            installPath: "cache/mkt/demo/2.0.0",
            version: "2.0.0",
          }, { applyId: "apply-refuse" }),
        ).toThrow("not rewriting it");
        expect(readFileSync(installedPath(ctx.homeDir), "utf8")).toBe(text);
      }
    } finally {
      await ctx.cleanup();
    }
  });

  it("writes a new file without a backup when there is none, and keeps a __proto__ ref as a key", async () => {
    const ctx = await createInitializedTestContext("installed-record-new");
    try {
      writeInstalledPluginRecord(ctx.homeDir, "__proto__", {
        scope: "user",
        installPath: "cache/mkt/odd/1.0.0",
        version: "1.0.0",
      }, { applyId: "apply-new" });
      expect(readFileSync(installedPath(ctx.homeDir), "utf8")).toBe(
        '{\n  "version": 2,\n  "plugins": {\n    "__proto__": [\n      {\n        "scope": "user",\n'
          + '        "installPath": "cache/mkt/odd/1.0.0",\n        "version": "1.0.0"\n      }\n    ]\n  }\n}\n',
      );
      expect(listApplyRemovalBackups({ apply_id: "apply-new" })).toEqual([]);
    } finally {
      await ctx.cleanup();
    }
  });
});
