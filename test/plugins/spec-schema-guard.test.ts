/**
 * CI guard: everything `ht` exports as an Agent Plugins package must validate
 * against the official 1.0.0 JSON Schemas (vendored, never fetched). Runs the
 * built CLI: `bun run build`, then `bun run check:agent-plugins-spec`.
 */
import { afterEach, beforeEach, describe, expect, it } from "bun:test";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { specErrors } from "../helpers/agent-plugins-spec.ts";
import { writeTextFile } from "../helpers/fs.ts";
import { createHtSandbox, type HtSandbox } from "../helpers/ht.ts";

const repoRoot = join(import.meta.dirname, "../..");
const LEGACY_SCHEMA_URL = "https://agentplugins.org/schema/v1/plugin.schema.json";

let sandbox: HtSandbox;

beforeEach(() => {
  sandbox = createHtSandbox("ap-spec-guard-");
  writeTextFile(
    join(sandbox.projectDir, ".mcp.json"),
    JSON.stringify({
      mcpServers: {
        search: { command: "npx", args: ["-y", "search"], env: { MODE: "fast" } },
        remote: { type: "http", url: "https://mcp.example.com/mcp", headers: { "X-Client": "harnesstap" } },
      },
    }),
  );
});

afterEach(() => {
  sandbox.cleanup();
});

function run(...args: string[]): string {
  const result = sandbox.ht(...args);
  expect(result.exitCode, `ht ${args.join(" ")}\n${result.stderr}`).toBe(0);
  return result.stdout;
}

function readJson(path: string): unknown {
  return JSON.parse(readFileSync(path, "utf8")) as unknown;
}

function expectSpecPackage(dir: string, opts: { mcp: boolean }): void {
  expect(specErrors("plugin", readJson(join(dir, "plugin.json"))), `${dir} plugin.json`).toEqual([]);
  expect(existsSync(join(dir, "mcp.json")), `${dir} mcp.json`).toBe(opts.mcp);
  if (opts.mcp) expect(specErrors("mcp", readJson(join(dir, "mcp.json"))), `${dir} mcp.json`).toEqual([]);
}

function importProject(): void {
  writeTextFile(
    join(sandbox.projectDir, ".claude/skills/deploy/SKILL.md"),
    "---\nname: deploy\ndescription: Deploy it\n---\n# Deploy\n",
  );
  writeTextFile(join(sandbox.projectDir, ".cursor/rules/style.mdc"), "---\ndescription: Style\n---\nUse tabs.\n");
  run("init", "--format", "json");
  run("plugin", "from-project", "guard-plugin", "--project", ".", "--format", "json");
}

describe("Agent Plugins 1.0.0 schema guard", () => {
  it("rejects documents HarnessTap wrote before 1.0.0 conformance", () => {
    expect(specErrors("plugin", { $schema: LEGACY_SCHEMA_URL, name: "x" }).join("\n")).toContain("$schema");
    expect(specErrors("plugin", { name: "x" }).join("\n")).toContain("$schema");
    const legacyMcp = specErrors("mcp", { mcpServers: { search: { command: "npx" } } }).join("\n");
    expect(legacyMcp).toContain("$schema");
    expect(legacyMcp).toContain("type");
  });

  it("a plugin export is spec-valid", () => {
    importProject();
    const out = join(sandbox.rootDir, "plugin");
    run("migrate", "export", "--plugin", "guard-plugin", "-o", out);
    expectSpecPackage(out, { mcp: true });
  });

  it("single-resource exports are spec-valid", () => {
    importProject();
    for (const [selector, mcp] of [
      ["skill:deploy", false],
      ["mcp_server:search", true],
      ["mcp_server:remote", true],
    ] as const) {
      const out = join(sandbox.rootDir, selector.replace(":", "-"));
      run("migrate", "export", "--resource", selector, "-o", out);
      expectSpecPackage(out, { mcp });
    }
  });

  it("ht pack output is spec-valid, synthesized or authored with a legacy $schema", () => {
    writeTextFile(
      join(sandbox.projectDir, "apm.yml"),
      'name: guard-pack\nversion: "1.0.0"\ndescription: Pack guard\nauthor: Jane Doe\nlicense: MIT\n',
    );
    writeTextFile(
      join(sandbox.projectDir, ".apm/skills/ship/SKILL.md"),
      "---\nname: ship\ndescription: Ship it\n---\n# Ship\n",
    );
    const pack = (output: string): string => {
      const dir = join(sandbox.rootDir, output);
      run("pack", "-o", dir);
      const packed = existsSync(join(dir, "plugin.json")) ? dir : join(dir, readdirSync(dir)[0] ?? "");
      return packed;
    };
    expectSpecPackage(pack("synthesized"), { mcp: true });

    const authoredPath = join(sandbox.projectDir, "plugin.json");
    const authored = `${JSON.stringify({ $schema: LEGACY_SCHEMA_URL, name: "guard-pack", version: "1.0.0" }, null, 2)}\n`;
    writeTextFile(authoredPath, authored);
    expectSpecPackage(pack("authored"), { mcp: true });
    // Read compat never rewrites the source file.
    expect(readFileSync(authoredPath, "utf8")).toBe(authored);
  });

  it("the package fixtures in schemas/ are spec-valid", () => {
    const dir = join(repoRoot, "schemas/fixtures");
    // Legacy and missing-$schema fixtures exist on purpose (read compat).
    const names = readdirSync(dir).filter(
      (name) => name.endsWith(".ap.json") && !name.startsWith("legacy-") && name !== "catalog-missing-schema.ap.json",
    );
    expect(names.length).toBeGreaterThan(0);
    for (const name of names) {
      const { files } = readJson(join(dir, name)) as {
        files: Record<string, { content: string; encoding?: string }>;
      };
      for (const document of ["plugin", "mcp"] as const) {
        const entry = files[`${document}.json`];
        if (!entry) continue;
        const text = entry.encoding === "base64" ? Buffer.from(entry.content, "base64").toString("utf8") : entry.content;
        expect(specErrors(document, JSON.parse(text)), `${name} ${document}.json`).toEqual([]);
      }
    }
  });

  it("loads the upstream conformance packages the way the spec asks", () => {
    const validate = (name: string): string =>
      run("plugin", "validate", join(repoRoot, "test/fixtures/agent-plugins-spec/conformance", name));
    const core = validate("agent-plugins-conformance-core");
    expect(core).toContain("skills: conformance-alpha, conformance-beta\n");
    expect(core).not.toContain("skipped");
    const recovery = validate("agent-plugins-conformance-recovery");
    expect(recovery).toContain("skills: conformance-recovery-valid\n");
    expect(recovery).toContain("mcp servers: recovery-valid\n");
    const invalidMcp = validate("agent-plugins-conformance-invalid-mcp");
    expect(invalidMcp).toContain("skills: conformance-invalid-mcp-valid\n");
    expect(invalidMcp).toContain("MCP disabled");
  });
});
