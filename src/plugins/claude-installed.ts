import { traceSpan } from "../services/status-trace.js";
import { existsSync, readFileSync } from "node:fs";
import { isAbsolute, join } from "node:path";
import { ulid } from "ulid";
import { backupAndRewriteFile } from "../services/safe-file-removal.js";
import { computationSlot } from "../services/status-computation.js";
import type { ResourceCreateInput } from "../types.js";
import {
  parsePluginRef,
  readFirstHostPluginManifest,
  readJsonFile,
} from "./host-plugin-manifest.js";
import { dedupePluginInstalls, hasInstallPath, pluginInstallToPinInput } from "./host-plugin-pins.js";
import type { PluginInstall, PluginScope, PluginVersionSource } from "./types.js";

export { parsePluginRef, readJsonFile };

export interface InstalledPluginRecord {
  scope: PluginScope;
  installPath: string;
  version: string;
  installedAt?: string;
  lastUpdated?: string;
  gitCommitSha?: string;
}

export interface InstalledPluginsFile {
  version?: number;
  plugins: Record<string, InstalledPluginRecord[]>;
}

export function claudePluginsDir(homeRoot: string): string {
  return join(homeRoot, ".claude", "plugins");
}

export function readManifestVersion(installPath: string): {
  version: string;
  versionSource: PluginVersionSource;
  metadata?: PluginInstall["metadata"];
} {
  const manifest = readFirstHostPluginManifest(installPath);
  if (!manifest) {
    return { version: "unknown", versionSource: "unknown" };
  }
  const metadata = {
    description: manifest.description,
    repository: manifest.repository,
    homepage: manifest.homepage,
  };
  if (manifest.version) {
    return {
      version: manifest.version,
      versionSource: "manifest",
      metadata,
    };
  }
  return { version: "unknown", versionSource: "unknown", metadata };
}

export function resolveInstalledRecordPath(
  homeRoot: string,
  record: InstalledPluginRecord,
): string {
  return isAbsolute(record.installPath)
    ? record.installPath
    : join(claudePluginsDir(homeRoot), record.installPath);
}

export function readInstalledPluginsFile(
  homeRoot: string,
): InstalledPluginsFile | null {
  const path = join(claudePluginsDir(homeRoot), "installed_plugins.json");
  return readJsonFile<InstalledPluginsFile>(path);
}

/** Shared within one status read. Callers must not modify it. */
function readInstalledPluginsFileShared(homeRoot: string): InstalledPluginsFile | null {
  return computationSlot(`claude-installed-file:${homeRoot}`, () => readInstalledPluginsFile(homeRoot));
}

export function getInstalledPluginRecord(
  homeRoot: string,
  ref: string,
): InstalledPluginRecord | null {
  const file = readInstalledPluginsFileShared(homeRoot);
  const record = file?.plugins?.[ref]?.[0];
  return record ? { ...record } : null;
}

export function getInstalledPluginInstallPath(
  homeRoot: string,
  ref: string,
  candidateRefs?: string[],
): string | null {
  const file = readInstalledPluginsFileShared(homeRoot);
  if (!file?.plugins) {
    return null;
  }

  const refs = candidateRefs?.length ? candidateRefs : [ref];
  for (const candidate of refs) {
    const record = file.plugins[candidate]?.[0];
    if (!record?.installPath) {
      continue;
    }
    return resolveInstalledRecordPath(homeRoot, record);
  }

  return null;
}

export interface InstalledPluginRecordWriteOptions {
  /** Backup rows go under this apply id; a fresh id when absent. */
  applyId?: string;
  snapshotId?: string | null;
}

const INSTALLED_PLUGINS_RELATIVE_PATH = join(".claude", "plugins", "installed_plugins.json");

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * The text of an `installed_plugins.json` with the record for `ref` and
 * `record.scope` set, merged key by key over the row it replaces. Everything
 * else in the file stays: unknown top-level keys, other refs and other
 * scopes' rows. `existingRaw` is the file's text, `undefined` when there is
 * none. Text that is not a JSON object with a `plugins` object of lists is
 * never replaced: this throws instead. `label` names the file in the error.
 * Shared by `writeInstalledPluginRecord` and the Claude host plugin serializer.
 */
