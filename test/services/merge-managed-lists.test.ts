import { afterEach, beforeEach, describe, expect, it } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { parse } from "smol-toml";
import { parse as parseYaml } from "yaml";
import { createResource } from "../../src/models/resource.ts";
import {
  managedEntryRecordsAt,
  recordResourceMaterialization,
} from "../../src/models/resource-materialization.ts";
import { ClaudeCodeSerializer } from "../../src/platforms/claude-code.ts";
import { CodexSerializer } from "../../src/platforms/codex.ts";
import { CursorSerializer } from "../../src/platforms/cursor.ts";
import { GooseSerializer } from "../../src/platforms/goose.ts";
import { GrokBuildSerializer } from "../../src/platforms/grok-build.ts";
import { applyToProject } from "../../src/services/applier.ts";
import { entryHash, mergeManagedList } from "../../src/services/managed-entries.ts";
import { persistWrittenMaterializations } from "../../src/services/materialization-ownership.ts";
import type { BaseSerializer } from "../../src/platforms/base-serializer.ts";
import type { ManagedEntryRecord, Resource, SerializedFile } from "../../src/types.ts";
import { createInitializedTestContext, type TestContext } from "../helpers/db.ts";
import { cleanupDir, createTempDir, writeTextFile } from "../helpers/fs.ts";
import { makeResource } from "../helpers/resources.ts";

const permission = (action: string, pattern: string) =>
  makeResource({
    id: `p-${action}-${pattern}`,
    type: "permission",
    name: `${action}-${pattern}`,
    metadata: { action, pattern },
  });

const hook = (event: string, script: string) =>
  makeResource({
    id: `h-${event}-${script}`,
    type: "hook",
    name: `${event}-${script}`,
    metadata: { event, script },
  });

async function serializeOver(
  serializer: BaseSerializer,
  path: string,
  live: string,
  resources: Resource[],
  record?: ManagedEntryRecord,
): Promise<SerializedFile | undefined> {
  const dir = createTempDir("merge-lists");
  try {
    writeTextFile(join(dir, path), live);
    const files = await serializer.serialize(resources, dir, {
      surfaceWarnings: [],
      ...(record ? { managedEntryRecords: { [path]: record } } : {}),
    });
    return files.find((file) => file.path === path);
  } finally {
    cleanupDir(dir);
  }
}

describe("merging a list HarnessTap manages into the live one", () => {
  it("keeps the user's entries, appends the managed ones, and records only what it added", () => {
    const merged = mergeManagedList(["mine", "both"], ["both", "ours"], undefined);
    expect(merged.list).toEqual(["mine", "both", "ours"]);
    expect(merged.recorded).toEqual([entryHash("ours")]);
  });

  it("removes only the entries the record says HarnessTap added and no longer manages", () => {
    const record = [entryHash("old"), entryHash("kept")];
    const merged = mergeManagedList(["mine", "old", "kept"], ["kept", "new"], record);
    expect(merged.list).toEqual(["mine", "kept", "new"]);
    expect(merged.recorded.sort()).toEqual([entryHash("kept"), entryHash("new")].sort());
  });

  it("removes one copy per recorded entry, so a copy the user added stays", () => {
    const merged = mergeManagedList(["old", "old"], [], [entryHash("old")]);
    expect(merged.list).toEqual(["old"]);
  });

  it("never records an entry the user already had, so it is never removed later", () => {
    const first = mergeManagedList(["shared"], ["shared"], undefined);
    expect(first.recorded).toEqual([]);
    expect(mergeManagedList(first.list, [], first.recorded).list).toEqual(["shared"]);
  });

  it("compares objects by value, not key order", () => {
    const record = [entryHash({ a: 1, b: 2 })];
    expect(mergeManagedList([{ b: 2, a: 1 }], [], record).list).toEqual([]);
  });
});

