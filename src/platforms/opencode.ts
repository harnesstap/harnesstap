import { join } from "node:path";
import { BaseSerializer } from "./base-serializer.js";
import { getPlatform } from "./registry.js";
import { overlayJsonPreservingFormat, managedKeyShape } from "../services/format-preserving-config.js";
import { serializedAgentDocument } from "../services/agent-bridge.js";
import { filterInstructionsForTargetPath } from "../services/instruction-target.js";
import type {
  AgentMetadata,
  PlatformDefinition,
  ResourceCreateInput,
  Resource,
  SerializedFile,
  McpServerMetadata,
  SerializeOptions,
  SerializerTarget,
} from "../types.js";

interface OpenCodeMcpConfigEntry {
  type?: string;
  command?: string | string[];
  url?: string;
  environment?: Record<string, string>;
  env?: Record<string, string>;
  headers?: Record<string, string>;
  enabled?: boolean;
}

interface OpenCodeConfig {
  mcp?: Record<string, OpenCodeMcpConfigEntry>;
}

interface OpenCodeSerializedMcpEntry {
  type: "remote" | "local";
  enabled: boolean;
  url?: string;
  headers?: Record<string, string>;
  command?: string | string[];
  environment?: Record<string, string>;
}

/** Claude-compat project tree; kept off pathAlternates so Claude Code detection stays unique. */
const PROJECT_SKILL_COMPAT = [".claude/skills/"] as const;

export class OpenCodeSerializer extends BaseSerializer {
  readonly platformId = "opencode";
  readonly platform: PlatformDefinition;

  constructor() {
    super();
    const p = getPlatform("opencode");
    if (!p) throw new Error("opencode platform not found in registry");
    this.platform = p;
  }

  private scanCommandsAt(
    projectRoot: string,
    relativeDir: string,
  ): ResourceCreateInput[] {
    const resources: ResourceCreateInput[] = [];
    const commandsDir = join(projectRoot, relativeDir);
    const sourcePrefix = relativeDir.endsWith("/")
      ? relativeDir
      : `${relativeDir}/`;

    for (const file of this.listDir(commandsDir)) {
      if (!file.endsWith(".md")) continue;
      const content = this.readFile(join(commandsDir, file));
      if (!content) continue;
      const name = file.replace(/\.md$/, "");
      resources.push(
        this.makeResource(
          "command",
          name,
          content,
          `${sourcePrefix}${file}`,
        ),
      );
    }

    return resources;
  }

  /** Home-relative OpenCode paths must not leak into a project tree. */
  private projectOpenCodePath(path: string, target: SerializerTarget): string {
    if (target === "project" && path.startsWith(".config/opencode/")) {
      return `.opencode/${path.slice(".config/opencode/".length)}`;
    }
    return path;
  }

  private commandOutputPath(
    resource: Resource,
    defaultCommandsPath: string,
    target: SerializerTarget,
  ): string {
    if (resource.source.includes(".opencode/command/")) {
      return `.opencode/command/${resource.name}.md`;
    }
    if (resource.source.includes(".opencode/commands/")) {
      return `.opencode/commands/${resource.name}.md`;
    }
    if (resource.source.includes("/opencode/command/")) {
      return this.projectOpenCodePath(
        `.config/opencode/command/${resource.name}.md`,
        target,
      );
    }
    return `${defaultCommandsPath}${resource.name}.md`;
  }

  private agentOutputPath(
    resource: Resource,
    defaultAgentsPath: string,
    target: SerializerTarget,
  ): string {
    if (resource.source.includes(".opencode/agent/")) {
      return `.opencode/agent/${resource.name}.md`;
    }
    if (resource.source.includes(".opencode/agents/")) {
      return `.opencode/agents/${resource.name}.md`;
    }
    if (resource.source.includes("/opencode/agent/")) {
      return this.projectOpenCodePath(
        `.config/opencode/agent/${resource.name}.md`,
        target,
      );
    }
    return `${defaultAgentsPath}${resource.name}.md`;
  }

