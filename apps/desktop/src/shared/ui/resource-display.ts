import { getAllPlatforms } from "../platforms/registry.js";
import {
  formatHookInventoryLabel,
  hookDisplayInputFromResource,
  type HookDisplayInput,
} from "./hook-display.js";

export {
  formatHookInventoryLabel,
  formatHookInventoryTooltipLines,
  hookCommandShortToken,
  hookInventoryWireFromResource,
  normalizeHookEventName,
} from "./hook-display.js";
export type { HookDisplayInput, HookInventoryWire } from "./hook-display.js";

export const AGENTS_INSTRUCTIONS_RESOURCE_NAME = "agents-instructions";
export const AGENTS_MD_DISPLAY_NAME = "AGENTS.md (shared)";
export const GLOBAL_SCOPE_LABEL = "global";
export const SHARED_INSTRUCTION_SCOPE_LABEL = "shared";

const LOCAL_ORIGIN_KINDS = new Set(["local", "local_snapshot", "manual"]);

const ORIGIN_KIND_LABELS: Record<string, string> = {
  local: "Local",
  marketplace_link: "Marketplace",
  untracked: "Untracked",
  codync: "Codync",
};

const PACKAGE_ENTRY_FILE_NAMES = new Set(["skill.md", "plugin.json"]);

export function groupedOriginKind(originKind: string): string {
  if (LOCAL_ORIGIN_KINDS.has(originKind)) {
    return "local";
  }
  return originKind;
}

export function formatOriginKindLabel(originKind: string): string {
  const grouped = groupedOriginKind(originKind);
  return ORIGIN_KIND_LABELS[grouped] ?? grouped.replaceAll("_", " ");
}

export function formatOriginDisplayLabel(
  originKind: string,
  originRef?: string | null,
  options?: { includeRef?: boolean },
): string {
  const kind = formatOriginKindLabel(originKind);
  const includeRef = options?.includeRef ?? true;
  const ref = originRef?.trim() ?? "";
  if (!includeRef || !ref) {
    return kind;
  }
  return `${kind} (${ref})`;
}

export function isAgentsMdResource(resource: {
  name: string;
  source?: string | null;
}): boolean {
  if (resource.name === AGENTS_INSTRUCTIONS_RESOURCE_NAME) {
    return true;
  }
  const source = (resource.source ?? "").replaceAll("\\", "/").replace(/\/+$/, "");
  if (!source) {
    return false;
  }
  return source === "AGENTS.md" || source.endsWith("/AGENTS.md");
}

export type ResourceDisplaySource = {
  name: string;
  type?: string | null;
  source?: string | null;
  namespace?: string | null;
  content?: string | null;
  hook?: HookDisplayInput["hook"];
  metadata?: unknown;
};

function instructionFileName(resource: ResourceDisplaySource): string | null {
  const source = (resource.source ?? "").replaceAll("\\", "/");
  if (source) {
    const base = source.split("/").filter(Boolean).at(-1);
    if (base) {
      return base;
    }
  }
  if (isAgentsMdResource(resource)) {
    return "AGENTS.md";
  }
  if (resource.name === "claude-instructions") {
    return "CLAUDE.md";
  }
  if (resource.name.endsWith("-instructions")) {
    return "AGENTS.md";
  }
  return null;
}

type InstructionPlatform = { id: string; name: string };

function platformForInstructionResource(name: string): InstructionPlatform | null {
  if (!name.endsWith("-instructions") || name === AGENTS_INSTRUCTIONS_RESOURCE_NAME) {
    return null;
  }
  const prefix = name.slice(0, -"-instructions".length);
  const platforms = getAllPlatforms();
  const match =
    platforms.find((platform) => platform.id === prefix) ??
    platforms.find((platform) => platform.id === `${prefix}-cli`) ??
    platforms.find(
      (platform) => platform.id === `${prefix}-code` || platform.id.startsWith(`${prefix}-`),
    );
  return match ? { id: match.id, name: match.name } : null;
}

function hasNamespaceQualifier(resource: ResourceDisplaySource): boolean {
  const namespace = resource.namespace?.trim() ?? "";
  return namespace.length > 0 && namespace !== GLOBAL_SCOPE_LABEL;
}

function instructionQualifier(resource: ResourceDisplaySource): string {
  if (hasNamespaceQualifier(resource)) {
    return resource.namespace?.trim() ?? "";
  }
  return platformForInstructionResource(resource.name)?.name ?? SHARED_INSTRUCTION_SCOPE_LABEL;
}

export type InstructionHarnessParts = {
  /** Bare file name, e.g. `CLAUDE.md`. */
  file: string;
  harnessId: string;
  harnessName: string;
};