describe("Claude Code settings.json lists", () => {
  const path = ".claude/settings.json";
  const live = JSON.stringify(
    {
      permissions: { allow: ["Read(mine)"], defaultMode: "plan" },
      hooks: {
        PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "mine.sh" }] }],
        Stop: [{ hooks: [{ type: "command", command: "my-stop.sh" }] }],
      },
    },
    null,
    2,
  );

  it("keeps the user's permission entries and hooks in every event", async () => {
    const file = await serializeOver(new ClaudeCodeSerializer(), path, live, [
      permission("allow", "Bash(git:*)"),
      hook("Stop", "ours.sh"),
    ]);
    const settings = JSON.parse(file?.content ?? "{}");
    expect(settings.permissions).toEqual({ allow: ["Read(mine)", "Bash(git:*)"], defaultMode: "plan" });
    expect(settings.hooks.PreToolUse).toEqual(JSON.parse(live).hooks.PreToolUse);
    expect(settings.hooks.Stop).toHaveLength(2);
    expect(settings.hooks.Stop[0]).toEqual(JSON.parse(live).hooks.Stop[0]);
    expect(Object.keys(file?.managedEntries ?? {}).sort()).toEqual(["hooks.Stop", "permissions.allow"]);
  });

  it("removes what HarnessTap added and no longer writes, and nothing of the user's", async () => {
    const first = await serializeOver(new ClaudeCodeSerializer(), path, live, [
      permission("allow", "Bash(git:*)"),
      permission("deny", "Bash(rm:*)"),
      hook("Stop", "ours.sh"),
    ]);
    const second = await serializeOver(
      new ClaudeCodeSerializer(),
      path,
      first?.content ?? "",
      [permission("allow", "Bash(npm:*)")],
      first?.managedEntries,
    );
    const settings = JSON.parse(second?.content ?? "{}");
    expect(settings.permissions).toEqual({ allow: ["Read(mine)", "Bash(npm:*)"], defaultMode: "plan" });
    // No hook resource left: the hooks are not rewritten, so ours stays until a hook is written again.
    expect(settings.hooks.PreToolUse).toEqual(JSON.parse(live).hooks.PreToolUse);
  });

  it("drops a stale hook entry from an event and keeps the user's one", async () => {
    const first = await serializeOver(new ClaudeCodeSerializer(), path, live, [hook("Stop", "ours.sh")]);
    const second = await serializeOver(
      new ClaudeCodeSerializer(),
      path,
      first?.content ?? "",
      [hook("PreToolUse", "other.sh")],
      first?.managedEntries,
    );
    const settings = JSON.parse(second?.content ?? "{}");
    expect(settings.hooks.Stop).toEqual(JSON.parse(live).hooks.Stop);
    expect(settings.hooks.PreToolUse).toHaveLength(2);
    expect(settings.hooks.PreToolUse[0]).toEqual(JSON.parse(live).hooks.PreToolUse[0]);
  });
});

describe("Grok Build permission lists", () => {
  const path = ".grok/config.toml";
  it("keeps the user's entries and removes only stale ones HarnessTap added", async () => {
    const live = '[permission]\nallow = ["mine"]\n';
    const first = await serializeOver(new GrokBuildSerializer(), path, live, [
      permission("allow", "ours"),
      permission("deny", "gone"),
    ]);
    expect(parse(first?.content ?? "").permission).toEqual({ allow: ["mine", "ours"], deny: ["gone"] });
    const second = await serializeOver(
      new GrokBuildSerializer(),
      path,
      first?.content ?? "",
      [permission("allow", "next")],
      first?.managedEntries,
    );
    expect(parse(second?.content ?? "").permission).toEqual({ allow: ["mine", "next"], deny: [] });
  });
});

describe("hook files shared with the user", () => {
  for (const [name, serializer, path] of [
    ["Cursor", new CursorSerializer(), ".cursor/hooks.json"],
    ["Codex", new CodexSerializer(), ".codex/hooks.json"],
  ] as const) {
    it(`${name} keeps the user's hooks in an event HarnessTap also writes`, async () => {
      const first = await serializeOver(serializer, path, "{}", [hook("stop", "mine.sh")]);
      const userEntry = JSON.parse(first?.content ?? "{}").hooks;
      const event = Object.keys(userEntry)[0] ?? "";
      const second = await serializeOver(serializer, path, first?.content ?? "", [hook("stop", "ours.sh")]);
      const hooks = JSON.parse(second?.content ?? "{}").hooks;
      expect(hooks[event]).toHaveLength(2);
      expect(hooks[event][0]).toEqual(userEntry[event][0]);
    });
  }
});

