import { getAllPlatforms } from "../platforms/registry.js";
import type { ManagedEntryRecord, PlatformPaths } from "../types.js";
import {
  overlayJsonPreservingFormat,
  parseJsonObject,
} from "./format-preserving-config.js";
import { stripPluginRootCommandsFromHooksObject } from "./hook-serialization.js";
import { liveJsonSection, mergeManagedLists } from "./managed-entries.js";

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

export const CLAUDE_SETTINGS_RELATIVE = ".claude/settings.json";
export const CLAUDE_USER_JSON_RELATIVE = ".claude.json";
export const MUSE_SETTINGS_RELATIVE = ".config/muse/settings.json";
export const MINIMAX_MCP_RELATIVE = ".minimax/mcp.json";

const INSTRUCTION_BASENAMES = new Set([
  "claude.md",
  "agents.md",
  "agent.md",
  "gemini.md",
  "amazonq.md",
  "conventions.md",
  "jules.md",
  ".windsurfrules",
  ".cursorrules",
  ".goosehints",
  ".rules",
  "copilot-instructions.md",
]);

const MERGEABLE_FILE_RE =
  /(^|\/)((\.?mcp(-config)?\.json)|mcp_config\.json|hooks\.json|config\.toml|opencode\.json|settings\.json)$/i;

function addPathToSet(paths: Set<string>, raw: string | undefined): void {
  if (!raw) {
    return;
  }
  const normalized = normalizeHostConfigPath(raw);
  if (!normalized || normalized.endsWith("/")) {
    return;
  }
  paths.add(normalized);
}

function collectPathsFromGroup(paths: Set<string>, group: PlatformPaths): void {
  addPathToSet(paths, group.settings);
  addPathToSet(paths, group.mcp);
  addPathToSet(paths, group.hooks);
  addPathToSet(paths, group.permissions);
  addPathToSet(paths, group.instructions);
  addPathToSet(paths, group.legacy_instructions);
  for (const alt of group.pathAlternates?.settings ?? []) {
    addPathToSet(paths, alt);
  }
  for (const alt of group.pathAlternates?.instructions ?? []) {
    addPathToSet(paths, alt);
  }
}

let registryMergeablePaths: Set<string> | undefined;

function registryHostConfigPaths(): Set<string> {
  if (registryMergeablePaths) {
    return registryMergeablePaths;
  }
  const paths = new Set<string>();
  for (const platform of getAllPlatforms()) {
    collectPathsFromGroup(paths, platform.projectPaths);
    collectPathsFromGroup(paths, platform.globalPaths);
  }
  registryMergeablePaths = paths;
  return paths;
}

