import { readFileSync, existsSync, readdirSync, statSync } from "../services/status-fs.js";
import { dirname, join, relative, sep } from "node:path";
import matter from "gray-matter";
import { parseFrontmatter } from "../utils/frontmatter.js";
import { normalizeAgentInput } from "../services/agent-bridge.js";
import { mergeSkillMarkdown } from "../services/merge-skill-markdown.js";
import { emitSkillAuxiliaryFiles, skillMetadataFromDir } from "../services/skill-auxiliary.js";
import { scanSkillCommandMetadataResources } from "../services/skill-command-metadata.js";
import { filterMcpServersForTargetPath } from "../services/mcp-target.js";
import {
  UneditableConfigError,
  UnparseableConfigError,
  managedKeyShape,
  overlayJsonPreservingFormat,
  uneditableConfigWarning,
  unreadableConfigWarning,
} from "../services/format-preserving-config.js";
import {
  dropStaleServerFields,
  liveJsonSection,
  mergeManagedLists,
} from "../services/managed-entries.js";
import type {
  PlatformSerializer,
  Resource,
  ResourceCreateInput,
  ResourceMetadata,
  SerializedFile,
  PlatformDefinition,
  ResourceType,
  PlatformPaths,
  SerializerTarget,
  SerializeOptions,
  ManagedEntryRecord,
  ManagedKeyShape,
} from "../types.js";

/**
 * Base class for platform serializers.
 * Provides common filesystem helpers: subclasses implement scan() and serialize().
 */
export abstract class BaseSerializer implements PlatformSerializer {
  abstract readonly platformId: string;
  abstract readonly platform: PlatformDefinition;

  abstract scan(projectRoot: string): Promise<ResourceCreateInput[]>;
  async scanGlobal(homeRoot: string): Promise<ResourceCreateInput[]> {
    return this.scan(homeRoot);
  }

  abstract serialize(
    resources: Resource[],
    projectRoot: string,
    options?: SerializeOptions,
  ): Promise<SerializedFile[]>;

  // ── Filesystem helpers ──────────────────────────────────────────────

  protected readFile(filePath: string): string | undefined {
    try {
      return readFileSync(filePath, "utf-8");
    } catch {
      return undefined;
    }
  }

  protected fileExists(filePath: string): boolean {
    return existsSync(filePath);
  }

  protected listDir(dirPath: string): string[] {
    try {
      return readdirSync(dirPath);
    } catch {
      return [];
    }
  }

  protected isDirectory(filePath: string): boolean {
    try {
      return statSync(filePath).isDirectory();
    } catch {
      return false;
    }
  }

  protected relativePath(projectRoot: string, filePath: string): string {
    return relative(projectRoot, filePath);
  }

  protected resolveHomePath(homeRoot: string, configuredPath: string): string {
    return configuredPath.startsWith("~/")
      ? join(homeRoot, configuredPath.slice(2))
      : join(homeRoot, configuredPath);
  }

  protected getTargetPaths(target: SerializerTarget = "project"): PlatformPaths {
    return target === "global" ? this.platform.globalPaths : this.platform.projectPaths;
  }

  /** MCP servers that belong on this harness MCP path (path-matched + portable). */
  protected mcpServersForTarget(
    resources: Resource[],
    targetMcpPath: string | undefined,
  ): Resource[] {
    return filterMcpServersForTargetPath(
      resources,
      targetMcpPath,
      "",
      this.platformId,
    );
  }

  protected toTargetRelativePath(
    configuredPath: string | undefined,
    target: SerializerTarget = "project",
  ): string | undefined {
    if (!configuredPath) return undefined;
    if (target === "global" && configuredPath.startsWith("~/")) {
      return configuredPath.slice(2);
    }
    return configuredPath;
  }

  protected prefixedRelativePath(
    rootPath: string,
    filePath: string,
    prefix: string,
  ): string {
    const relativePath = relative(rootPath, filePath).split(sep).join("/");
    const normalizedPrefix = prefix.replace(/\/$/, "");

    if (!relativePath) return normalizedPrefix;
    return `${normalizedPrefix}/${relativePath}`;
  }

  // ── Frontmatter helpers ─────────────────────────────────────────────

  protected parseFrontmatter(content: string): {
    data: Record<string, unknown>;
    content: string;
  } {
    const parsed = parseFrontmatter(content);
    return {
      data: parsed.data as Record<string, unknown>,
      content: parsed.content,
    };
  }

