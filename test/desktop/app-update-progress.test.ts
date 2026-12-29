import { describe, expect, test } from "bun:test";
import { updateProgressLabel } from "../../apps/desktop/src/lib/api/self-update";

describe("in-app update progress", () => {
  test("shows the downloaded share, then the install", () => {
    expect(updateProgressLabel(null)).toBe("Downloading...");
    expect(updateProgressLabel({ phase: "downloading", downloaded: 5, total: null })).toBe(
      "Downloading...",
    );
    expect(updateProgressLabel({ phase: "downloading", downloaded: 429, total: 1000 })).toBe(
      "Downloading 42%",
    );
    expect(updateProgressLabel({ phase: "downloading", downloaded: 11, total: 10 })).toBe(
      "Downloading 100%",
    );
    expect(updateProgressLabel({ phase: "installing" })).toBe("Installing...");
  });
});