/**
 * Chip form of a harness-specific instruction file: the bare file name plus
 * the harness it belongs to, so a chip can show an icon instead of the
 * `(Claude Code)` suffix. Null for shared or namespaced instructions, which
 * keep the full label so peers stay distinct.
 */
export function instructionHarnessParts(
  resource: ResourceDisplaySource,
): InstructionHarnessParts | null {
  if (resource.type !== "instruction" || isAgentsMdResource(resource)) {
    return null;
  }
  if (hasNamespaceQualifier(resource)) {
    return null;
  }
  const platform = platformForInstructionResource(resource.name);
  const file = instructionFileName(resource);
  if (!platform || !file) {
    return null;
  }
  return { file, harnessId: platform.id, harnessName: platform.name };
}

export function formatInstructionInventoryLabel(
  resource: ResourceDisplaySource,
): string {
  const file = instructionFileName(resource);
  if (!file) {
    return resource.name;
  }
  return `${file} (${instructionQualifier(resource)})`;
}

export function resourceHumanName(resource: ResourceDisplaySource): string {
  if (resource.type === "instruction" || isAgentsMdResource(resource)) {
    return formatInstructionInventoryLabel(resource);
  }
  if (resource.type === "hook") {
    return formatHookInventoryLabel(hookDisplayInputFromResource(resource));
  }
  return resource.name;
}

export type PluginDisplayOptions = {
  /** When true, plugin refs include `@marketplace` so colliding names stay distinct. */
  disambiguatePlugin?: boolean;
};

/** Plugin ref names that appear more than once. Authored plugin packages are ignored. */
export function duplicatePluginNames(
  resources: readonly {
    name: string;
    type?: string | null;
    listKind?: string | null;
  }[],
): Set<string> {
  const counts = new Map<string, number>();
  for (const resource of resources) {
    if (resource.type !== "plugin" || resource.listKind === "plugin-package") {
      continue;
    }
    const name = resource.name.trim();
    if (!name) {
      continue;
    }
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  const duplicates = new Set<string>();
  for (const [name, count] of counts) {
    if (count >= 2) {
      duplicates.add(name);
    }
  }
  return duplicates;
}

export function formatResourceDisplayName(
  resource: ResourceDisplaySource & {
    namespace?: string | null;
    origin_ref?: string | null;
  },
  options?: PluginDisplayOptions,
): string {
  const base = resourceHumanName(resource);
  if (resource.type === "instruction" || isAgentsMdResource(resource)) {
    return base;
  }
  if (resource.type === "plugin") {
    if (!options?.disambiguatePlugin) {
      return base;
    }
    const ref = resource.origin_ref?.trim() ?? "";
    if (ref.includes("@")) {
      return ref;
    }
    const marketplace = resource.namespace?.trim() ?? "";
    return marketplace ? `${base}@${marketplace}` : base;
  }
  const namespace = resource.namespace?.trim() ?? "";
  return namespace ? `${base}@${namespace}` : base;
}

export function formatResourceScopeLabel(namespace?: string | null): string {
  const ns = namespace?.trim() ?? "";
  return ns.length > 0 ? ns : GLOBAL_SCOPE_LABEL;
}

export function isPackageEntryFileName(fileName: string): boolean {
  return PACKAGE_ENTRY_FILE_NAMES.has(fileName.trim().toLowerCase());
}

/** Directory shown for SKILL.md / plugin.json package entry files; otherwise the path unchanged. */
export function packageDirectoryDisplayPath(path: string): string {
  const trimmed = path.trim();
  if (!trimmed) {
    return trimmed;
  }
  const hasBackslash = trimmed.includes("\\") && !trimmed.includes("/");
  const separator = hasBackslash ? "\\" : "/";
  const normalized = trimmed.replace(/[\\/]+$/, "");
  const parts = normalized.split(/[/\\]/);
  const fileName = parts[parts.length - 1] ?? "";
  if (!isPackageEntryFileName(fileName) || parts.length < 2) {
    return trimmed;
  }
  return parts.slice(0, -1).join(separator);
}

export function inferContainedFileType(relativePath: string): string {
  const top = relativePath.split("/")[0] ?? "";
  switch (top) {
    case "skills":
      return "skill";
    case "agents":
      return "agent";
    case "rules":
      return "rule";
    case "commands":
      return "command";
    case "hooks":
      return "hook";
    case "mcp":
      return "mcp_server";
    default:
      return "file";
  }
}

export function containedFileStem(relativePath: string): string {
  const base = relativePath.split("/").at(-1) ?? relativePath;
  const dot = base.lastIndexOf(".");
  if (dot <= 0) {
    return base;
  }
  return base.slice(0, dot);
}