  async scan(projectRoot: string): Promise<ResourceCreateInput[]> {
    const resources: ResourceCreateInput[] = [];

    // 1. Instructions: AGENTS.md
    const agentsMd = this.readFile(join(projectRoot, "AGENTS.md"));
    if (agentsMd) {
      resources.push(
        this.makeResource(
          "instruction",
          "opencode-instructions",
          agentsMd,
          "AGENTS.md",
        ),
      );
    }

    // 2. Skills: native `.opencode/skills/` then OpenCode compat trees
    const seenSkillNames = new Set<string>();
    this.appendUniqueSkills(
      resources,
      seenSkillNames,
      this.scanSkillsDir(
        projectRoot,
        this.platform.projectPaths.skills ?? ".opencode/skills/",
      ),
    );
    for (const alternate of this.platform.projectPaths.pathAlternates?.skills ?? []) {
      this.appendUniqueSkills(
        resources,
        seenSkillNames,
        this.scanSkillsDir(projectRoot, alternate),
      );
    }
    for (const compatDir of PROJECT_SKILL_COMPAT) {
      this.appendUniqueSkills(
        resources,
        seenSkillNames,
        this.scanSkillsDir(projectRoot, compatDir),
      );
    }

    // 2.1 Agents: .opencode/agents/ and .opencode/agent/
    const seenAgentNames = new Set<string>();
    for (const agentsDir of [
      this.platform.projectPaths.agents ?? ".opencode/agents/",
      ...(this.platform.projectPaths.pathAlternates?.agents ?? []),
    ]) {
      const prefix = agentsDir.endsWith("/") ? agentsDir : `${agentsDir}/`;
      for (const resource of this.scanAgentFilesAt(
        join(projectRoot, agentsDir),
        prefix,
        [".md"],
      )) {
        if (seenAgentNames.has(resource.name)) continue;
        seenAgentNames.add(resource.name);
        resources.push(resource);
      }
    }

    // 2.2 Commands: .opencode/commands/ and .opencode/command/
    for (const commandsDir of [".opencode/commands", ".opencode/command"]) {
      resources.push(...this.scanCommandsAt(projectRoot, commandsDir));
    }

    // 3. MCP servers: opencode.json
    const configPath = join(projectRoot, "opencode.json");
    const configContent = this.readFile(configPath);
    if (configContent) {
      try {
        const config = JSON.parse(configContent) as OpenCodeConfig;
        if (config.mcp) {
          for (const [name, mcp] of Object.entries(config.mcp)) {
            const metadata: McpServerMetadata & { enabled?: boolean } = {
              transport: mcp.type === "remote" ? "http" : "stdio",
              command: Array.isArray(mcp.command) ? mcp.command[0] : mcp.command,
              args: Array.isArray(mcp.command) ? mcp.command.slice(1) : undefined,
              url: mcp.url,
              env: mcp.environment || mcp.env,
              ...(mcp.headers !== undefined ? { headers: mcp.headers } : {}),
              ...(typeof mcp.enabled === "boolean" ? { enabled: mcp.enabled } : {}),
            };
            resources.push(
              this.makeResource(
                "mcp_server",
                name,
                "",
                "opencode.json",
                metadata,
              ),
            );
          }
        }
      } catch {
        // ignore invalid JSON
      }
    }

    return resources;
  }

