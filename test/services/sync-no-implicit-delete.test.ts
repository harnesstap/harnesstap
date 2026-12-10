import { afterEach, describe, expect, it, spyOn } from "bun:test";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readlinkSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { createInitializedTestContext, type TestContext } from "../helpers/db.ts";
import { writeTextFile } from "../helpers/fs.ts";
import { makeResourceInput } from "../helpers/resources.ts";
import { listApplyRemovalBackups } from "../../src/models/apply-removal-backup.ts";
import { upsertPluginPinMaterialization } from "../../src/models/plugin-pin-materialization.ts";
import { recordResourceMaterialization } from "../../src/models/resource-materialization.ts";
import { createResource } from "../../src/models/resource.ts";
import { applyInstructionLinks } from "../../src/services/instruction-file-links.ts";
import { materializeFromSource } from "../../src/services/link-materialize.ts";
import { hashGeneratedContent } from "../../src/services/materialization-ownership.ts";
import { materializeSkillHubPlan, type SkillHubPlan } from "../../src/services/host-plugin-material.ts";
import { writePluginTranslationMarker } from "../../src/services/plugin-translation-marker.ts";
import * as safeRemoval from "../../src/services/safe-file-removal.ts";
import { hashFolder } from "../../src/services/sync-replace-guard.ts";
import { syncConfiguredHarnesses } from "../../src/services/harness-union-sync.ts";

const APPLY_ID = "01TESTAPPLYID0000000000000";

let context: TestContext | undefined;

afterEach(async () => {
  await context?.cleanup();
  context = undefined;
});

function spyOnBackup() {
  return spyOn(safeRemoval, "backupFileForRemoval");
}

/** A row in the manifest saying HarnessTap wrote `path` with these bytes. */
function recordOwned(root: string, path: string, content: string): void {
  const resource = createResource(makeResourceInput({ type: "rule", name: `rule-${path}` }));
  recordResourceMaterialization({
    resource_id: resource.id,
    scope: "project",
    root_path: root,
    platform_id: "claude-code",
    path,
    action: "delete-file",
    ownership_key: `rule:${path}`,
    generated_hash: hashGeneratedContent(content),
  });
}