describe("the record across applies", () => {
  let ctx: TestContext;
  beforeEach(async () => {
    ctx = await createInitializedTestContext("merge-lists-");
  });
  afterEach(async () => {
    await ctx.cleanup();
  });

  const savedPermission = (pattern: string) =>
    createResource({
      type: "permission",
      name: pattern,
      description: "",
      content: "",
      metadata: { action: "allow", pattern },
      source: "manual",
    });

  it("removes HarnessTap's old entry and keeps the one the user added", async () => {
    const root = createTempDir("merge-lists-apply");
    try {
      await applyToProject([savedPermission("Bash(a)")], ["claude-code"], root);
      const path = join(root, ".claude/settings.json");
      const after = JSON.parse(readFileSync(path, "utf-8"));
      after.permissions.allow.push("Read(user)");
      writeTextFile(path, JSON.stringify(after));
      await applyToProject([savedPermission("Bash(b)")], ["claude-code"], root);
      expect(JSON.parse(readFileSync(path, "utf-8")).permissions.allow).toEqual(["Read(user)", "Bash(b)"]);
    } finally {
      cleanupDir(root);
    }
  });

  it("is saved for a file left alone because it already held the generated bytes", () => {
    const r = savedPermission("x");
    recordResourceMaterialization({
      resource_id: r.id,
      scope: "global",
      root_path: "/h",
      platform_id: "claude-code",
      path: "s.json",
      action: "edit-file",
      ownership_key: "permission:x",
      generated_hash: "sha256:x",
    });
    persistWrittenMaterializations({
      scope: "global",
      root_path: "/h",
      platformResults: [
        {
          platformId: "claude-code",
          files: [{ path: "s.json", content: "{}", managedEntries: { "permissions.allow": ["h"] } }],
          writtenPaths: [],
          unchangedPaths: ["s.json"],
        },
      ],
    });
    expect(managedEntryRecordsAt("/h", "claude-code")).toEqual({ "s.json": { "permissions.allow": ["h"] } });
  });
});

const server = (name: string, metadata: Record<string, unknown>) =>
  makeResource({ id: `s-${name}`, type: "mcp_server", name, metadata });

