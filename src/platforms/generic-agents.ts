import { join } from "node:path";
import { BaseSerializer } from "./base-serializer.js";
import { getPlatform } from "./registry.js";
import { serializedAgentDocument } from "../services/agent-bridge.js";
import { buildHooksJson, scanHooksFile } from "../services/hook-serialization.js";
import {
  emitPlainMcpServerEntry,
  parseMcpServersDocument,
} from "../services/mcp-config-bridge.js";
import { overlayJsonPreservingFormat, parseJsonObject, managedKeyShape } from "../services/format-preserving-config.js";
import { isClaudeLocalMcpResource } from "../services/claude-local-mcp.js";
import { resourceHarnessScope } from "../services/harness-scope.js";
import { sourceMatchesManagedPath } from "../services/mcp-target.js";
import {
  emitKiroHookFiles,
  KIRO_HOOKS_PLATFORM_ID,
  scanKiroHooksDir,
} from "../services/kiro-hooks.js";
import type {
  AgentMetadata,
  PlatformDefinition,
  ResourceCreateInput,
  Resource,
  SerializedFile,
  RuleMetadata,
  McpServerMetadata,
  HookMetadata,
  SerializeOptions,
} from "../types.js";

interface GenericSerializedMcpEntry {
  type?: string;
  url?: string;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  headers?: Record<string, string>;
}

/**
 * Harnesses whose MCP file is a shared config the user also edits. HarnessTap
 * merges its servers key by key under `wrapper` and keeps every other key.
 * - Zed `context_servers` in `.zed/settings.json`: https://zed.dev/docs/ai/mcp
 * - Kiro `.kiro/settings/mcp.json`: https://kiro.dev/docs/mcp/configuration/
 * - Droid `.factory/mcp.json`: https://docs.factory.com/cli/configuration/mcp
 */
const SHARED_MCP_FORMATS: Record<
  string,
  { wrapper: string; emit: (metadata: McpServerMetadata) => Record<string, unknown> }
> = {
  zed: {
    wrapper: "context_servers",
    emit: (metadata) => emitPlainMcpServerEntry(metadata),
  },
  kiro: {
    wrapper: "mcpServers",
    emit: (metadata) => emitPlainMcpServerEntry(metadata, { disabledToolsKey: "disabledTools" }),
  },
  droid: {
    wrapper: "mcpServers",
    emit: (metadata) =>
      emitPlainMcpServerEntry(metadata, { typeField: true, disabledToolsKey: "disabledTools" }),
  },
  devin: { wrapper: "mcpServers", emit: (metadata) => devinMcpEntry(metadata) },
  windsurf: { wrapper: "mcpServers", emit: (metadata) => devinMcpEntry(metadata) },
};

/**
 * Devin `mcp_config.json` entry. Remote servers default to Streamable HTTP
 * with an SSE fallback, so only SSE servers name a `transport`.
 * https://docs.devin.ai/cli/extensibility/mcp
 */
function devinMcpEntry(metadata: McpServerMetadata): Record<string, unknown> {
  const entry = emitPlainMcpServerEntry(metadata, { disabledToolsKey: "disabledTools" });
  if ((metadata.transport === "http" || metadata.url) && metadata.http_transport === "sse") {
    entry.transport = "sse";
  }
  return entry;
}

/**
 * MCP files a harness read before its current one. Servers captured there
 * still belong to the harness, so they are scanned and written to its
 * current file.
 * - Windsurf used `~/.codeium/windsurf/mcp_config.json` before Devin Desktop.
 * - Devin CLI kept `mcpServers` in `config.json` before `mcp_config.json`.
 */
const PREVIOUS_MCP_PATHS: Record<string, { project: string[]; global: string[] }> = {
  windsurf: { project: [], global: ["~/.codeium/windsurf/mcp_config.json"] },
  devin: { project: [".devin/config.json"], global: ["~/.config/devin/config.json"] },
};

/**
 * `type` for a remote server in harnesses whose plain `mcpServers` file needs
 * one. Cline treats a remote entry without `type` as legacy SSE:
 * https://docs.cline.bot/mcp/configuring-mcp-servers
 */
function remoteTypeField(
  platformId: string,
  metadata: McpServerMetadata,
): { type?: string } {
  if (platformId !== "cline") return {};
  const sse = metadata.http_transport === "sse" || metadata.connection_type === "sse";
  return { type: sse ? "sse" : "streamableHttp" };
}

