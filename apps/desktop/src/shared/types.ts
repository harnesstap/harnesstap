// ── Resource types (superset of all platform features) ──────────────────

export const MATERIAL_RESOURCE_TYPES = [
  "instruction",
  "skill",
  "rule",
  "mcp_server",
  "permission",
  "hook",
  "agent",
  "command",
  "env_var",
  "model_config",
] as const;

export const COMPOSITION_RESOURCE_TYPES = ["plugin"] as const;

export const RESOURCE_TYPES = [
  ...MATERIAL_RESOURCE_TYPES,
  ...COMPOSITION_RESOURCE_TYPES,
] as const;

/** Resource types shown in default `ht resource list`. */
export const LISTABLE_RESOURCE_TYPES = [
  ...MATERIAL_RESOURCE_TYPES,
  "plugin",
] as const;

export type MaterialResourceType = (typeof MATERIAL_RESOURCE_TYPES)[number];
export type CompositionResourceType = (typeof COMPOSITION_RESOURCE_TYPES)[number];
export type ListableResourceType = (typeof LISTABLE_RESOURCE_TYPES)[number];
export type ResourceType = (typeof RESOURCE_TYPES)[number];

export const ORIGIN_KINDS = [
  "local_snapshot",
  "marketplace_link",
  "manual",
  "codync",
] as const;

export type OriginKind = (typeof ORIGIN_KINDS)[number];

// ── Type-specific metadata shapes ───────────────────────────────────────

export interface RuleMetadata {
  globs: string[];
  always_apply: boolean;
}

export interface SkillMetadata {
  scripts?: string[];
  references?: string[];
  /** Relative POSIX paths of every companion file under the skill dir. */
  companions?: string[];
}

export interface McpOAuthAuthMetadata {
  CLIENT_ID?: string;
  CLIENT_SECRET?: string;
  scopes?: string[];
}

export interface McpServerMetadata {
  transport: "stdio" | "http";
  command?: string;
  url?: string;
  args?: string[];
  env?: Record<string, string>;
  headers?: Record<string, string>;
  /**
   * Spec remote transport. `sse` is not the same as a harness `connection_type`.
   * Harness serializers that cannot write `sse` keep HTTP and warn.
   */
  http_transport?: "streamable-http" | "sse";
  /** Spec stdio working directory. Kept as written until emission translates it. */
  cwd?: string;
  connection_type?: string;
  env_file?: string;
  auth?: McpOAuthAuthMetadata;
  /** Muse Code `mcp_servers` extra: whether the server is enabled. */
  enabled?: boolean;
  /** Muse Code `mcp_servers` extra: `required` (abort if down) or `optional`. */
  mode?: string;
  /** Muse Code stdio `framing`; invalid on `streamable_http`. */
  framing?: string;
  /**
   * Claude Code MCP scope. `local` is inventory-only
   * (`projects[<absPath>].mcpServers` in `~/.claude.json`).
   */
  claude_mcp_scope?: "user" | "local";
  /** Absolute project path for `claude_mcp_scope: "local"`. */
  claude_project_path?: string;
  /**
   * Per-server tool allow list. Codex `enabled_tools`, Gemini CLI `includeTools`.
   * When set, only these tools are exposed.
   */
  enabled_tools?: string[];
  /**
   * Per-server tool deny list, applied after `enabled_tools`. Codex `disabled_tools`,
   * Gemini CLI `excludeTools`, Kiro and Droid `disabledTools`.
   */
  disabled_tools?: string[];
}

export interface PermissionMetadata {
  action: "allow" | "deny" | "ask";
  pattern: string;
}

export interface HookMetadata {
  event: string;
  script: string;
  commandWindows?: string;
  timeout?: number;
  matcher?: string;
  hook_entry?: Record<string, unknown>;
  /** True when the hook only works with CLAUDE_PLUGIN_ROOT (host plugin install). */
  requires_plugin_root?: boolean;
}