export function normalizeHostConfigPath(path: string): string {
  return path.replace(/\\/g, "/").replace(/^\.\//, "").replace(/^~\//, "");
}

export function isClaudeSettingsPath(path: string): boolean {
  const normalized = normalizeHostConfigPath(path);
  return (
    normalized === CLAUDE_SETTINGS_RELATIVE
    || normalized.endsWith(`/${CLAUDE_SETTINGS_RELATIVE}`)
  );
}

export function isClaudeUserJsonPath(path: string): boolean {
  const normalized = normalizeHostConfigPath(path);
  return (
    normalized === CLAUDE_USER_JSON_RELATIVE
    || normalized.endsWith(`/${CLAUDE_USER_JSON_RELATIVE}`)
  );
}

export function isMuseSettingsPath(path: string): boolean {
  const normalized = normalizeHostConfigPath(path);
  return (
    normalized === MUSE_SETTINGS_RELATIVE
    || normalized.endsWith(`/${MUSE_SETTINGS_RELATIVE}`)
  );
}

export function isMinimaxMcpPath(path: string): boolean {
  const normalized = normalizeHostConfigPath(path);
  return (
    normalized === MINIMAX_MCP_RELATIVE
    || normalized.endsWith(`/${MINIMAX_MCP_RELATIVE}`)
  );
}

/**
 * Shared host configs and instruction files that apply merges instead of
 * replacing or deleting. Driven from platform registry settings/mcp/hooks/
 * permissions/instructions paths, plus well-known config and markdown names.
 */
export function isMergeableHostConfigPath(path: string): boolean {
  const normalized = normalizeHostConfigPath(path);
  if (
    isClaudeSettingsPath(path)
    || isClaudeUserJsonPath(path)
    || isMuseSettingsPath(path)
    || isMinimaxMcpPath(path)
  ) {
    return true;
  }
  if (MERGEABLE_FILE_RE.test(normalized)) {
    return true;
  }
  const basename = normalized.split("/").pop()?.toLowerCase() ?? "";
  if (INSTRUCTION_BASENAMES.has(basename)) {
    return true;
  }
  const registry = registryHostConfigPaths();
  if (registry.has(normalized)) {
    return true;
  }
  for (const known of registry) {
    if (normalized.endsWith(`/${known}`)) {
      return true;
    }
  }
  return false;
}

/**
 * Overlay profile-managed Claude settings keys onto the live file.
 * Unrelated top-level keys (model, alwaysThinkingEnabled, and similar) are kept.
 * `env` is merged key-wise. `permissions` keeps extra live keys such as defaultMode,
 * and its allow/deny/ask lists are merged entry by entry. `hooks` are merged event
 * by event, and each event's list entry by entry. In a list, the user's entries are
 * kept; an entry is removed only when `record` says HarnessTap added it and HarnessTap
 * no longer writes it. What HarnessTap added this time is put in `recorded`.
 */
export function mergeClaudeSettingsContent(
  existingRaw: string | null | undefined,
  generatedRaw: string,
  record?: ManagedEntryRecord,
  recorded?: ManagedEntryRecord,
): string {
  const generated = parseJsonObject(generatedRaw);
  if (!generated) {
    return generatedRaw;
  }
  if (generated.hooks && typeof generated.hooks === "object" && !Array.isArray(generated.hooks)) {
    generated.hooks = stripPluginRootCommandsFromHooksObject(
      generated.hooks as Record<string, unknown>,
    );
    if (Object.keys(generated.hooks as Record<string, unknown>).length === 0) {
      delete generated.hooks;
    }
  }
  const permissions = isPlainObject(generated.permissions) ? generated.permissions : undefined;
  const lists: Record<string, unknown[]> = {};
  for (const action of ["allow", "deny", "ask"]) {
    const list = permissions?.[action];
    if (Array.isArray(list)) lists[action] = list;
  }
  const permissionLists = mergeManagedLists(
    liveJsonSection(existingRaw, "permissions"),
    lists,
    record,
    "permissions",
    undefined,
  );
  if (Object.keys(permissionLists.section).length > 0) {
    generated.permissions = { ...(permissions ?? {}), ...permissionLists.section };
  }
  const hookEvents = mergeManagedLists(
    liveJsonSection(existingRaw, "hooks"),
    isPlainObject(generated.hooks) ? (generated.hooks as Record<string, unknown[]>) : {},
    record,
    "hooks",
    undefined,
  );
  if (Object.keys(hookEvents.section).length > 0) {
    generated.hooks = hookEvents.section;
  }
  if (recorded) {
    Object.assign(recorded, permissionLists.recorded, hookEvents.recorded);
  }
  return overlayJsonPreservingFormat(existingRaw, generated, {
    mergeObjectKeys: ["env", "permissions", "enabledPlugins", "hooks"],
  });
}

/**
 * Overlay user-scope `mcpServers` onto live `~/.claude.json`.
 * Preserves OAuth session, `projects` (local-scope MCP and trust state),
 * and every other top-level key. Refuses to replace the file when the live
 * JSON cannot be parsed. Local-scope servers are never written into this overlay.
 */
export function mergeClaudeUserJsonContent(
  existingRaw: string | null | undefined,
  generatedRaw: string,
): string {
  const generated = parseJsonObject(generatedRaw);
  if (!generated) {
    return existingRaw ?? generatedRaw;
  }
  return overlayJsonPreservingFormat(existingRaw, generated, {
    mergeObjectKeys: ["mcpServers"],
  });
}

/**
 * Overlay Muse user-settings keys onto the live `settings.json`.
 * Always writes `schema_version: 1`. Merges `mcp_servers` key-wise and
 * `hooks` event by event, so events HarnessTap does not write are kept. Leaves model defaults, TUI,
 * runtime_capabilities, telemetry, and managed_hooks_path unless overlayed.
 */
export function mergeMuseSettingsContent(
  existingRaw: string | null | undefined,
  generatedRaw: string,
): string {
  const generated = parseJsonObject(generatedRaw);
  if (!generated) {
    return generatedRaw;
  }
  return overlayJsonPreservingFormat(
    existingRaw,
    { schema_version: 1, ...generated },
    { mergeObjectKeys: ["mcp_servers", "hooks"] },
  );
}

/**
 * Overlay MiniMax `mcpServers` onto live `~/.minimax/mcp.json`.
 * Merges servers key-wise. Leaves unrelated top-level keys.
 */
export function mergeMinimaxMcpContent(
  existingRaw: string | null | undefined,
  generatedRaw: string,
): string {
  const generated = parseJsonObject(generatedRaw);
  if (!generated) {
    return generatedRaw;
  }
  return overlayJsonPreservingFormat(existingRaw, generated, {
    mergeObjectKeys: ["mcpServers"],
  });
}
