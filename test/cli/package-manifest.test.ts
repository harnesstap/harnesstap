import pkg from "../../package.json";
import { describe, expect, it } from "bun:test";

describe("published CLI bins", () => {
  it("uses the toolkit package description", () => {
    expect(pkg.description).toBe(
      "Agent harness configuration toolkit for Claude Code, Codex, Cursor, and other coding CLIs",
    );
  });

  it("publishes both harnesstap and ht", () => {
    expect(pkg.bin).toMatchObject({
      harnesstap: "./dist/bin.js",
      ht: "./dist/bin.js",
    });
  });

  it("declares the supported Node engine floor", () => {
    expect(pkg.engines.node).toBe(">=22.12.0");
  });

  // 1.4.0 shipped as 1.4.0-dev+9dcdc1f because publishing rebuilt dist/ (#501).
  it("checks the packed version before publishing, and builds nothing", () => {
    expect(pkg.scripts.prepublishOnly).toBe("bash scripts/check-npm-package.sh");
  });
});
