import { describe, expect, it } from "bun:test";
import { liveCodyncSkillId } from "../../apps/desktop/src/lib/api/codync-skills.ts";

describe("liveCodyncSkillId", () => {
  it("reads the folder id from a live Codync selector", () => {
    expect(liveCodyncSkillId({ id: "codync:pdf" })).toBe("pdf");
  });

  it("leaves library rows alone", () => {
    expect(liveCodyncSkillId({ id: "01HZX" })).toBe(null);
  });
});