export interface AgentMetadata {
  model?: string;
  reasoning_effort?: string;
  sandbox_mode?: string;
  readonly?: boolean;
  is_background?: boolean;
  extra?: Record<string, unknown>;
  wire_format?: "codex-toml" | "markdown-frontmatter" | "markdown-body";
}

export interface EnvVarMetadata {
  key: string;
  value: string;
}

export interface ModelConfigMetadata {
  model: string;
  provider?: string;
}

export const DEPENDENCY_SOURCE_KINDS = [
  "local",
  "marketplace",
  "git",
  "catalog",
] as const;

export type DependencySourceKind = (typeof DEPENDENCY_SOURCE_KINDS)[number];

export interface PluginDependencyMetadata {
  source_kind: DependencySourceKind;
  /** Marketplace name, or `org/catalog` for catalog sources. */
  marketplace_name?: string;
  version_constraint?: string;
  resolved_version?: string;
  sync_status?: "synced" | "stale" | "pinned" | "never_synced";
  portable?: "reference" | "embed";
  manifests?: {
    claude?: Record<string, unknown>;
    cursor?: Record<string, unknown>;
  };
}

/** @deprecated Use PluginDependencyMetadata */
export type PluginPinMetadata = PluginDependencyMetadata;

/** @deprecated Use PluginDependencyMetadata */
export type LayerResourceMetadata = PluginDependencyMetadata;

export type ResourceMetadata =
  | RuleMetadata
  | SkillMetadata
  | McpServerMetadata
  | PermissionMetadata
  | HookMetadata
  | AgentMetadata
  | EnvVarMetadata
  | ModelConfigMetadata
  | PluginDependencyMetadata
  | Record<string, unknown>;

// ── Core entities ───────────────────────────────────────────────────────

export const PLUGIN_ORIGINS = ["authored", "upstream", "catalog"] as const;
export type PluginOrigin = (typeof PLUGIN_ORIGINS)[number];

export const ORIGIN_FINGERPRINT_KINDS = ["git_sha", "catalog_digest", "catalog_version"] as const;
export type OriginFingerprintKind = (typeof ORIGIN_FINGERPRINT_KINDS)[number];

/**
 * Absolute resolution decisions declared by a root plugin. Honored only when
 * the declaring plugin is the root of the resolution, matching npm `overrides`.
 */
export interface PluginOverrides {
  /** Plugin name → exact version that ends mediation for that name. */
  versions: Record<string, string>;
  /**
   * `type:name` → winning plugin name, or a resource id when one plugin
   * contributes more than one copy of that key.
   */
  resources: Record<string, string>;
}

export type ResourceHarnessScope =
  | { readonly kind: "all" }
  | { readonly kind: "subset"; readonly harnesses: readonly string[] };

export interface Resource {
  id: string;
  type: ResourceType;
  name: string;
  description: string;
  content: string;
  metadata: ResourceMetadata;
  source: string;
  namespace: string;
  origin_kind: OriginKind;
  origin_ref: string;
  content_hash: string;
  content_blob_ref: string;
  created_at: string;
  updated_at: string;
  /**
   * Plugin-membership harness scope. Present when the resource was loaded from
   * `plugin_resources`. Missing means All.
   */
  harness_scope?: ResourceHarnessScope;
}

export type ResourceCreateInput = Pick<
  Resource,
  "type" | "name" | "description" | "content" | "metadata" | "source"
> &
  Partial<
    Pick<
      Resource,
      "namespace" | "origin_kind" | "origin_ref" | "content_hash" | "content_blob_ref"
    >
  >;

export type MaterializationScope = "global" | "project";

export type MaterializationAction =
  | "delete-file"
  | "delete-directory"
  | "edit-file";

export interface ResourceMaterialization {
  id: string;
  resource_id: string;
  scope: MaterializationScope;
  project_id: string | null;
  root_path: string;
  platform_id: string;
  path: string;
  action: MaterializationAction;
  ownership_key: string;
  generated_hash: string;
  managed_container: boolean;
  created_at: string;
  updated_at: string;
}