  protected tryParseFrontmatter(content: string):
    | {
        data: Record<string, unknown>;
        content: string;
      }
    | undefined {
    try {
      const parsed = this.parseFrontmatter(content);

      // gray-matter can return the original content unchanged when a file starts
      // with malformed frontmatter. Treat that as an invalid parse so scanners
      // skip the broken resource instead of importing raw frontmatter text.
      if (content.startsWith("---") && parsed.content === content) {
        return undefined;
      }

      return parsed;
    } catch {
      return undefined;
    }
  }

  protected emitFrontmatter(
    data: Record<string, unknown>,
    content: string,
  ): string {
    // Only emit frontmatter if there are non-empty fields
    const nonEmpty = Object.entries(data).filter(
      ([, v]) => v !== undefined && v !== null && v !== "",
    );
    if (nonEmpty.length === 0) return content;
    return matter.stringify(content, Object.fromEntries(nonEmpty));
  }

  // ── Resource builder helpers ────────────────────────────────────────

  protected makeResource(
    type: ResourceType,
    name: string,
    content: string,
    source: string,
    metadata: ResourceMetadata = {},
    description = "",
  ): ResourceCreateInput {
    return { type, name, description, content, metadata, source };
  }

  protected scanAgentFilesAt(
    fullPath: string,
    displayPath: string,
    extensions: string[],
  ): ResourceCreateInput[] {
    const resources: ResourceCreateInput[] = [];
    if (!displayPath.endsWith("/")) return resources;

    for (const file of this.listDir(fullPath)) {
      if (!extensions.some((ext) => file.endsWith(ext))) continue;
      const raw = this.readFile(join(fullPath, file));
      if (!raw) continue;
      const source = `${displayPath}${file}`;
      const fallbackName = file.replace(/\.(agent\.)?(md|toml)$/, "");
      const normalized = normalizeAgentInput({
        name: fallbackName,
        content: raw,
        source,
      });
      if (normalized) {
        resources.push(
          this.makeResource(
            "agent",
            normalized.name,
            raw,
            source,
            normalized.metadata,
            normalized.description,
          ),
        );
        continue;
      }
      resources.push(this.makeResource("agent", fallbackName, raw, source));
    }

    return resources;
  }

  protected scanSkillsDir(
    projectRoot: string,
    skillsDir: string,
  ): ResourceCreateInput[] {
    const fullPath = join(projectRoot, skillsDir);
    const sourcePrefix = skillsDir.replace(/\/$/, "");
    const resources = this.scanSkillsDirAt(fullPath, sourcePrefix);

    if (!this.isDirectory(fullPath)) {
      return resources;
    }

    for (const entry of this.listDir(fullPath)) {
      const entryPath = join(fullPath, entry);
      const skillMd = join(entryPath, "SKILL.md");
      if (!this.isDirectory(entryPath) || !this.fileExists(skillMd)) continue;

      const raw = this.readFile(skillMd);
      if (!raw) continue;

      const parsed = this.tryParseFrontmatter(raw);
      if (!parsed) continue;

      const skillName = (parsed.data["name"] as string) || entry;
      resources.push(
        ...scanSkillCommandMetadataResources({
          skillDir: entryPath,
          skillName,
          rootPath: projectRoot,
          relativePath: (rootPath, filePath) =>
            relative(rootPath, filePath).split(sep).join("/"),
        }),
      );
    }

    return resources;
  }

  protected scanSkillsDirAt(
    fullPath: string,
    sourcePrefix: string,
  ): ResourceCreateInput[] {
    if (!this.isDirectory(fullPath)) return [];

    const resources: ResourceCreateInput[] = [];

    for (const entry of this.listDir(fullPath)) {
      const entryPath = join(fullPath, entry);
      const skillMd = join(entryPath, "SKILL.md");

      if (this.isDirectory(entryPath) && this.fileExists(skillMd)) {
        const raw = this.readFile(skillMd);
        if (!raw) continue;

        const parsed = this.tryParseFrontmatter(raw);
        if (!parsed) continue;

        const { data } = parsed;
        resources.push(
          this.makeResource(
            "skill",
            (data["name"] as string) || entry,
            raw,
            this.prefixedRelativePath(fullPath, skillMd, sourcePrefix),
            skillMetadataFromDir(entryPath),
            (data["description"] as string) || "",
          ),
        );
      }
    }

    return resources;
  }

  /**
   * Append scanned skills, skipping names already seen so native + compat
   * trees do not double-count the same skill.
   */
  protected appendUniqueSkills(
    resources: ResourceCreateInput[],
    seenSkillNames: Set<string>,
    incoming: ResourceCreateInput[],
  ): void {
    for (const resource of incoming) {
      if (resource.type !== "skill") continue;
      if (seenSkillNames.has(resource.name)) continue;
      seenSkillNames.add(resource.name);
      resources.push(resource);
    }
  }