/**
 * Harnesses that load commands as skills: each command becomes
 * `<skills>/<name>/SKILL.md` with `name` and `description` frontmatter.
 * - Antigravity: https://antigravity.google/docs/migration/workflows-to-skills
 */
const COMMANDS_AS_SKILLS = new Set(["antigravity"]);

/**
 * Per-harness rule file shape for directory rule paths.
 * - Roo loads `.roo/rules/` files as plain text, so frontmatter would leak
 *   into the prompt: https://roocodeinc.github.io/Roo-Code/features/custom-instructions/
 * - Antigravity discards `.agents/rules/*.md` without a valid `trigger`:
 *   https://antigravity.google/docs/rules
 */
type RuleFileFormat = "paths" | "plain" | "antigravity";
const RULE_FILE_FORMATS: Record<string, RuleFileFormat> = {
  roo: "plain",
  antigravity: "antigravity",
  // Devin Local and Devin CLI use the same `trigger` values:
  // https://docs.devin.ai/cli/extensibility/rules
  windsurf: "antigravity",
  devin: "antigravity",
};

/** Antigravity `trigger` for a HarnessTap rule. */
export function antigravityRuleFrontmatter(
  description: string,
  metadata: RuleMetadata | undefined,
): Record<string, unknown> {
  const globs = metadata?.globs ?? [];
  if (globs.length > 0) {
    return {
      trigger: "glob",
      ...(description ? { description } : {}),
      globs: globs.join(", "),
    };
  }
  if (metadata?.always_apply === false) {
    return description
      ? { trigger: "model_decision", description }
      : { trigger: "manual" };
  }
  return { trigger: "always_on", ...(description ? { description } : {}) };
}

function ruleMetadataFromFrontmatter(data: Record<string, unknown>): RuleMetadata {
  const trigger = typeof data["trigger"] === "string" ? data["trigger"] : undefined;
  if (trigger) {
    const raw = data["globs"] ?? data["glob"];
    const globs = Array.isArray(raw)
      ? raw.map(String)
      : typeof raw === "string"
        ? raw.split(",").map((g) => g.trim()).filter(Boolean)
        : [];
    return { globs, always_apply: trigger === "always_on" };
  }
  const paths = Array.isArray(data["paths"]) ? (data["paths"] as string[]) : [];
  return { globs: paths, always_apply: paths.length === 0 };
}

function resolveGlobalPath(homeRoot: string, configuredPath: string): string {
  return configuredPath.startsWith("~/")
    ? join(homeRoot, configuredPath.slice(2))
    : configuredPath;
}

/**
 * Generic serializer for platforms that follow standard configurations
 * including AGENTS.md, skills, mcp_config.json, rules, and hooks natively.
 */
export class GenericAgentsSerializer extends BaseSerializer {
  readonly platformId: string;
  readonly platform: PlatformDefinition;

  constructor(platformId: string) {
    super();
    this.platformId = platformId;
    const p = getPlatform(platformId);
    if (!p) throw new Error(`${platformId} platform not found in registry`);
    this.platform = p;
  }

  /** Servers captured from a previous MCP file of this harness move to its current one. */
  protected override mcpServersForTarget(
    resources: Resource[],
    targetMcpPath: string | undefined,
  ): Resource[] {
    const selected = new Set(super.mcpServersForTarget(resources, targetMcpPath));
    const previous = PREVIOUS_MCP_PATHS[this.platformId];
    if (!targetMcpPath || !previous) {
      return [...selected];
    }
    const previousPaths = [...previous.project, ...previous.global];
    return resources.filter((resource) =>
      selected.has(resource)
      || (
        resource.type === "mcp_server"
        && !isClaudeLocalMcpResource(resource)
        && resourceHarnessScope(resource).kind !== "subset"
        && previousPaths.some((path) => sourceMatchesManagedPath(resource.source, path))
      ),
    );
  }

  private scanRulesAt(fullPath: string, displayPath: string): ResourceCreateInput[] {
    const resources: ResourceCreateInput[] = [];
    if (displayPath.endsWith("/")) {
      for (const file of this.listDir(fullPath)) {
        if (!file.endsWith(".md") && !file.endsWith(".mdc")) continue;
        const raw = this.readFile(join(fullPath, file));
        if (!raw) continue;
        const parsed = this.tryParseFrontmatter(raw);
        if (!parsed) continue;
        const { data, content } = parsed;
        const metadata = ruleMetadataFromFrontmatter(data);
        resources.push(
          this.makeResource(
            "rule",
            file.replace(/\.md[c]?$/, ""),
            content.trim(),
            `${displayPath}${file}`,
            metadata,
          ),
        );
      }
    } else {
      const content = this.readFile(fullPath);
      if (content) {
        resources.push(
          this.makeResource("rule", "rule", content.trim(), displayPath, {
            globs: [],
            always_apply: true,
          }),
        );
      }
    }
    return resources;
  }