export type ResourceDeleteLocationAction =
  | MaterializationAction
  | "protected";

export interface ResourceDeleteLocation {
  scope: "global" | "project" | "source";
  project_id: string | null;
  project_name: string | null;
  root_path: string;
  path: string;
  action: ResourceDeleteLocationAction;
  ownership_key: string;
  reason: string;
}

export interface ResourceDeletePlan {
  resource: Pick<Resource, "id" | "type" | "name" | "namespace">;
  locations: ResourceDeleteLocation[];
  blockers: string[];
  confirmations: string[];
  can_delete_from_disk: boolean;
}

export interface ResourceDeleteResult extends ResourceDeletePlan {
  deleted_from_library: boolean;
  deleted_files: string[];
  edited_files: string[];
  skipped_locations: string[];
}

/** Claude Code marketplace source (extraKnownMarketplaces entry). */
export interface ClaudeMarketplaceSource {
  source: string;
  repo?: string;
  url?: string;
  [key: string]: unknown;
}

export interface ClaudeMarketplaceEntry {
  source: ClaudeMarketplaceSource;
  autoUpdate?: boolean;
}

/** Plugin reference in a plugin (plugin-name@marketplace-name). */
export interface ClaudePluginEntry {
  id: string;
  enabled?: boolean;
  /** Optional version pin for documentation and future install automation. */
  version?: string;
}

/** Claude Code plugin marketplace configuration carried by a plugin. */
export interface ClaudePluginConfig {
  marketplaces?: Record<string, ClaudeMarketplaceEntry>;
  plugins?: ClaudePluginEntry[];
}

export interface Plugin {
  id: string;
  name: string;
  version: string;
  org_slug: string;
  catalog_slug: string;
  origin: PluginOrigin;
  description: string;
  tags: string[];
  dirty: boolean;
  frozen_at?: string;
  claude?: ClaudePluginConfig;
  /** Config contract keys this plugin requires from an environment. */
  needs?: string[];
  overrides?: PluginOverrides;
  default_environment_id?: string;
  /** Stable Agent Plugins package name override; omitted when unset. */
  ap_name?: string;
  /** Spec author object. Omitted when the package has none. */
  author?: { name?: string; email?: string; url?: string };
  homepage?: string;
  repository?: string;
  license?: string;
  origin_locator?: string;
  origin_fingerprint?: string;
  origin_fingerprint_kind?: OriginFingerprintKind;
  /**
   * Upstream link, the same shape as `extensions["com.harnesstap"].upstream`
   * in a package. Only a catalog ref (`org/catalog/slug@range`) is exported.
   */
  upstream?: PluginUpstream;
  /** Local row id of the upstream at link time; never exported, may be gone. */
  upstream_plugin_id?: string;
  created_at: string;
  updated_at: string;
}

export type PluginUpstreamKind = "extends" | "fork";

export interface PluginUpstream {
  kind: PluginUpstreamKind;
  /** `org/catalog/slug@range` for a catalog source, else `name@range` (local only). */
  ref: string;
  /** Exact upstream version the link was made at; empty when it was not semver. */
  version_at_link: string;
}

export type EnvironmentSecretProvider = "keychain" | "env" | "file";

export interface Environment {
  id: string;
  name: string;
  description: string;
  created_at: string;
  updated_at: string;
}

export interface EnvironmentResource {
  environment_id: string;
  resource_id: string;
  order: number;
}

export interface EnvironmentSecretRef {
  environment_id: string;
  key: string;
  provider: EnvironmentSecretProvider;
  ref: string;
}

export interface PluginResource {
  plugin_id: string;
  resource_id: string;
  order: number;
  /** `all` sentinel or JSON array of harness slugs. Missing on disk means All. */
  harness_scope?: string;
}

/** Composition dependency edge on a plugin (name + version constraint). */
export interface PluginDependencyRef {
  plugin_id: string;
  dependency_name: string;
  version_constraint: string;
  order: number;
}

