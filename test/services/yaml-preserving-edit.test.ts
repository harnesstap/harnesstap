import { describe, expect, it } from "bun:test";
import { parse, stringify } from "yaml";
import { editYamlPreservingComments } from "../../src/services/yaml-preserving-edit.ts";

const emit = (value: unknown) => stringify(value);
const edit = (source: string, next: unknown) =>
  editYamlPreservingComments(source, next, emit, () => `FALLBACK\n${stringify(next)}`);

describe("editYamlPreservingComments", () => {
  it("returns the source unchanged when the value does not change", () => {
    const source = "# top\na: 1 # one\nb:\n  - x\n";
    expect(edit(source, { a: 1, b: ["x"] })).toBe(source);
  });

  it("keeps comments and other keys when one key changes", () => {
    const source = "# top\nkeep: 1 # mine\n\n# about b\nb: old\nc: [1, 2] # flow\n";
    expect(edit(source, { keep: 1, b: "new", c: [1, 2] })).toBe(
      "# top\nkeep: 1 # mine\n\n# about b\nb: new\nc: [1, 2] # flow\n",
    );
  });

  it("edits a nested mapping entry by entry and adds new entries after the last one", () => {
    const source = [
      "extensions:",
      "  # the user's own",
      "  mine:",
      "    cmd: mine # do not touch",
      "  docs:",
      "    cmd: old",
      "    bundled: true # kept",
      "# trailing",
      "",
    ].join("\n");
    const next = {
      extensions: {
        mine: { cmd: "mine" },
        docs: { cmd: "new", bundled: true },
        added: { cmd: "a" },
      },
    };
    const out = edit(source, next);
    expect(parse(out)).toEqual(next);
    expect(out).toContain("# the user's own");
    expect(out).toContain("cmd: mine # do not touch");
    expect(out).toContain("bundled: true # kept");
    expect(out).toContain("# trailing");
    expect(out).not.toContain("FALLBACK");
  });

  it("edits a sequence by position, in place and at the end (a changed line drops its own comment)", () => {
    const source = "# patch\n- insert: # user op\n    - id: user\n- id: harnesstap-old\n  name: x # ours\n";
    const next = [{ insert: [{ id: "user" }] }, { id: "harnesstap-new", name: "x" }, { insert: [] }];
    const out = edit(source, next);
    expect(parse(out)).toEqual(next);
    expect(out).toContain("# patch");
    expect(out).toContain("- insert: # user op");
    expect(out).toContain("# ours");
    expect(out).not.toContain("FALLBACK");
  });

  it("handles an indentless sequence under a key", () => {
    const source = "list:\n- a # first\n- b\nother: 1 # keep\n";
    const next = { list: ["a", "c"], other: 1 };
    const out = edit(source, next);
    expect(parse(out)).toEqual(next);
    expect(out).toContain("- a # first");
    expect(out).toContain("other: 1 # keep");
  });

  it("falls back when the source cannot be edited line by line", () => {
    expect(edit("{a: 1,\n b: 2}\n", { a: 1, b: 3 })).toStartWith("FALLBACK");
    expect(edit("? complex\n: value\n", { complex: "other" })).toStartWith("FALLBACK");
    expect(edit("not: [valid\n", { a: 1 })).toStartWith("FALLBACK");
  });

  it("always returns text that parses to the new value", () => {
    let seed = 7;
    const rand = () => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return seed / 2147483648;
    };
    const pick = <T>(xs: T[]): T => xs[Math.floor(rand() * xs.length)] as T;
    const value = (depth: number): unknown => {
      const r = rand();
      if (depth > 2 || r < 0.4) return pick(["x", "two words", 3, true, null, "", "a: b", "# not", "line\nbreak"]);
      if (r < 0.7) return Object.fromEntries(Array.from({ length: 1 + Math.floor(rand() * 3) }, (_, i) => [pick(["k", "key", "10", "a b"]) + i, value(depth + 1)]));
      return Array.from({ length: Math.floor(rand() * 3) }, () => value(depth + 1));
    };
    const mutate = (v: unknown, depth: number): unknown => {
      if (rand() < 0.3) return value(depth);
      if (Array.isArray(v)) {
        const out = v.map((item) => (rand() < 0.5 ? mutate(item, depth + 1) : item));
        if (rand() < 0.3) out.push(value(depth + 1));
        if (rand() < 0.2) out.pop();
        return out;
      }
      if (v !== null && typeof v === "object") {
        const out: Record<string, unknown> = {};
        for (const [k, item] of Object.entries(v)) {
          if (rand() < 0.15) continue;
          out[k] = rand() < 0.5 ? mutate(item, depth + 1) : item;
        }
        if (rand() < 0.3) out[`new${Math.floor(rand() * 9)}`] = value(depth + 1);
        return out;
      }
      return value(depth);
    };
    const decorate = (text: string) =>
      text
        .split("\n")
        .map((line) => (line.trim() !== "" && !line.includes("|") && rand() < 0.3 ? `${line} # c` : line))
        .flatMap((line) => (rand() < 0.15 ? ["# note", line] : [line]))
        .join("\n");
    for (let i = 0; i < 400; i++) {
      const old = { root: value(0), other: value(1) };
      const next = mutate(old, 0);
      let source = decorate(stringify(old));
      try {
        if (JSON.stringify(parse(source)) !== JSON.stringify(old)) source = stringify(old);
      } catch {
        source = stringify(old);
      }
      const out = editYamlPreservingComments(source, next, emit, () => stringify(next));
      expect(JSON.stringify(parse(out))).toBe(JSON.stringify(next));
    }
  });
});