  private scanAgentsAt(fullPath: string, displayPath: string): ResourceCreateInput[] {
    return this.scanAgentFilesAt(fullPath, displayPath, [".md"]);
  }

  private scanHooksAt(fullPath: string, displayPath: string): ResourceCreateInput[] {
    return scanHooksFile(fullPath, displayPath);
  }

  private scanMcpAt(fullPath: string, displayPath: string): ResourceCreateInput[] {
    const resources: ResourceCreateInput[] = [];
    const content = this.readFile(fullPath);
    if (content) {
      try {
        const document: unknown = parseJsonObject(content) ?? JSON.parse(content);
        for (const [name, metadata] of Object.entries(
          parseMcpServersDocument(document),
        )) {
          resources.push(
            this.makeResource("mcp_server", name, "", displayPath, metadata),
          );
        }
      } catch {
        // skip invalid json
      }
    }
    return resources;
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
        this.makeResource("command", name, content, `${sourcePrefix}${file}`),
      );
    }

    return resources;
  }

  async scan(projectRoot: string): Promise<ResourceCreateInput[]> {
    const resources: ResourceCreateInput[] = [];

    // Instructions
    const instructionPath = this.platform.projectPaths.instructions;
    if (instructionPath) {
      const content = this.readFile(join(projectRoot, instructionPath));
      if (content) {
        resources.push(
          this.makeResource(
            "instruction",
            `${this.platformId}-instructions`,
            content,
            instructionPath,
          ),
        );
      }
    }

    // Skills
    const skillsPath = this.platform.projectPaths.skills;
    if (skillsPath) {
      resources.push(...this.scanSkillsDir(projectRoot, skillsPath));
    }
    // Earlier skill locations (Kiro used `.agents/skills/` before `.kiro/skills/`).
    for (const alternate of this.platform.projectPaths.pathAlternates?.skills ?? []) {
      const known = new Set(resources.filter((r) => r.type === "skill").map((r) => r.name));
      resources.push(
        ...this.scanSkillsDir(projectRoot, alternate).filter((r) => !known.has(r.name)),
      );
    }

    // Rules
    const rulesPath = this.platform.projectPaths.rules;
    if (rulesPath) {
      resources.push(
        ...this.scanRulesAt(join(projectRoot, rulesPath), rulesPath),
      );
    }
    const legacyRulesPath = this.platform.projectPaths.legacy_rules;
    if (legacyRulesPath) {
      resources.push(
        ...this.scanRulesAt(
          join(projectRoot, legacyRulesPath),
          legacyRulesPath,
        ),
      );
    }

    // Agents
    const agentsPath = this.platform.projectPaths.agents;
    if (agentsPath) {
      resources.push(
        ...this.scanAgentsAt(join(projectRoot, agentsPath), agentsPath),
      );
    }

    // Commands (markdown workflows / slash prompts)
    const commandsPath = this.platform.projectPaths.commands;
    if (commandsPath && !COMMANDS_AS_SKILLS.has(this.platformId)) {
      resources.push(...this.scanCommandsAt(projectRoot, commandsPath));
    }
    for (const alternate of this.platform.projectPaths.pathAlternates?.commands ?? []) {
      resources.push(...this.scanCommandsAt(projectRoot, alternate));
    }

    // Hooks
    const hooksPath = this.platform.projectPaths.hooks;
    if (hooksPath && this.platformId === KIRO_HOOKS_PLATFORM_ID) {
      resources.push(...scanKiroHooksDir(join(projectRoot, hooksPath), hooksPath));
    } else if (hooksPath) {
      resources.push(
        ...this.scanHooksAt(join(projectRoot, hooksPath), hooksPath),
      );
    }

    // MCP
    const mcpPath = this.platform.projectPaths.mcp;
    if (mcpPath) {
      resources.push(...this.scanMcpAt(join(projectRoot, mcpPath), mcpPath));
    }
    for (const previous of PREVIOUS_MCP_PATHS[this.platformId]?.project ?? []) {
      const known = new Set(resources.filter((r) => r.type === "mcp_server").map((r) => r.name));
      resources.push(
        ...this.scanMcpAt(join(projectRoot, previous), previous).filter((r) => !known.has(r.name)),
      );
    }

    return resources;
  }

  async scanGlobal(homeRoot: string): Promise<ResourceCreateInput[]> {
    const resources: ResourceCreateInput[] = [];

    const instructionPath = this.platform.globalPaths.instructions;
    if (instructionPath) {
      const content = this.readFile(
        resolveGlobalPath(homeRoot, instructionPath),
      );
      if (content) {
        resources.push(
          this.makeResource(
            "instruction",
            `${this.platformId}-instructions`,
            content,
            instructionPath,
          ),
        );
      }
    }

    const skillsPath = this.platform.globalPaths.skills;
    if (skillsPath) {
      resources.push(
        ...this.scanSkillsDirAt(
          resolveGlobalPath(homeRoot, skillsPath),
          skillsPath.replace(/\/$/, ""),
        ),
      );
    }
    for (const alternate of this.platform.globalPaths.pathAlternates?.skills ?? []) {
      const known = new Set(resources.filter((r) => r.type === "skill").map((r) => r.name));
      resources.push(
        ...this.scanSkillsDirAt(
          resolveGlobalPath(homeRoot, alternate),
          alternate.replace(/\/$/, ""),
        ).filter((r) => !known.has(r.name)),
      );
    }

    const rulesPath = this.platform.globalPaths.rules;
    if (rulesPath) {
      resources.push(
        ...this.scanRulesAt(
          resolveGlobalPath(homeRoot, rulesPath),
          rulesPath,
        ),
      );
    }

    const agentsPath = this.platform.globalPaths.agents;
    if (agentsPath) {
      resources.push(
        ...this.scanAgentsAt(
          resolveGlobalPath(homeRoot, agentsPath),
          agentsPath,
        ),
      );
    }

    const globalCommandDirs = [
      ...(COMMANDS_AS_SKILLS.has(this.platformId) ? [] : [this.platform.globalPaths.commands]),
      ...(this.platform.globalPaths.pathAlternates?.commands ?? []),
    ];
    for (const commandsPath of globalCommandDirs) {
      if (!commandsPath) continue;
      const resolved = resolveGlobalPath(homeRoot, commandsPath);
      const displayPath = commandsPath.endsWith("/")
        ? commandsPath
        : `${commandsPath}/`;
      for (const file of this.listDir(resolved)) {
        if (!file.endsWith(".md")) continue;
        const content = this.readFile(join(resolved, file));
        if (!content) continue;
        resources.push(
          this.makeResource(
            "command",
            file.replace(/\.md$/, ""),
            content,
            `${displayPath}${file}`,
          ),
        );
      }
    }

    const hooksPath = this.platform.globalPaths.hooks;
    if (hooksPath && this.platformId === KIRO_HOOKS_PLATFORM_ID) {
      resources.push(...scanKiroHooksDir(resolveGlobalPath(homeRoot, hooksPath), hooksPath));
    } else if (hooksPath) {
      resources.push(
        ...this.scanHooksAt(
          resolveGlobalPath(homeRoot, hooksPath),
          hooksPath,
        ),
      );
    }

    const mcpPath = this.platform.globalPaths.mcp ?? this.platform.globalPaths.settings;
    if (mcpPath) {
      resources.push(
        ...this.scanMcpAt(resolveGlobalPath(homeRoot, mcpPath), mcpPath),
      );
    }
    for (const previous of PREVIOUS_MCP_PATHS[this.platformId]?.global ?? []) {
      const known = new Set(resources.filter((r) => r.type === "mcp_server").map((r) => r.name));
      resources.push(
        ...this.scanMcpAt(resolveGlobalPath(homeRoot, previous), previous)
          .filter((r) => !known.has(r.name)),
      );
    }

    return resources;
  }

  private ruleFileContent(
    format: RuleFileFormat,
    r: Resource,
    md: RuleMetadata | undefined,
  ): string {
    if (format === "plain") {
      const globs = md?.globs ?? [];
      const scope = globs.length > 0 ? `Applies to files matching: ${globs.join(", ")}\n\n` : "";
      return `${scope}${r.content}`;
    }
    if (format === "antigravity") {
      return this.emitFrontmatter(
        antigravityRuleFrontmatter(r.description || `Rule ${r.name}`, md),
        r.content,
      );
    }
    const fm: Record<string, unknown> = {
      description: r.description || `Rule ${r.name}`,
    };
    if (md?.globs && md.globs.length > 0) {
      fm["paths"] = md.globs;
    }
    return this.emitFrontmatter(fm, r.content);
  }

  private commandSkillContent(r: Resource): string {
    const parsed = this.tryParseFrontmatter(r.content);
    const body = parsed ? parsed.content : r.content;
    const fromFrontmatter =
      parsed && typeof parsed.data["description"] === "string"
        ? (parsed.data["description"] as string)
        : "";
    const description = r.description || fromFrontmatter || `Command ${r.name}`;
    return this.emitFrontmatter({ name: r.name, description }, body.replace(/^\n+/, ""));
  }

  async serialize(
    resources: Resource[],
    projectRoot: string,
    options: SerializeOptions = {},
  ): Promise<SerializedFile[]> {
    const files: SerializedFile[] = [];
    const target = options.target ?? "project";
    const targetPaths = this.getTargetPaths(target);
    const skillsPath =
      this.toTargetRelativePath(targetPaths.skills, target) ??
      (target === "project" ? ".agents/skills/" : undefined);
    const rulesPath = this.toTargetRelativePath(targetPaths.rules, target);
    const mcpPath = this.toTargetRelativePath(
      target === "global" ? targetPaths.mcp ?? targetPaths.settings : targetPaths.mcp,
      target,
    );
    const agentsPath = this.toTargetRelativePath(targetPaths.agents, target);
    const hooksPath = this.toTargetRelativePath(targetPaths.hooks, target);
    const commandsPath = this.toTargetRelativePath(targetPaths.commands, target);
    const instructionPath =
      this.toTargetRelativePath(targetPaths.instructions, target) ??
      (target === "project" ? "AGENTS.md" : undefined);

    // Instructions
    const instructions = resources.filter((r) => r.type === "instruction");
    // Only embed rules into AGENTS.md if there is natively no rules feature support
    const rules = resources.filter((r) => r.type === "rule");

    if ((instructions.length > 0 || (!rulesPath && rules.length > 0)) && instructionPath) {
      const parts: string[] = [];
      for (const r of instructions) parts.push(r.content);
      if (!rulesPath) {
        for (const r of rules) parts.push(`## ${r.name}\n\n${r.content}`);
      }
      files.push({
        path: instructionPath,
        content: parts.join("\n\n"),
      });
    }

    // Rules native files
    if (rulesPath && rules.length > 0) {
      if (rulesPath.endsWith("/")) {
        const format = RULE_FILE_FORMATS[this.platformId] ?? "paths";
        for (const r of rules) {
          const md = r.metadata as RuleMetadata | undefined;
          files.push({
            path: `${rulesPath}${r.name}.md`,
            content: this.ruleFileContent(format, r, md),
          });
        }
      } else {
        const parts: string[] = [];
        for (const r of rules) parts.push(`## ${r.name}\n\n${r.content}`);
        files.push({ path: rulesPath, content: parts.join("\n\n") });
      }
    }

    // Agents
    const agents = resources.filter((r) => r.type === "agent");
    if (agentsPath && agents.length > 0 && agentsPath.endsWith("/")) {
      for (const r of agents) {
        files.push({
          path: `${agentsPath}${r.name}.md`,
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

    // Commands / workflows
    const commands = resources.filter((r) => r.type === "command");
    if (commandsPath && commands.length > 0) {
      const commandPrefix = commandsPath.endsWith("/")
        ? commandsPath
        : `${commandsPath}/`;
      const skillNames = new Set(
        resources.filter((r) => r.type === "skill").map((r) => r.name),
      );
      for (const r of commands) {
        if (COMMANDS_AS_SKILLS.has(this.platformId)) {
          // A real skill of the same name owns the folder.
          if (skillNames.has(r.name)) continue;
          files.push({
            path: `${commandPrefix}${r.name}/SKILL.md`,
            content: this.commandSkillContent(r),
          });
          continue;
        }
        files.push({
          path: `${commandPrefix}${r.name}.md`,
          content: r.content,
        });
      }
    }

    // Hooks
    const hooks = resources.filter((r) => r.type === "hook");
    if (hooksPath && hooks.length > 0 && this.platformId === KIRO_HOOKS_PLATFORM_ID) {
      files.push(
        ...emitKiroHookFiles(
          hooks.map((r) => ({ ...(r.metadata as HookMetadata), name: r.name })),
          hooksPath,
        ),
      );
    } else if (hooksPath && hooks.length > 0) {
      // `hooks.json` may hold the user's own hooks: merge event by event.
      const built: Record<string, unknown> = {
        ...buildHooksJson(
          hooks.map((r) => ({
            ...(r.metadata as HookMetadata),
            name: r.name,
          })),
          { version: 1 },
        ),
      };
      this.pushHooksConfigFile(
        files,
        hooksPath,
        this.readFile(join(projectRoot, hooksPath)),
        built as unknown as Record<string, unknown>,
        options,
      );
    }

    // Skills
    const skills = resources.filter((r) => r.type === "skill");
    const instructionOnlySkills =
      this.platform.skillEmission === "instruction-only";
    const instructionOnlySink = Boolean(rulesPath || instructionPath);

    if (instructionOnlySkills && instructionOnlySink && rulesPath && skills.length > 0) {
      if (rulesPath.endsWith("/")) {
        for (const r of skills) {
          const fm: Record<string, unknown> = {
            description: r.description || `Skill ${r.name}`,
          };
          files.push({
            path: `${rulesPath}${r.name}.md`,
            content: this.emitFrontmatter(fm, r.content),
          });
        }
      } else {
        const parts: string[] = [];
        for (const r of skills) {
          parts.push(`## ${r.name}\n\n${r.content}`);
        }
        files.push({ path: rulesPath, content: parts.join("\n\n") });
      }
    } else if (
      skillsPath &&
      (!instructionOnlySkills || !instructionOnlySink) &&
      skills.length > 0
    ) {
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

    // MCP
    // A harness without MCP support (Aider) has no MCP file: its settings
    // path is its own config.
    const mcpServers = this.platform.supports.has("mcp")
      ? this.mcpServersForTarget(resources, mcpPath)
      : [];
    const sharedMcpFormat = SHARED_MCP_FORMATS[this.platformId];
    if (mcpPath && mcpServers.length > 0 && sharedMcpFormat) {
      const servers: Record<string, Record<string, unknown>> = {};
      for (const r of mcpServers) {
        const meta = r.metadata as McpServerMetadata;
        if (!meta) continue;
        servers[r.name] = sharedMcpFormat.emit(meta);
      }
      const stale = this.withoutStaleServerFields(
        mcpPath,
        this.readFile(join(projectRoot, mcpPath)),
        "json",
        sharedMcpFormat.wrapper,
        servers,
        options,
      );
      this.pushSharedConfigFile(
        files,
        mcpPath,
        () => overlayJsonPreservingFormat(
          stale.existing,
          { [sharedMcpFormat.wrapper]: servers },
          { mergeObjectKeys: [sharedMcpFormat.wrapper] },
        ),
        options,
        managedKeyShape({ [sharedMcpFormat.wrapper]: servers }, [sharedMcpFormat.wrapper]),
        stale.recorded,
      );
    } else if (mcpPath && mcpServers.length > 0) {
      // The MCP file is the user's too: merge server by server, and set only
      // the fields the server has so a live value HarnessTap does not set stays.
      const servers: Record<string, GenericSerializedMcpEntry> = {};
      for (const r of mcpServers) {
        const meta = r.metadata as McpServerMetadata;
        if (!meta) continue;
        if (meta.transport === "http") {
          servers[r.name] = {
            ...remoteTypeField(this.platformId, meta),
            ...(meta.url !== undefined ? { url: meta.url } : {}),
            ...(meta.headers && Object.keys(meta.headers).length > 0
              ? { headers: meta.headers }
              : {}),
          };
        } else {
          servers[r.name] = {
            ...(meta.command !== undefined ? { command: meta.command } : {}),
            ...(meta.args !== undefined ? { args: meta.args } : {}),
            ...(meta.env !== undefined ? { env: meta.env } : {}),
          };
        }
      }
      const stale = this.withoutStaleServerFields(
        mcpPath,
        this.readFile(join(projectRoot, mcpPath)),
        "json",
        "mcpServers",
        servers,
        options,
      );
      this.pushSharedConfigFile(
        files,
        mcpPath,
        () => overlayJsonPreservingFormat(
          stale.existing,
          { mcpServers: servers },
          { mergeObjectKeys: ["mcpServers"] },
        ),
        options,
        managedKeyShape({ mcpServers: servers }, ["mcpServers"]),
        stale.recorded,
      );
    }

    return files;
  }
}