describe("instruction links never delete what the user owns", () => {
  async function setup() {
    context = await createInitializedTestContext("sync-links-no-delete");
    const root = context.projectDir;
    writeTextFile(join(root, "AGENTS.md"), "shared rules\n");
    return root;
  }
  const links = [{ path: "CLAUDE.md", target: "AGENTS.md" }];

  it("leaves a file the user wrote, with no backup", async () => {
    const root = await setup();
    writeTextFile(join(root, "CLAUDE.md"), "my own rules\n");
    const backup = spyOnBackup();
    try {
      const result = applyInstructionLinks(root, links, "symlink", { applyId: APPLY_ID });
      expect(result.left).toEqual([{ path: "CLAUDE.md", reason: "unowned" }]);
      expect(result.linked).toEqual([]);
      expect(lstatSync(join(root, "CLAUDE.md")).isSymbolicLink()).toBe(false);
      expect(readFileSync(join(root, "CLAUDE.md"), "utf8")).toBe("my own rules\n");
      expect(backup).not.toHaveBeenCalled();
    } finally {
      backup.mockRestore();
    }
  });

  it("leaves a folder at the link path", async () => {
    const root = await setup();
    writeTextFile(join(root, "CLAUDE.md/notes.txt"), "mine\n");
    const result = applyInstructionLinks(root, links, "clone", { applyId: APPLY_ID });
    expect(result.left).toEqual([{ path: "CLAUDE.md", reason: "unowned" }]);
    expect(readFileSync(join(root, "CLAUDE.md/notes.txt"), "utf8")).toBe("mine\n");
  });

  it("leaves a file HarnessTap wrote and the user changed since", async () => {
    const root = await setup();
    recordOwned(root, "CLAUDE.md", "old rules\n");
    writeTextFile(join(root, "CLAUDE.md"), "old rules, plus my edit\n");
    const backup = spyOnBackup();
    try {
      const result = applyInstructionLinks(root, links, "symlink", { applyId: APPLY_ID });
      expect(result.left).toEqual([{ path: "CLAUDE.md", reason: "modified" }]);
      expect(readFileSync(join(root, "CLAUDE.md"), "utf8")).toBe("old rules, plus my edit\n");
      expect(backup).not.toHaveBeenCalled();
    } finally {
      backup.mockRestore();
    }
  });

  it("replaces a file HarnessTap wrote and nobody changed, after a backup", async () => {
    const root = await setup();
    recordOwned(root, "CLAUDE.md", "old rules\n");
    writeTextFile(join(root, "CLAUDE.md"), "old rules\n");
    const backup = spyOnBackup();
    try {
      const result = applyInstructionLinks(root, links, "symlink", { applyId: APPLY_ID });
      expect(result.left).toEqual([]);
      expect(result.linked).toEqual(links);
      expect(readlinkSync(join(root, "CLAUDE.md"))).toBe("AGENTS.md");
      expect(backup).toHaveBeenCalledTimes(1);
      const rows = listApplyRemovalBackups({ apply_id: APPLY_ID });
      expect(rows.map((row) => row.relative_path)).toEqual(["CLAUDE.md"]);
      expect(rows[0]?.content.toString("utf8")).toBe("old rules\n");
    } finally {
      backup.mockRestore();
    }
  });

  it("refreshes a clone HarnessTap wrote when the canonical file changed", async () => {
    const root = await setup();
    recordOwned(root, "CLAUDE.md", "older rules\n");
    writeTextFile(join(root, "CLAUDE.md"), "older rules\n");
    const result = applyInstructionLinks(root, links, "clone", { applyId: APPLY_ID });
    expect(result.linked).toEqual(links);
    expect(readFileSync(join(root, "CLAUDE.md"), "utf8")).toBe("shared rules\n");
    expect(listApplyRemovalBackups({ apply_id: APPLY_ID })).toHaveLength(1);
  });

  it("leaves an identical symlink in place", async () => {
    const root = await setup();
    symlinkSync("AGENTS.md", join(root, "CLAUDE.md"));
    const backup = spyOnBackup();
    try {
      const result = applyInstructionLinks(root, links, "symlink", { applyId: APPLY_ID });
      expect(result).toEqual({ linked: [], left: [] });
      expect(readlinkSync(join(root, "CLAUDE.md"))).toBe("AGENTS.md");
      expect(backup).not.toHaveBeenCalled();
      expect(listApplyRemovalBackups({ apply_id: APPLY_ID })).toEqual([]);
    } finally {
      backup.mockRestore();
    }
  });

  it("makes the link when nothing is there", async () => {
    const root = await setup();
    const result = applyInstructionLinks(root, links, "symlink", { applyId: APPLY_ID });
    expect(result.linked).toEqual(links);
    expect(readlinkSync(join(root, "CLAUDE.md"))).toBe("AGENTS.md");
  });

  it("sync warns about the user's own link and leaves it", async () => {
    const root = await setup();
    const { setHarnessPreference } = await import("../../src/models/harness.ts");
    setHarnessPreference({ registered_harnesses: ["claude-code", "opencode"] });
    const outside = join(context?.rootDir ?? "", "outside.md");
    writeFileSync(outside, "kept elsewhere\n");
    symlinkSync(outside, join(root, "CLAUDE.md"));

    const result = await syncConfiguredHarnesses({
      scope: "project",
      projectRoot: root,
      pluginResourceMode: "symlink",
    });

    expect(readlinkSync(join(root, "CLAUDE.md"))).toBe(outside);
    expect(readFileSync(outside, "utf8")).toBe("kept elsewhere\n");
    expect(result.surface_warnings).toContainEqual({
      harness: "claude-code",
      path: "CLAUDE.md",
      category: "unowned-file",
      message: "CLAUDE.md is already there and HarnessTap did not write it. Left it as it is.",
      alias_harnesses: [],
    });
  });
});

