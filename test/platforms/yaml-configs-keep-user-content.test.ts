import { join } from "node:path";
import { describe, expect, it } from "bun:test";
import { parse } from "yaml";
import { DeepSeekHarnessSerializer } from "../../src/platforms/deepseek-harness.ts";
import { GooseSerializer } from "../../src/platforms/goose.ts";
import { cleanupDir, createTempDir, writeTextFile } from "../helpers/fs.ts";
import { makeResource } from "../helpers/resources.ts";

const GOOSE_CONFIG = ".config/goose/config.yaml";
const liveGoose = [
  "# My Goose setup",
  "GOOSE_PROVIDER: anthropic # chosen on purpose",
  "extensions:",
  "  # tools I wrote",
  "  mine:",
  "    type: stdio",
  "    cmd: my-tool",
  "  docs:",
  "    type: stdio",
  "    cmd: user-docs",
  "    args: [--user]",
  "    bundled: true # keep this",
  "    available_tools: [search]",
  "",
].join("\n");

async function gooseApply(live: string, metadata: Record<string, unknown>) {
  const dir = createTempDir("goose-yaml-");
  try {
    writeTextFile(join(dir, GOOSE_CONFIG), live);
    const warnings: unknown[] = [];
    const files = await new GooseSerializer().serialize(
      [makeResource({ type: "mcp_server", name: "docs", metadata })],
      dir,
      { surfaceWarnings: warnings as never },
    );
    return { file: files.find((f) => f.path === GOOSE_CONFIG), warnings };
  } finally {
    cleanupDir(dir);
  }
}

describe("Goose config.yaml keeps what the user wrote", () => {
  it("keeps comments, other keys, other extensions and the extension's own keys", async () => {
    const { file } = await gooseApply(liveGoose, { transport: "stdio", command: "docs-mcp", args: ["serve"] });
    if (!file) throw new Error("Expected config.yaml");
    expect(file.content).toContain("# My Goose setup");
    expect(file.content).toContain("GOOSE_PROVIDER: anthropic # chosen on purpose");
    expect(file.content).toContain("# tools I wrote");
    expect(file.content).toContain("bundled: true # keep this");
    const config = parse(file.content);
    expect(config.extensions.mine).toEqual({ type: "stdio", cmd: "my-tool" });
    expect(config.extensions.docs).toEqual({
      type: "stdio",
      cmd: "docs-mcp",
      args: ["serve"],
      bundled: true,
      available_tools: ["search"],
      name: "docs",
      envs: {},
      env_keys: [],
      enabled: true,
      description: "",
      timeout: 300,
    });
  });

  it("keeps the live command and args when the server does not set them", async () => {
    const { file } = await gooseApply(liveGoose, { transport: "stdio" });
    if (!file) throw new Error("Expected config.yaml");
    const docs = parse(file.content).extensions.docs;
    expect(docs.cmd).toBe("user-docs");
    expect(docs.args).toEqual(["--user"]);
  });

  it("leaves a config.yaml it cannot read unchanged and warns", async () => {
    for (const live of ["extensions: [unclosed\n", "- a list\n- not a mapping\n"]) {
      const { file, warnings } = await gooseApply(live, { transport: "stdio", command: "docs-mcp" });
      expect(file).toBeUndefined();
      expect(warnings).toEqual([expect.objectContaining({ category: "unreadable-config", path: GOOSE_CONFIG })]);
    }
  });
});

describe("DeepSeek Harness YAML keeps the user's comments", () => {
  it("keeps comments in cordis.patch.yml and settings.yaml", async () => {
    const homeDir = createTempDir("dsh-yaml-");
    const previous = process.env.DSH_HOME;
    delete process.env.DSH_HOME;
    try {
      writeTextFile(
        join(homeDir, ".dsh/cordis.patch.yml"),
        "# my patches\n- insert: # memory first\n    - id: user-memory\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: memory # mine\n        transport: stdio\n        command: memory-mcp\n",
      );
      writeTextFile(join(homeDir, ".dsh/settings.yaml"), "# settings\nllm-pi-ai:\n  keep: true # yes\nagent-default-model:\n  model: old\n");
      const files = await new DeepSeekHarnessSerializer().serialize(
        [
          makeResource({ type: "mcp_server", name: "docs", metadata: { transport: "stdio", command: "docs-mcp" } }),
          makeResource({ type: "model_config", name: "default", metadata: { model: "deepseek-chat" } }),
        ],
        homeDir,
        { target: "global" },
      );
      const patch = files.find((f) => f.path.endsWith("cordis.patch.yml"))?.content ?? "";
      expect(patch).toContain("# my patches");
      expect(patch).toContain("- insert: # memory first");
      expect(patch).toContain("serverName: memory # mine");
      expect(JSON.stringify(parse(patch))).toContain("harnesstap-mcp-docs");
      const settings = files.find((f) => f.path.endsWith("settings.yaml"))?.content ?? "";
      expect(settings).toContain("# settings");
      expect(settings).toContain("keep: true # yes");
      expect(parse(settings)["agent-default-model"]).toEqual({ model: "deepseek-chat", provider: "deepseek" });
    } finally {
      if (previous === undefined) delete process.env.DSH_HOME;
      else process.env.DSH_HOME = previous;
      cleanupDir(homeDir);
    }
  });
});