export interface Project {
  id: string;
  /** Normalized origin URL, or "" for a project identified by its folder. */
  git_origin: string;
  /** Path-based identity (see services/project-identity.ts), or "" once the project has an origin. */
  local_id?: string;
  name: string;
  local_path: string;
  created_at: string;
}

export interface ProjectPlugin {
  project_id: string;
  plugin_id: string;
  platforms: string[];
  applied_at: string;
}

export const DECK_SCHEMA = "urn:harnesstap:deck:v1" as const;
export const DECK_JSON_VERSION = 1 as const;

export interface DeckJsonPlugin {
  name: string;
  version: string;
  org?: string;
  catalog?: string;
  environment?: string;
}

export interface DeckJsonExportOptions {
  deckName?: string;
}

export type DeckJsonSecretProvider = "keychain" | "env" | "file";

export interface DeckJsonEnvironmentSecretRef {
  provider: DeckJsonSecretProvider;
  ref: string;
}

export interface DeckJsonEnvironment {
  name: string;
  values: Record<string, string>;
  secret_refs?: Record<string, DeckJsonEnvironmentSecretRef>;
}

export interface DeckJson {
  $schema: typeof DECK_SCHEMA;
  version: typeof DECK_JSON_VERSION;
  name: string;
  plugins: DeckJsonPlugin[];
  environments: DeckJsonEnvironment[];
  active_environment?: string;
}

export interface HarnessSelection {
  registered_harnesses: string[];
}

export interface HarnessPreference extends HarnessSelection {
  updated_at: string;
}

export type CursorSkillMode = "agent-requested" | "always-on" | "agents-skills";

export interface ProjectHarnessConfig extends HarnessSelection {
  project_id: string;
  materialization_strategy: "symlink-preferred" | "copy";
  cursor_skill_mode?: CursorSkillMode;
  updated_at: string;
}

export interface SnapshotState {
  plugins: Plugin[];
  resources: Resource[];
  platform_files: Record<string, Record<string, string>>;
  harness_files?: Record<string, Record<string, string>>;
  /** Live files that were not assigned to a generated platform bucket. */
  disk_files?: Record<string, string>;
  /** Live files that are not valid UTF-8 text (images, fonts), as base64 bytes. */
  disk_files_base64?: Record<string, string>;
  /**
   * Permission bits (for example 0o755) of the live files in `disk_files` and
   * `disk_files_base64`. Snapshots taken before this was recorded have none:
   * revert then leaves the mode the write gives.
   */
  disk_modes?: Record<string, number>;
  /** Managed paths that were missing on disk when the snapshot was taken. */
  absent_paths?: string[];
  /** Managed paths that were links when the snapshot was taken, with their targets. */
  disk_links?: Record<string, string>;
  /**
   * Regular files the apply was going to remove. Their bytes are not stored in
   * the snapshot: the removal backups under the same snapshot id hold them
   * (moved into the trash, or kept inline when the file was edited), and
   * revert reads them from there.
   */
  trashed_files?: string[];
}

export interface Snapshot {
  id: string;
  project_id: string;
  label: string;
  state: SnapshotState;
  created_at: string;
}

export const IMPORTED_SOURCE_KINDS = [
  "cursor-plugin",
  "claude-plugin",
  "codex-plugin",
  "copilot-plugin",
  "goose-plugin",
  "agent-plugin",
  "marketplace",
  "skill-package",
] as const;

export type ImportedSourceKind = (typeof IMPORTED_SOURCE_KINDS)[number];

export type ImportedSnapshotMetadata = Record<string, unknown>;

export interface ImportedSnapshot {
  id: string;
  source_kind: ImportedSourceKind;
  source_label: string;
  plugin_name: string;
  plugin_version?: string;
  resource_ids: string[];
  metadata: ImportedSnapshotMetadata;
  created_at: string;
}

export interface ImportedSnapshotInstall {
  snapshot_id: string;
  platform_id: string;
  files: string[];
  installed_at: string;
}