describe("skill hub folders never delete what the user owns", () => {
  async function setup() {
    context = await createInitializedTestContext("sync-hub-no-delete");
    const home = context.homeDir;
    const sourceDir = join(home, ".claude/plugins/cache/mkt/demo/1.0.0/skills/hello");
    writeTextFile(join(sourceDir, "SKILL.md"), "plugin hello\n");
    const plan: SkillHubPlan = {
      destDir: ".agents/skills/hello",
      sourceDir,
      skillMdPath: ".agents/skills/hello/SKILL.md",
    };
    return { home, sourceDir, plan, dest: join(home, plan.destDir) };
  }

  const entry = {
    plugin: "demo",
    marketplace: "mkt",
    origin_ref: "demo@mkt",
    type: "skill",
    name: "hello",
  };

  /** A copy HarnessTap made earlier: the folder plus a marker holding its hash. */
  function writeManagedCopy(dest: string): void {
    writeTextFile(join(dest, "SKILL.md"), "old plugin hello\n");
    writePluginTranslationMarker(dest, { ...entry, content_hash: hashFolder(dest) }, { exclusive: true });
  }

  it("leaves the user's own folder of the same name, in both modes", async () => {
    const { home, plan, dest } = await setup();
    writeTextFile(join(dest, "SKILL.md"), "my own hello\n");
    writeTextFile(join(dest, "notes/todo.md"), "mine\n");
    const backup = spyOnBackup();
    try {
      for (const mode of ["symlink", "copy", "clone"] as const) {
        const result = materializeSkillHubPlan(home, [plan], mode, { applyId: APPLY_ID });
        expect(result.left).toEqual([{ path: ".agents/skills/hello", reason: "unowned" }]);
        expect(result.materialized).toEqual([]);
      }
      expect(readFileSync(join(dest, "SKILL.md"), "utf8")).toBe("my own hello\n");
      expect(readFileSync(join(dest, "notes/todo.md"), "utf8")).toBe("mine\n");
      expect(lstatSync(dest).isSymbolicLink()).toBe(false);
      expect(backup).not.toHaveBeenCalled();
    } finally {
      backup.mockRestore();
    }
  });

  it("leaves a user's file or link at the folder path", async () => {
    const { home, plan, dest } = await setup();
    mkdirSync(join(home, ".agents/skills"), { recursive: true });
    writeFileSync(dest, "a file\n");
    expect(materializeSkillHubPlan(home, [plan], "symlink", { applyId: APPLY_ID }).left).toEqual([
      { path: ".agents/skills/hello", reason: "unowned" },
    ]);
    expect(readFileSync(dest, "utf8")).toBe("a file\n");
  });

  it("leaves a link of the user's that no sync recorded", async () => {
    const { home, plan, dest } = await setup();
    const mine = join(home, "my-skills/hello");
    writeTextFile(join(mine, "SKILL.md"), "mine\n");
    mkdirSync(join(home, ".agents/skills"), { recursive: true });
    symlinkSync(mine, dest);
    const result = materializeSkillHubPlan(home, [plan], "symlink", { applyId: APPLY_ID });
    expect(result.left).toEqual([{ path: ".agents/skills/hello", reason: "unowned" }]);
    expect(readlinkSync(dest)).toBe(mine);
  });

  it("leaves a copy HarnessTap made that the user changed since", async () => {
    const { home, plan, dest } = await setup();
    writeManagedCopy(dest);
    writeTextFile(join(dest, "extra.md"), "added by me\n");
    const backup = spyOnBackup();
    try {
      const result = materializeSkillHubPlan(home, [plan], "copy", { applyId: APPLY_ID });
      expect(result.left).toEqual([{ path: ".agents/skills/hello", reason: "modified" }]);
      expect(readFileSync(join(dest, "extra.md"), "utf8")).toBe("added by me\n");
      expect(readFileSync(join(dest, "SKILL.md"), "utf8")).toBe("old plugin hello\n");
      expect(backup).not.toHaveBeenCalled();
    } finally {
      backup.mockRestore();
    }
  });

  it("leaves a copy from an older HarnessTap whose marker holds no hash", async () => {
    const { home, plan, dest } = await setup();
    writeTextFile(join(dest, "SKILL.md"), "old plugin hello\n");
    writePluginTranslationMarker(dest, entry, { exclusive: true });
    const result = materializeSkillHubPlan(home, [plan], "copy", { applyId: APPLY_ID });
    expect(result.left).toEqual([{ path: ".agents/skills/hello", reason: "unverified" }]);
    expect(readFileSync(join(dest, "SKILL.md"), "utf8")).toBe("old plugin hello\n");
  });

  it("replaces a copy HarnessTap made and nobody changed, after a backup of every file", async () => {
    const { home, plan, dest } = await setup();
    writeManagedCopy(dest);
    writeTextFile(join(dest, "refs/a.md"), "ref a\n");
    writePluginTranslationMarker(dest, { ...entry, content_hash: hashFolder(dest) }, { exclusive: true });
    const backup = spyOnBackup();
    try {
      const result = materializeSkillHubPlan(home, [plan], "copy", { applyId: APPLY_ID });
      expect(result.left).toEqual([]);
      expect(result.materialized).toEqual([plan]);
      expect(readFileSync(join(dest, "SKILL.md"), "utf8")).toBe("plugin hello\n");
      expect(existsSync(join(dest, "refs"))).toBe(false);
      expect(backup).toHaveBeenCalled();
      const rows = listApplyRemovalBackups({ apply_id: APPLY_ID });
      expect(rows.map((row) => row.relative_path).sort()).toEqual([
        ".agents/skills/hello/.harnesstap",
        ".agents/skills/hello/SKILL.md",
        ".agents/skills/hello/refs/a.md",
      ]);
      const skillRow = rows.find((row) => row.relative_path.endsWith("/SKILL.md"));
      expect(skillRow?.content.toString("utf8")).toBe("old plugin hello\n");
    } finally {
      backup.mockRestore();
    }
  });

  it("leaves an identical link in place", async () => {
    const { home, plan, dest, sourceDir } = await setup();
    mkdirSync(join(home, ".agents/skills"), { recursive: true });
    symlinkSync(sourceDir, dest);
    const backup = spyOnBackup();
    try {
      const result = materializeSkillHubPlan(home, [plan], "symlink", { applyId: APPLY_ID });
      expect(result).toEqual({ materialized: [plan], left: [] });
      expect(readlinkSync(dest)).toBe(sourceDir);
      expect(backup).not.toHaveBeenCalled();
      expect(listApplyRemovalBackups({ apply_id: APPLY_ID })).toEqual([]);
    } finally {
      backup.mockRestore();
    }
  });

  it("replaces a link HarnessTap made to an older plugin version, after a backup", async () => {
    const { home, plan, dest } = await setup();
    const older = join(home, ".claude/plugins/cache/mkt/demo/0.9.0/skills/hello");
    writeTextFile(join(older, "SKILL.md"), "older hello\n");
    mkdirSync(join(home, ".agents/skills"), { recursive: true });
    symlinkSync(older, dest);
    upsertPluginPinMaterialization({
      scope: "global",
      root_path: home,
      relative_path: plan.destDir,
      origin_ref: "demo@mkt",
      resource_type: "skill",
      resource_name: "hello",
    });
    const result = materializeSkillHubPlan(home, [plan], "symlink", { applyId: APPLY_ID });
    expect(result.left).toEqual([]);
    expect(readlinkSync(dest)).toBe(plan.sourceDir);
    const rows = listApplyRemovalBackups({ apply_id: APPLY_ID });
    expect(rows.map((row) => row.relative_path)).toEqual([".agents/skills/hello"]);
    expect(rows[0]?.content.toString("utf8")).toBe(older);
    expect(readFileSync(join(older, "SKILL.md"), "utf8")).toBe("older hello\n");
  });

  it("makes the link or copy when nothing is there", async () => {
    const { home, plan, dest } = await setup();
    expect(materializeSkillHubPlan(home, [plan], "symlink", { applyId: APPLY_ID }).materialized).toEqual([plan]);
    expect(lstatSync(dest).isSymbolicLink()).toBe(true);
  });
});