export function mergeInstalledPluginRecordContent(
  existingRaw: string | undefined,
  ref: string,
  record: InstalledPluginRecord,
  label: string,
): string {
  let existing: Record<string, unknown> = {};
  if (existingRaw !== undefined) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(existingRaw);
    } catch {
      parsed = undefined;
    }
    if (!isPlainRecord(parsed) || (parsed.plugins !== undefined && !isPlainRecord(parsed.plugins))) {
      throw new Error(`${label} is not a Claude installed plugins file; not rewriting it`);
    }
    existing = parsed;
  }
  const plugins = isPlainRecord(existing.plugins) ? existing.plugins : {};
  const own = Object.hasOwn(plugins, ref) ? plugins[ref] : undefined;
  if (own !== undefined && !Array.isArray(own)) {
    throw new Error(`${label}: the entry for ${ref} is not a list; not rewriting it`);
  }
  const current: unknown[] = own ?? [];
  const sameScope = (row: unknown) => isPlainRecord(row) && row.scope === record.scope;
  const previous = current.find(sameScope) as Record<string, unknown> | undefined;
  const rest = current.filter((row) => !sameScope(row));
  const nextPlugins: Record<string, unknown> = { ...plugins };
  // Defined, not assigned: a `__proto__` ref stays an own key.
  Object.defineProperty(nextPlugins, ref, {
    value: [{ ...previous, ...record }, ...rest],
    enumerable: true,
    writable: true,
    configurable: true,
  });
  const file = { ...existing, version: existing.version ?? 2, plugins: nextPlugins };
  return `${JSON.stringify(file, null, 2)}\n`;
}

/**
 * Sets the install record for `ref` and `record.scope` through
 * `mergeInstalledPluginRecordContent`. The file on disk is backed up (a
 * removal backup row and its trash copy) before it is rewritten; a file that
 * cannot be read or is not an installed plugins file is never overwritten.
 */
export function writeInstalledPluginRecord(
  homeRoot: string,
  ref: string,
  record: InstalledPluginRecord,
  options: InstalledPluginRecordWriteOptions = {},
): void {
  const path = join(claudePluginsDir(homeRoot), "installed_plugins.json");
  let raw: string | undefined;
  if (existsSync(path)) {
    try {
      raw = readFileSync(path, "utf-8");
    } catch {
      throw new Error(`${path} is not a Claude installed plugins file; not rewriting it`);
    }
  }
  backupAndRewriteFile({
    rootPath: homeRoot,
    relativePath: INSTALLED_PLUGINS_RELATIVE_PATH,
    nextContent: mergeInstalledPluginRecordContent(raw, ref, record, path),
    applyId: options.applyId ?? ulid(),
    snapshotId: options.snapshotId ?? null,
  });
}

function loadInstalledShared(homeRoot: string): readonly PluginInstall[] {
  // Status resolves every pin against this file. Read it once per status read.
  return computationSlot(`claude-installed:${homeRoot}`, () =>
    traceSpan("scan.claude.installed-plugins", () => loadInstalledUncached(homeRoot), "~/.claude/plugins/installed_plugins.json"),
  );
}

/** Ref and scope of each Claude install, without copying the install rows. */
export function listInstalledRefScopes(
  homeRoot: string,
): ReadonlyArray<{ ref: string; scope: PluginScope }> {
  return loadInstalledShared(homeRoot);
}

export function loadInstalled(homeRoot: string): PluginInstall[] {
  return loadInstalledShared(homeRoot).map((install) => ({
    ...install,
    ...(install.metadata ? { metadata: { ...install.metadata } } : {}),
  }));
}

function loadInstalledUncached(homeRoot: string): PluginInstall[] {
  const path = join(claudePluginsDir(homeRoot), "installed_plugins.json");
  const file = readJsonFile<InstalledPluginsFile>(path);
  if (!file?.plugins) return [];

  const installs: PluginInstall[] = [];
  for (const [ref, records] of Object.entries(file.plugins)) {
    for (const record of records) {
      const resolvedPath = resolveInstalledRecordPath(homeRoot, record);
      const manifest = record.installPath
        ? readManifestVersion(resolvedPath)
        : { version: record.version, versionSource: "unknown" as const };
      const version =
        manifest.version !== "unknown" ? manifest.version : record.version;
      installs.push({
        ref,
        platformId: "claude-code",
        name: parsePluginRef(ref).name,
        version,
        versionSource:
          record.gitCommitSha && version === record.version
            ? "git_sha"
            : manifest.versionSource,
        scope: record.scope,
        enabled: true,
        installPath: resolvedPath,
        metadata: manifest.metadata,
      });
    }
  }
  return installs;
}

/**
 * Build `plugin_pin` create inputs from Claude's installed_plugins.json.
 * Dedupes by ref; prefers user-scope installs when both exist.
 * Does not sync child resources: run `resource sync` for that.
 */
export function listInstalledPluginPinCreateInputs(
  homeRoot: string,
): ResourceCreateInput[] {
  return dedupePluginInstalls(loadInstalled(homeRoot))
    .filter(hasInstallPath)
    .map((install) =>
      pluginInstallToPinInput(
        install,
        "~/.claude/plugins/installed_plugins.json",
      ),
    );
}