export interface GlobalApplySnapshot {
  id: string;
  profile_name: string;
  plugin_ids: string[];
  resolved_set: Array<{ name: string; version: string }>;
  created_at: string;
  state?: SnapshotState;
}

export interface GlobalApplySnapshotInstall {
  snapshot_id: string;
  platform_id: string;
  files: string[];
  installed_at: string;
}

export interface ImportedResourceProvenance {
  source_kind: ImportedSourceKind;
  source_label: string;
  plugin_name: string;
  plugin_version?: string;
  source_plugin_kind: Exclude<ImportedSourceKind, "marketplace">;
  relative_path: string;
  imported_at: string;
}

export interface PluginSourceScanResult {
  source_kind: ImportedSourceKind;
  source_label: string;
  plugin_name: string;
  plugin_version?: string;
  plugin_description?: string;
  metadata: ImportedSnapshotMetadata;
  resources: ResourceCreateInput[];
}

// ── Platform definitions ────────────────────────────────────────────────

export const PLATFORM_FEATURES = [
  "instructions",
  "skills",
  "rules",
  "mcp",
  "permissions",
  "hooks",
  "agents",
  "commands",
  "env_vars",
  "model_config",
] as const;

export type PlatformFeature = (typeof PLATFORM_FEATURES)[number];

export interface PlatformPaths {
  instructions?: string;
  legacy_instructions?: string;
  skills?: string;
  rules?: string;
  /** Single-file rules path when the primary `rules` path is a directory. */
  legacy_rules?: string;
  mcp?: string;
  permissions?: string;
  hooks?: string;
  agents?: string;
  commands?: string;
  settings?: string;
  /** Host plugin inventory / install root (e.g. Claude `~/.claude/plugins/`). */
  plugins?: string;
  /** Alternate on-disk paths checked during platform detection. */
  pathAlternates?: Partial<{
    commands: string[];
    agents: string[];
    rules: string[];
    instructions: string[];
    skills: string[];
    settings: string[];
  }>;
}

export type SkillEmission = "native" | "instruction-only";

/** Host-owned paths discovered for inventory only: never applied or persisted. */
export interface HostManagedPaths {
  skills?: string;
}

/**
 * Extra home paths this harness reads that are not its native `globalPaths`
 * (another harness's tree, or a shared convention such as `~/.agents/`).
 * Inventory-only: never applied, persisted, or used for detection.
 */
export interface RelatedPlatformLocation {
  path: string;
  surfaces: Array<
    | "instructions"
    | "skills"
    | "rules"
    | "mcp"
    | "permissions"
    | "hooks"
    | "agents"
    | "commands"
    | "settings"
    | "plugins"
  >;
}

export interface PlatformDefinition {
  id: string;
  name: string;
  supports: Set<PlatformFeature>;
  projectPaths: PlatformPaths;
  globalPaths: PlatformPaths;
  /** When "instruction-only", skills are emitted as rules/instructions instead of native skill dirs. */
  skillEmission?: SkillEmission;
  /**
   * App-managed paths (e.g. Cursor `~/.cursor/skills-cursor/`).
   * Surfaced for discovery/status only: excluded from scan persist, apply,
   * discard, and profile remove/unstage live-file deletion.
   */
  hostManagedPaths?: HostManagedPaths;
  /** Cross-harness or shared home paths shown on the Harnesses inventory. */
  relatedLocations?: readonly RelatedPlatformLocation[];
  /**
   * When true, host-plugin pin trees may include in-process hook modules
   * (Claude Code mods: hooks.json + JS/TS). Default off.
   */
  hostPluginRuntimeModules?: boolean;
  /**
   * Distinctive paths used only for detection. Shared hubs such as
   * `~/.agents/` must not count as evidence that this harness is installed.
   */
  detectionPaths?: {
    readonly project?: readonly string[];
    readonly global?: readonly string[];
  };
}