describe("a server that moves from stdio to http", () => {
  const stdio = server("one", { transport: "stdio", command: "npx", args: ["srv"] });
  const http = server("one", { transport: "http", url: "https://mcp.example" });

  for (const [name, serializer, path] of [
    ["Cursor", new CursorSerializer(), ".cursor/mcp.json"],
    ["Claude Code", new ClaudeCodeSerializer(), ".mcp.json"],
  ] as const) {
    it(`${name} drops the command and args HarnessTap wrote`, async () => {
      const first = await serializeOver(serializer, path, "{}", [stdio]);
      const second = await serializeOver(serializer, path, first?.content ?? "", [http], first?.managedEntries);
      const entry = JSON.parse(second?.content ?? "{}").mcpServers.one;
      expect(entry.command).toBeUndefined();
      expect(entry.args).toBeUndefined();
      expect(entry.url).toBe("https://mcp.example");
    });

    it(`${name} keeps a command or args the user changed, and keeps both with no record`, async () => {
      const first = await serializeOver(serializer, path, "{}", [stdio]);
      const edited = JSON.parse(first?.content ?? "{}");
      edited.mcpServers.one.command = "my-npx";
      const second = await serializeOver(serializer, path, JSON.stringify(edited), [http], first?.managedEntries);
      const entry = JSON.parse(second?.content ?? "{}").mcpServers.one;
      expect(entry.command).toBe("my-npx");
      expect(entry.args).toBeUndefined();
      const unrecorded = await serializeOver(serializer, path, first?.content ?? "", [http]);
      expect(JSON.parse(unrecorded?.content ?? "{}").mcpServers.one.command).toBe("npx");
    });
  }

  it("Grok Build drops them from config.toml, keeping the rest of the table", async () => {
    const path = ".grok/config.toml";
    const first = await serializeOver(new GrokBuildSerializer(), path, "# mine\n", [stdio]);
    const withMine = `${first?.content ?? ""}`.replace("[mcp_servers.one]", "[mcp_servers.one]\nstartup_timeout_sec = 9");
    const second = await serializeOver(new GrokBuildSerializer(), path, withMine, [http], first?.managedEntries);
    const entry = (parse(second?.content ?? "") as { mcp_servers: Record<string, Record<string, unknown>> })
      .mcp_servers.one;
    expect(entry).toEqual({ url: "https://mcp.example", startup_timeout_sec: 9 });
    expect(second?.content).toContain("# mine");
  });

  describe("Goose config.yaml", () => {
    const path = ".config/goose/config.yaml";
    const extension = (content: string | undefined) =>
      (parseYaml(content ?? "") as { extensions: Record<string, Record<string, unknown>> }).extensions.one;

    it("drops the cmd and args HarnessTap wrote, keeping the user's keys and comments", async () => {
      const first = await serializeOver(new GooseSerializer(), path, "# mine\nGOOSE_MODEL: m\n", [stdio]);
      expect(first?.managedEntries).toEqual({
        "extensions.one.cmd": [entryHash("npx")],
        "extensions.one.args": [entryHash(["srv"])],
      });
      const withMine = (first?.content ?? "").replace("    timeout: 300", "    timeout: 300\n    bundled: false");
      const second = await serializeOver(new GooseSerializer(), path, withMine, [http], first?.managedEntries);
      const entry = extension(second?.content);
      expect(entry.cmd).toBeUndefined();
      expect(entry.args).toBeUndefined();
      expect(entry.uri).toBe("https://mcp.example");
      expect(entry.bundled).toBe(false);
      expect(second?.content).toContain("# mine");
      expect(second?.managedEntries).toEqual({});
    });

    it("keeps a cmd or args the user changed, and keeps both with no record", async () => {
      const first = await serializeOver(new GooseSerializer(), path, "", [stdio]);
      const edited = (first?.content ?? "").replace("cmd: npx", "cmd: my-npx");
      expect(edited).toContain("cmd: my-npx");
      const second = await serializeOver(new GooseSerializer(), path, edited, [http], first?.managedEntries);
      expect(extension(second?.content).cmd).toBe("my-npx");
      expect(extension(second?.content).args).toBeUndefined();
      const unrecorded = await serializeOver(new GooseSerializer(), path, first?.content ?? "", [http]);
      expect(extension(unrecorded?.content).cmd).toBe("npx");
      expect(extension(unrecorded?.content).args).toEqual(["srv"]);
    });

    it("never records a cmd or args kept from the live extension", async () => {
      const live = "extensions:\n  one:\n    cmd: user-cmd\n    args: [u]\n";
      const bare = server("one", { transport: "stdio" });
      const first = await serializeOver(new GooseSerializer(), path, live, [bare]);
      expect(extension(first?.content).cmd).toBe("user-cmd");
      expect(first?.managedEntries).toEqual({});
      const second = await serializeOver(new GooseSerializer(), path, first?.content ?? "", [http], first?.managedEntries);
      expect(extension(second?.content).cmd).toBe("user-cmd");
      expect(extension(second?.content).args).toEqual(["u"]);
    });
  });

  it("Codex keeps args it cannot remove cleanly (written over several lines)", async () => {
    const path = ".codex/config.toml";
    const first = await serializeOver(new CodexSerializer(), path, "", [stdio]);
    const multiline = (first?.content ?? "").replace(/args = \[[^\n]*\]/, 'args = [\n  "srv",\n]');
    expect(multiline).toContain('args = [\n  "srv",\n]');
    const second = await serializeOver(new CodexSerializer(), path, multiline, [http], first?.managedEntries);
    const entry = (parse(second?.content ?? "") as { mcp_servers: Record<string, Record<string, unknown>> })
      .mcp_servers.one;
    expect(entry.command).toBeUndefined();
    expect(entry.args).toEqual(["srv"]);
  });
});
