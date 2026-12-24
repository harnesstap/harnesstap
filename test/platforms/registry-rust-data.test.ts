import { describe, expect, it } from "bun:test";
import {
  getAllPlatforms,
  RESOURCE_CLASSES,
} from "../../apps/desktop/src/shared/platforms/registry.ts";
import recorded from "../../rust/platforms-rs/tests/fixtures/registry.json";

describe("harness registry shared with the Rust CLI", () => {
  it("matches the data rust/platforms-rs is generated from", () => {
    const plain = JSON.parse(
      JSON.stringify(getAllPlatforms(), (_key, value) => (value instanceof Set ? [...value] : value)),
    );
    // On a mismatch, run the two scripts named in rust/MAP.md, "Data edited by hand".
    expect(plain).toEqual(recorded.platforms);
    expect(RESOURCE_CLASSES as unknown).toEqual(recorded.resourceClasses);
  });
});