/** @deprecated Use PluginOrigin */
export type LayerOrigin = PluginOrigin;
/** @deprecated Use PLUGIN_ORIGINS */
export const LAYER_ORIGINS = PLUGIN_ORIGINS;
/** @deprecated Use PluginOverrides */
export type LayerOverrides = PluginOverrides;
/** @deprecated Use PluginDependencyRef */
export type LayerDependency = PluginDependencyRef;
/** @deprecated Use ClaudePluginConfig */
export type ClaudeLayerConfig = ClaudePluginConfig;
/** @deprecated Use PluginResource */
export type LayerResource = PluginResource;
/** @deprecated Use ProjectPlugin */
export type ProjectLayer = ProjectPlugin;
/** @deprecated Use DeckJsonPlugin */
export type DeckJsonLayer = DeckJsonPlugin;

// ── Serializer interface ────────────────────────────────────────────────

export interface SerializedFile {
  path: string;
  content: string;
  /** `base64` when the file is not UTF-8 text. Omitted content is UTF-8. */
  encoding?: "utf8" | "base64";
  /** POSIX permission bits (e.g. 0o755). Applied on write when set. */
  mode?: number;
  ownership?: SerializedResourceOwnership[];
  /**
   * For a config file shared with the user and other tools: the keys
   * HarnessTap writes in it. The lockfile hashes only these, so keys the user
   * adds do not count as a change.
   */
  managedKeys?: ManagedKeyShape;
  /**
   * For a config file shared with the user: per list (`permissions.allow`,
   * `hooks.Stop`, `mcpServers.github.command`), the hashes of the entries
   * HarnessTap added there and still manages. Saved with the file's ownership
   * rows once it is written, and passed back to the next serialize.
   */
  managedEntries?: ManagedEntryRecord;
}

/** Per list in a shared config file, the hashes of the entries HarnessTap added there. */
export type ManagedEntryRecord = Record<string, string[]>;

/**
 * The keys HarnessTap writes in a shared config file: `true` for a top-level
 * key it writes whole, or, for a key whose entries it merges one by one, each
 * entry name with `true` (written whole) or the entry keys it writes.
 */
export type ManagedKeyShape = Record<string, true | Record<string, true | string[]>>;

export interface SerializedResourceOwnership {
  resource_id: string;
  action: MaterializationAction;
  ownership_key: string;
  managed_container: boolean;
}

export type SerializerTarget = "project" | "global";

/** Same shape as MirrorSurfaceWarning in harness-surface-gaps. */
export interface SurfaceWarning {
  harness: string;
  path: string;
  category: string;
  message: string;
  alias_harnesses: string[];
}

export interface SerializeOptions {
  target?: SerializerTarget;
  /** Cursor skill surface. Default is `agents-skills` (one SKILL.md tree, not also `.mdc`). */
  skillCursorMode?: CursorSkillMode;
  /** When set, skill auxiliary files are read from this tree (scan origin). */
  skillSourceRoot?: string;
  /** Apply/preview root; used to merge live host configs and skill files. */
  projectRoot?: string;
  /** When false, SKILL.md emit uses library content (status/dry-run). Default true. */
  mergeLiveSkillMarkdown?: boolean;
  surfaceWarnings?: SurfaceWarning[];
  /**
   * Per output path, what HarnessTap recorded the last time it wrote that
   * shared config (`SerializedFile.managedEntries`). A path with no record
   * keeps every live entry.
   */
  managedEntryRecords?: Record<string, ManagedEntryRecord>;
}

export interface PlatformSerializer {
  readonly platformId: string;

  /** Scan a project directory and return discovered resources. */
  scan(projectRoot: string): Promise<ResourceCreateInput[]>;

  /** Scan platform defaults from the user home directory when supported. */
  scanGlobal?(homeRoot: string): Promise<ResourceCreateInput[]>;

  /** Serialize canonical resources into platform-specific files. */
  serialize(
    resources: Resource[],
    projectRoot: string,
    options?: SerializeOptions,
  ): Promise<SerializedFile[]>;
}