describe("translation markers", () => {
  it("never writes inside a plugin cache reached through a link", async () => {
    context = await createInitializedTestContext("sync-marker-cache");
    const home = context.homeDir;
    const cacheSkill = join(home, ".claude/plugins/cache/mkt/demo/1.0.0/skills/hello");
    writeTextFile(join(cacheSkill, "SKILL.md"), "plugin hello\n");
    mkdirSync(join(home, ".agents/skills"), { recursive: true });
    const hubLink = join(home, ".agents/skills/hello");
    symlinkSync(cacheSkill, hubLink);

    const written = writePluginTranslationMarker(
      hubLink,
      { plugin: "demo", marketplace: "mkt", origin_ref: "demo@mkt", type: "skill", name: "hello" },
      { exclusive: true },
    );

    expect(written).toBe(false);
    expect(existsSync(join(cacheSkill, ".harnesstap"))).toBe(false);
  });

  it("does not replace a .harnesstap that is not a HarnessTap marker", async () => {
    context = await createInitializedTestContext("sync-marker-foreign");
    const dir = join(context.homeDir, ".agents/skills/hello");
    writeTextFile(join(dir, ".harnesstap"), "my own notes\n");
    const input = { plugin: "demo", marketplace: "mkt", origin_ref: "demo@mkt", type: "skill", name: "hello" };

    expect(writePluginTranslationMarker(dir, input, { exclusive: true })).toBe(false);
    expect(readFileSync(join(dir, ".harnesstap"), "utf8")).toBe("my own notes\n");

    const folderCase = join(context.homeDir, ".agents/skills/other");
    mkdirSync(join(folderCase, ".harnesstap"), { recursive: true });
    expect(writePluginTranslationMarker(folderCase, input)).toBe(false);
    expect(lstatSync(join(folderCase, ".harnesstap")).isDirectory()).toBe(true);
  });

  it("writes where there is none, and over a HarnessTap marker", async () => {
    context = await createInitializedTestContext("sync-marker-write");
    const dir = join(context.homeDir, ".agents/skills/hello");
    const input = { plugin: "demo", marketplace: "mkt", origin_ref: "demo@mkt", type: "skill", name: "hello" };
    expect(writePluginTranslationMarker(dir, input, { exclusive: true })).toBe(true);
    expect(writePluginTranslationMarker(dir, { ...input, version: "2.0.0" }, { exclusive: true })).toBe(true);
    expect(JSON.parse(readFileSync(join(dir, ".harnesstap"), "utf8")).entries[0].version).toBe("2.0.0");
  });
});

describe("link-materialize", () => {
  it("refuses to write over anything and removes nothing", async () => {
    context = await createInitializedTestContext("link-materialize-refuse");
    const dest = join(context.projectDir, "dest");
    writeTextFile(join(dest, "keep.txt"), "mine\n");
    const source = join(context.projectDir, "src.txt");
    writeFileSync(source, "payload\n");
    expect(() => materializeFromSource(dest, source, "clone")).toThrow(/Refusing to write over/);
    expect(readFileSync(join(dest, "keep.txt"), "utf8")).toBe("mine\n");
  });
});