  async scanGlobal(homeRoot: string): Promise<ResourceCreateInput[]> {
    const resources: ResourceCreateInput[] = [];

    const seenSkillNames = new Set<string>();
    const globalSkills = this.platform.globalPaths.skills ?? "~/.config/opencode/skills/";
    this.appendUniqueSkills(
      resources,
      seenSkillNames,
      this.scanSkillsDirAt(
        this.resolveHomePath(homeRoot, globalSkills),
        globalSkills.replace(/\/$/, ""),
      ),
    );
    for (const alternate of this.platform.globalPaths.pathAlternates?.skills ?? []) {
      this.appendUniqueSkills(
        resources,
        seenSkillNames,
        this.scanSkillsDirAt(
          this.resolveHomePath(homeRoot, alternate),
          alternate.replace(/\/$/, ""),
        ),
      );
    }
    for (const related of this.platform.relatedLocations ?? []) {
      if (!related.surfaces.includes("skills")) continue;
      this.appendUniqueSkills(
        resources,
        seenSkillNames,
        this.scanSkillsDirAt(
          this.resolveHomePath(homeRoot, related.path),
          related.path.replace(/\/$/, ""),
        ),
      );
    }

    const seenAgentNames = new Set<string>();
    for (const agentsDir of [
      this.platform.globalPaths.agents ?? "~/.config/opencode/agents/",
      ...(this.platform.globalPaths.pathAlternates?.agents ?? []),
    ]) {
      const prefix = agentsDir.endsWith("/") ? agentsDir : `${agentsDir}/`;
      for (const resource of this.scanAgentFilesAt(
        this.resolveHomePath(homeRoot, agentsDir),
        prefix,
        [".md"],
      )) {
        if (seenAgentNames.has(resource.name)) continue;
        seenAgentNames.add(resource.name);
        resources.push(resource);
      }
    }

    const seenCommandNames = new Set<string>();
    for (const commandsDir of [
      this.platform.globalPaths.commands ?? "~/.config/opencode/commands/",
      ...(this.platform.globalPaths.pathAlternates?.commands ?? []),
    ]) {
      const prefix = commandsDir.endsWith("/") ? commandsDir : `${commandsDir}/`;
      for (const file of this.listDir(this.resolveHomePath(homeRoot, commandsDir))) {
        if (!file.endsWith(".md")) continue;
        const content = this.readFile(
          join(this.resolveHomePath(homeRoot, commandsDir), file),
        );
        if (!content) continue;
        const name = file.replace(/\.md$/, "");
        if (seenCommandNames.has(name)) continue;
        seenCommandNames.add(name);
        resources.push(
          this.makeResource("command", name, content, `${prefix}${file}`),
        );
      }
    }

    for (const related of this.platform.relatedLocations ?? []) {
      if (!related.surfaces.includes("instructions")) continue;
      const content = this.readFile(this.resolveHomePath(homeRoot, related.path));
      if (!content) continue;
      resources.push(
        this.makeResource("instruction", "agents-instructions", content, related.path),
      );
    }

    // Global config
    const configPath = join(homeRoot, ".config", "opencode", "opencode.json");
    const configContent = this.readFile(configPath);
    if (configContent) {
      try {
        const config = JSON.parse(configContent) as OpenCodeConfig;
        if (config.mcp) {
          for (const [name, mcp] of Object.entries(config.mcp)) {
            const metadata: McpServerMetadata & { enabled?: boolean } = {
              transport: mcp.type === "remote" ? "http" : "stdio",
              command: Array.isArray(mcp.command) ? mcp.command[0] : mcp.command,
              args: Array.isArray(mcp.command) ? mcp.command.slice(1) : undefined,
              url: mcp.url,
              env: mcp.environment || mcp.env,
              ...(mcp.headers !== undefined ? { headers: mcp.headers } : {}),
              ...(typeof mcp.enabled === "boolean" ? { enabled: mcp.enabled } : {}),
            };
            resources.push(
              this.makeResource(
                "mcp_server",
                name,
                "",
                "~/.config/opencode/opencode.json",
                metadata,
              ),
            );
          }
        }
      } catch {
        // ignore invalid JSON
      }
    }

    return resources;
  }