  protected resolveSkillSourceDir(
    resource: Resource,
    sourceRoot: string,
  ): string | undefined {
    const source = resource.source.replace(/\\/g, "/");
    const relativeSource = source.startsWith("~/") ? source.slice(2) : source;
    const candidates = [
      dirname(join(sourceRoot, resource.source)),
      dirname(join(sourceRoot, relativeSource)),
    ];
    for (const dir of candidates) {
      if (existsSync(join(dir, "SKILL.md"))) {
        return dir;
      }
    }
    return undefined;
  }

  /**
   * Push the shared config file `build` returns. When the live file cannot be
   * parsed or updated in place, nothing is written: the file stays as it is and a warning says so.
   */
  protected pushSharedConfigFile(
    files: SerializedFile[],
    path: string,
    build: () => string,
    options: SerializeOptions,
    managedKeys?: ManagedKeyShape,
    managedEntries?: ManagedEntryRecord,
  ): void {
    let content: string;
    try {
      content = build();
    } catch (error) {
      if (!(error instanceof UnparseableConfigError)) throw error;
      options.surfaceWarnings?.push(
        error instanceof UneditableConfigError
          ? uneditableConfigWarning(this.platformId, path)
          : unreadableConfigWarning(this.platformId, path),
      );
      return;
    }
    files.push({
      path,
      content,
      ...(managedKeys ? { managedKeys } : {}),
      ...(managedEntries ? { managedEntries } : {}),
    });
  }

  /**
   * `existing` without the live command and args of servers HarnessTap now writes
   * without a command, when they are still what HarnessTap last wrote there; and
   * the record of what HarnessTap writes now. See `dropStaleServerFields`.
   */
  protected withoutStaleServerFields(
    path: string,
    existing: string | null | undefined,
    format: "json" | "toml",
    serversKey: string,
    servers: Readonly<Record<string, object>>,
    options: SerializeOptions,
    fields: readonly string[] = ["command", "args"],
  ): { existing: string | null | undefined; recorded: ManagedEntryRecord } {
    return dropStaleServerFields(
      existing,
      format,
      serversKey,
      servers,
      options.managedEntryRecords?.[path],
      fields,
    );
  }

  /**
   * Push a hooks JSON file merged into the live one event by event, and each event's
   * list entry by entry: the user's entries are kept, and an entry is removed only
   * when the record says HarnessTap added it and HarnessTap no longer writes it.
   */
  protected pushHooksConfigFile(
    files: SerializedFile[],
    path: string,
    existing: string | null | undefined,
    generated: Record<string, unknown>,
    options: SerializeOptions,
  ): void {
    const events = mergeManagedLists(
      liveJsonSection(existing, "hooks"),
      (generated.hooks ?? {}) as Record<string, unknown[]>,
      options.managedEntryRecords?.[path],
      "hooks",
      undefined,
    );
    const overlay = { ...generated, hooks: events.section };
    this.pushSharedConfigFile(
      files,
      path,
      () => overlayJsonPreservingFormat(existing, overlay, { mergeObjectKeys: ["hooks"] }),
      options,
      managedKeyShape(generated, ["hooks"]),
      events.recorded,
    );
  }

  protected emitSkillWithAuxiliary(
    resource: Resource,
    skillMdPath: string,
    options: SerializeOptions,
  ): SerializedFile[] {
    const fm: Record<string, unknown> = {
      name: resource.name,
      description: resource.description,
    };
    const generated = resource.content.startsWith("---")
      ? resource.content
      : this.emitFrontmatter(fm, resource.content);
    const liveRoot = options.projectRoot;
    const mergeLive = options.mergeLiveSkillMarkdown !== false;
    const live = mergeLive && liveRoot
      ? this.readFile(join(liveRoot, skillMdPath))
      : undefined;
    const files: SerializedFile[] = [
      {
        path: skillMdPath,
        content: mergeLive ? mergeSkillMarkdown(live, generated) : generated,
      },
    ];

    const sourceRoots = [options.skillSourceRoot, options.projectRoot].filter(
      (root): root is string => typeof root === "string" && root.length > 0,
    );
    if (sourceRoots.length === 0) {
      return files;
    }

    let sourceSkillDir: string | undefined;
    for (const root of sourceRoots) {
      const resolved = this.resolveSkillSourceDir(resource, root);
      if (resolved) {
        sourceSkillDir = resolved;
        break;
      }
    }
    if (!sourceSkillDir) return files;

    const targetPrefix = skillMdPath.replace(/\/SKILL\.md$/, "");
    files.push(
      ...emitSkillAuxiliaryFiles({
        sourceSkillDir,
        targetPrefix,
      }),
    );
    return files;
  }
}
