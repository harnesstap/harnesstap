import { describe, expect, test } from "bun:test";
import { createPreviewRows } from "../../apps/desktop/src/lib/create-preview";

describe("create preview rows", () => {
  test("lists plugins first, then by type and name", () => {
    const rows = createPreviewRows([
      { type: "skill", name: "zeta", harness: null },
      { type: "agent", name: "helper", harness: null },
      { type: "plugin", name: "je", harness: null },
      { type: "skill", name: "alpha", harness: null },
    ]);
    expect(rows.map((row) => `${row.name} ${row.detail}`)).toEqual([
      "je Plugin",
      "alpha Skill",
      "zeta Skill",
      "helper Subagent",
    ]);
  });

  test("names the harness only when there is more than one", () => {
    const one = createPreviewRows([{ type: "skill", name: "a", harness: "claude-code" }]);
    expect(one[0]?.detail).toBe("Skill");
    const two = createPreviewRows([
      { type: "skill", name: "a", harness: "claude-code" },
      { type: "skill", name: "a", harness: "codex" },
    ]);
    expect(two.map((row) => row.detail).sort()).toEqual(["Skill, Claude Code", "Skill, Codex"]);
    expect(new Set(two.map((row) => row.key)).size).toBe(2);
  });
});