  async serialize(
    resources: Resource[],
    projectRoot: string,
    options: SerializeOptions = {},
  ): Promise<SerializedFile[]> {
    const files: SerializedFile[] = [];
    const target = options.target ?? "project";
    const targetPaths = this.getTargetPaths(target);
    const instructionsPath =
      this.toTargetRelativePath(targetPaths.instructions, target) ??
      (target === "project" ? "AGENTS.md" : undefined);
    const skillsPath = this.toTargetRelativePath(targetPaths.skills, target);
    const mcpPath = this.toTargetRelativePath(
      target === "global" ? targetPaths.settings : targetPaths.mcp,
      target,
    );
    const agentsPath = this.toTargetRelativePath(targetPaths.agents, target);
    const commandsPath = this.toTargetRelativePath(targetPaths.commands, target);

    // Group by type
    const instructions = filterInstructionsForTargetPath(
      resources,
      instructionsPath ? [instructionsPath, "AGENTS.md"] : ["AGENTS.md"],
    );
    const skills = resources.filter((r) => r.type === "skill");
    const mcps = this.mcpServersForTarget(resources, mcpPath);
    const agents = resources.filter((r) => r.type === "agent");
    const commands = resources.filter((r) => r.type === "command");

    // AGENTS.md
    if (instructions.length > 0 && instructionsPath) {
      files.push({
        path: instructionsPath,
        content: instructions.map((r) => r.content).join("\n\n"),
      });
    }

    // .opencode/skills/
    if (skillsPath) {
      for (const r of skills) {
        files.push(
          ...this.emitSkillWithAuxiliary(
            r,
            `${skillsPath}${r.name}/SKILL.md`,
            options,
          ),
        );
      }
    }

    // .opencode/agents/ or .opencode/agent/
    if (agentsPath) {
      for (const r of agents) {
        files.push({
          path: this.agentOutputPath(r, agentsPath, target),
          content: serializedAgentDocument(
            {
              name: r.name,
              description: r.description,
              content: r.content,
              metadata: r.metadata as AgentMetadata,
            },
            "generic",
          ),
        });
      }
    }

    // .opencode/commands/ or .opencode/command/
    if (commandsPath) {
      for (const r of commands) {
        files.push({
          path: this.commandOutputPath(r, commandsPath, target),
          content: r.content,
        });
      }
    }

    // opencode.json
    if (mcps.length > 0 && mcpPath) {
      const mcpConfig: Record<string, OpenCodeSerializedMcpEntry> = {};
      for (const r of mcps) {
        const meta = r.metadata as McpServerMetadata & { enabled?: unknown };
        // A server the user turned off stays off.
        const enabled = typeof meta.enabled === "boolean" ? meta.enabled : true;
        if (meta.transport === "http" || meta.url) {
          // A field the resource does not set is not HarnessTap's: the live value stays.
          mcpConfig[r.name] = {
            type: "remote",
            ...(meta.url !== undefined ? { url: meta.url } : {}),
            ...(meta.headers && Object.keys(meta.headers).length > 0 ? { headers: meta.headers } : {}),
            enabled,
          };
        } else {
          const command = meta.command ? [meta.command] : [];
          if (meta.args) command.push(...meta.args);
          mcpConfig[r.name] = {
            type: "local",
            ...(command.length > 0 ? { command: command.length === 1 ? command[0] : command } : {}),
            ...(meta.env !== undefined ? { environment: meta.env } : {}),
            enabled,
          };
        }
      }
      const stale = this.withoutStaleServerFields(
        mcpPath,
        this.readFile(join(projectRoot, mcpPath)),
        "json",
        "mcp",
        mcpConfig,
        options, ["command"],
      );
      this.pushSharedConfigFile(
        files,
        mcpPath,
        () => overlayJsonPreservingFormat(
          stale.existing,
          {
            $schema: "https://opencode.ai/config.json",
            mcp: mcpConfig,
          },
          { mergeObjectKeys: ["mcp"] },
        ),
        options,
        managedKeyShape({ $schema: "https://opencode.ai/config.json", mcp: mcpConfig }, ["mcp"]),
        stale.recorded,
      );
    }

    return files;
  }
}
