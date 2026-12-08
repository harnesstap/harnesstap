import { existsSync, statSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";
import { ulid } from "ulid";
import { loadSettings } from "../config/settings.js";
import { getHarnesstapDir } from "../db/connection.js";
import {
  getHarnessPreference,
  getProjectHarnessConfig,
} from "../models/harness.js";
import { findResourceByKey } from "../models/resource.js";
import { createSnapshot } from "../models/snapshot.js";
import { captureManagedSnapshotState } from "./snapshot-capture.js";
import type {
  CursorSkillMode,
  Resource,
  ResourceCreateInput,
  SerializedFile,
  SerializerTarget,
  SurfaceWarning,
} from "../types.js";
import { resolveHomeRoot } from "../utils/home-root.js";
import {
  type ApplyResult,
  generateFiles,
  type MaterializationResult,
  materializeFiles,
  semanticallyMatchesExisting,
} from "./applier.js";
import {
  toPortableEmitResources,
  type UnionConflict,
  unionHarnessResources,
} from "./harness-resource-union.js";
import {
  countHarnessSyncChanges,
  type HarnessSyncChangeCount,
} from "./harness-sync-preview.js";
import { uniqueHarnessTargets } from "./harness-targets.js";
import {
  extractHostPluginMaterial,
  type ExtractHostPluginMaterialResult,
  materializeSkillHubPlan,
  planPluginSkillHub,
  portableHarnessesForPluginFanout,
} from "./host-plugin-material.js";
import {
  applyInstructionLinks,
  pairInstructionFiles,
} from "./instruction-file-links.js";
import { persistWrittenMaterializations } from "./materialization-ownership.js";
import { type LeftAlone, leftAloneMessage } from "./sync-replace-guard.js";
import { getPlatformSerializer } from "./platform-serializers.js";
import {
  DEFAULT_PLUGIN_RESOURCE_MODE,
  type PluginResourceMode,
} from "./plugin-resource-mode.js";
import { resourceIdentity } from "./reference-resources.js";
import { classifyManagedPathOwnership } from "./safe-file-removal.js";
import {
  dropPluginTranslatedResources,
  writeHarnessSyncPluginTranslationMarkers,
} from "./plugin-translation-marker.js";
import {
  persistScanResults,
  scanPlatform,
} from "./scanner.js";
import {
  collectManagedSkillPlacements,
  flattenUniqueFiles,
  pinSkillEmitsToExistingLivePaths,
  preferSharedSkillEmits,
} from "./shared-emit-paths.js";
import { ensureProjectForRoot, findProjectForRoot } from "./project-identity.js";

export type HarnessUnionSyncCode =
  | "no_registered_harnesses"
  | "need_two_harnesses";

export class HarnessUnionSyncError extends Error {
  readonly code: HarnessUnionSyncCode;

  constructor(code: HarnessUnionSyncCode, message: string) {
    super(message);
    this.name = "HarnessUnionSyncError";
    this.code = code;
  }
}

export interface SyncConfiguredHarnessesOptions {
  scope?: "global" | "project";
  projectRoot?: string;
  homeRoot?: string;
  dryRun?: boolean;
  pluginResourceMode?: PluginResourceMode;
}

export interface SyncConfiguredHarnessesResult {
  registered_harnesses: string[];
  conflict_policy: "last-write";
  platforms_synced: string[];
  files_written: number;
  harness_changes: HarnessSyncChangeCount[];
  conflicts: UnionConflict[];
  files: string[];
  plugin_resource_mode: PluginResourceMode;
  surface_warnings: SurfaceWarning[];
}

function resolvePluginResourceMode(
  override?: PluginResourceMode,
): PluginResourceMode {
  if (override) return override;
  try {
    return loadSettings(getHarnesstapDir()).harnessSync.pluginResources;
  } catch {
    return DEFAULT_PLUGIN_RESOURCE_MODE;
  }
}

function resolveConfiguredSelection(projectRoot?: string): {
  registered_harnesses: string[];
  cursor_skill_mode?: CursorSkillMode;
} {
  const global = getHarnessPreference();
  const project = projectRoot ? findProjectForRoot(projectRoot) : undefined;
  if (project) {
    const projectConfig = getProjectHarnessConfig(project.id);
    const registered = uniqueHarnessTargets(
      projectConfig?.registered_harnesses ?? [],
    );
    if (registered.length > 0) {
      return {
        registered_harnesses: registered,
        ...(projectConfig?.cursor_skill_mode
          ? { cursor_skill_mode: projectConfig.cursor_skill_mode }
          : {}),
      };
    }
  }

  const registered = uniqueHarnessTargets(global?.registered_harnesses ?? []);
  if (registered.length === 0) {
    throw new HarnessUnionSyncError(
      "no_registered_harnesses",
      "No harnesses configured. Run ht harness set --harnesses <slugs>.",
    );
  }

  return { registered_harnesses: registered };
}

function resourceMtimeMs(rootPath: string, source: string): number | undefined {
  if (!source) return undefined;
  const full = isAbsolute(source) ? source : join(rootPath, source);
  try {
    if (!existsSync(full)) return undefined;
    return statSync(full).mtimeMs;
  } catch {
    return undefined;
  }
}

async function scanConfiguredSlices(
  platformIds: readonly string[],
  target: SerializerTarget,
  rootPath: string,
): Promise<Array<{
  platformId: string;
  resources: ResourceCreateInput[];
  mtimesMs: Map<string, number>;
}>> {
  const slices = [];
  for (const platformId of platformIds) {
    let resources: ResourceCreateInput[];
    if (target === "global") {
      const serializer = getPlatformSerializer(platformId);
      const scanned = serializer.scanGlobal
        ? await serializer.scanGlobal(rootPath)
        : await serializer.scan(rootPath);
      resources = dropPluginTranslatedResources(rootPath, scanned);
    } else {
      const scan = await scanPlatform(platformId, rootPath);
      resources = scan.resources;
    }
    const mtimesMs = new Map<string, number>();
    for (const resource of resources) {
      const mtime = resourceMtimeMs(rootPath, resource.source);
      if (mtime !== undefined) {
        mtimesMs.set(resourceIdentity(resource), mtime);
      }
    }
    slices.push({ platformId, resources, mtimesMs });
  }
  return slices;
}

/**
 * Union resources from the registered harness set, resolve same-identity
 * conflicts with last-write, then materialize through existing serializers.
 */
export async function syncConfiguredHarnesses(
  options: SyncConfiguredHarnessesOptions = {},
): Promise<SyncConfiguredHarnessesResult> {
  const scope = options.scope ?? "global";
  const target: SerializerTarget = scope === "global" ? "global" : "project";
  const projectRoot = options.projectRoot
    ? resolve(options.projectRoot)
    : undefined;
  const rootPath =
    target === "global"
      ? (options.homeRoot ?? resolveHomeRoot())
      : (projectRoot ?? resolve("."));

  const selection = resolveConfiguredSelection(
    target === "project" ? rootPath : undefined,
  );
  const platforms = uniqueHarnessTargets(selection.registered_harnesses);
  if (platforms.length < 2) {
    throw new HarnessUnionSyncError(
      "need_two_harnesses",
      "Add another harness to sync.",
    );
  }

  const slices = await scanConfiguredSlices(platforms, target, rootPath);
  const unioned = unionHarnessResources(slices, "last-write");
  const emitResources = toPortableEmitResources(unioned.resources);
  const serializeOptions = selection.cursor_skill_mode
    ? { target, skillCursorMode: selection.cursor_skill_mode }
    : { target };
  const pluginResourceMode = resolvePluginResourceMode(options.pluginResourceMode);
  const portablePlatforms = portableHarnessesForPluginFanout(platforms);
  const homeRoot = options.homeRoot ?? resolveHomeRoot();

  const previousSkillPlacements = collectManagedSkillPlacements(rootPath);
  const skipSkillNames = new Set(previousSkillPlacements.keys());
  const pinFromPrevious = previousSkillPlacements.size > 0
    ? { previousManagedPlacements: previousSkillPlacements }
    : undefined;
  const generated = await generateFiles(
    emitResources,
    platforms,
    rootPath,
    pinFromPrevious
      ? { ...serializeOptions, ...pinFromPrevious }
      : serializeOptions,
  );
  const preferred = pinSkillEmitsToExistingLivePaths(
    rootPath,
    preferSharedSkillEmits(generated, platforms, target, { skipSkillNames }),
    platforms,
    target,
    pinFromPrevious,
  );

  const extraResults: ApplyResult[] = [];
  let skillHubPlans: ReturnType<typeof planPluginSkillHub> = [];
  let extracted: ExtractHostPluginMaterialResult = {
    skills: [],
    resources: [],
    resourcePlugins: new Map(),
  };
  if (target === "global" && portablePlatforms.length > 0) {
    const occupied = new Set(unioned.resources.map(resourceIdentity));
    extracted = await extractHostPluginMaterial(
      unioned.resources,
      homeRoot,
      occupied,
    );
    if (extracted.resources.length > 0) {
      const extraGenerated = await generateFiles(
        toPortableEmitResources(extracted.resources),
        portablePlatforms,
        rootPath,
        pinFromPrevious
          ? { ...serializeOptions, ...pinFromPrevious }
          : serializeOptions,
      );
      extraResults.push(
        ...pinSkillEmitsToExistingLivePaths(
          rootPath,
          preferSharedSkillEmits(extraGenerated, portablePlatforms, target, {
            skipSkillNames,
          }),
          portablePlatforms,
          target,
          pinFromPrevious,
        ),
      );
    }
    skillHubPlans = planPluginSkillHub(
      extracted.skills,
      portablePlatforms,
      target,
    );
  }

  const paired = pairInstructionFiles(
    flattenUniqueFiles([...preferred, ...extraResults]),
    pluginResourceMode,
  );
  const files = paired.files;
  const filePaths = [
    ...files.map((file) => file.path.replace(/\\/g, "/")),
    ...paired.links.map((link) => link.path),
    ...skillHubPlans.map((plan) => plan.skillMdPath),
  ].filter((path, index, all) => all.indexOf(path) === index);
  const harness_changes = countHarnessSyncChanges({
    platforms,
    slices,
    unionResources: unioned.resources,
    extracted,
  });

  const payload = {
    registered_harnesses: platforms,
    conflict_policy: "last-write" as const,
    platforms_synced: platforms,
    files_written: filePaths.length,
    harness_changes,
    conflicts: unioned.conflicts,
    files: filePaths,
    plugin_resource_mode: pluginResourceMode,
    surface_warnings: [...preferred, ...extraResults].flatMap(
      (result) => result.surface_warnings ?? [],
    ),
  };

  if (options.dryRun) {
    return payload;
  }

  let writtenByApply: Set<string>;
  if (target === "project") {
    const project = ensureProjectForRoot(rootPath);
    createSnapshot({
      project_id: project.id,
      label: `Before harness sync (${platforms.join(", ")})`,
      state: captureManagedSnapshotState({
        rootPath,
        resources: emitResources,
        generated: preferred,
      }),
    });
  }
  // Both targets write through the apply's ownership checks: a file that is
  // already there and that HarnessTap does not own is skipped, never
  // overwritten (shared configs are merged key by key and backed up).
  const materialized = await materializeFiles(files, rootPath, {
    conflictPolicy: "replace",
  });
  writtenByApply = new Set(
    materialized.writtenFiles.map((path) => path.replace(/\\/g, "/")),
  );
  payload.surface_warnings.push(
    ...skippedUnownedWarnings(rootPath, materialized, [...preferred, ...extraResults]),
  );
  // Links and hub folders replace only what the manifest says HarnessTap wrote
  // and nobody changed, with a backup; anything else is left and reported.
  const replaceApplyId = ulid();
  const linked = applyInstructionLinks(rootPath, paired.links, pluginResourceMode, {
    applyId: replaceApplyId,
  });
  const hub = materializeSkillHubPlan(rootPath, skillHubPlans, pluginResourceMode, {
    applyId: replaceApplyId,
  });
  for (const link of linked.linked) writtenByApply.add(link.path);
  payload.surface_warnings.push(
    ...leftAloneWarnings([...linked.left, ...hub.left], [...preferred, ...extraResults]),
  );
  await writeHarnessSyncPluginTranslationMarkers({
    rootPath,
    scope: target === "global" ? "global" : "project",
    extracted,
    skillHubPlans: hub.materialized,
    extraResults,
    portablePlatforms,
    target,
    serializeOptions,
  });

  const afterSlices = await scanConfiguredSlices(platforms, target, rootPath);
  persistScanResults(afterSlices, {
    conflictPolicy: "overwrite",
    originRef: rootPath,
  });

  // Record what the sync wrote under the real resource rows (the scan above
  // creates them), so a later sync updates its own files, removal treats them
  // like the apply's (hash-checked, backed up), and a file the user changed
  // since is skipped.
  persistWrittenMaterializations({
    scope: target === "global" ? "global" : "project",
    project_id: null,
    root_path: rootPath,
    platformResults: withResourceRowIds([...preferred, ...extraResults], [
      ...emitResources,
      ...toPortableEmitResources(extracted.resources),
    ]).map(
      (result: ApplyResult) => ({
        platformId: result.platformId,
        files: result.files,
        writtenPaths: result.files
          .map((file) => file.path.replace(/\\/g, "/"))
          .filter((path) => writtenByApply.has(path)),
      }),
    ),
  });

  return payload;
}

/** One warning per link or folder the sync left as it was (see `LeftAlone`). */
function leftAloneWarnings(
  left: readonly LeftAlone[],
  results: readonly ApplyResult[],
): SurfaceWarning[] {
  return left.map((item) => ({
    harness: results.find((result) => result.files.some((file) => file.path === item.path))
      ?.platformId ?? "",
    path: item.path,
    category: "unowned-file",
    message: leftAloneMessage(item),
    alias_harnesses: [],
  }));
}

/**
 * One warning per file the sync left alone because HarnessTap does not own it:
 * the user's own file, or one the user changed after a sync wrote it.
 */
function skippedUnownedWarnings(
  rootPath: string,
  materialized: MaterializationResult,
  results: readonly ApplyResult[],
): SurfaceWarning[] {
  const unchanged = new Set(materialized.unchangedFiles ?? []);
  const harnessOf = new Map<string, string>();
  const fileOf = new Map<string, SerializedFile>();
  for (const result of results) {
    for (const file of result.files) {
      if (!harnessOf.has(file.path)) harnessOf.set(file.path, result.platformId);
      if (!fileOf.has(file.path)) fileOf.set(file.path, file);
    }
  }
  // A file that already holds the bytes the sync would write needs no warning;
  // it stays the user's.
  const sameBytes = (path: string): boolean => {
    const file = fileOf.get(path);
    return file !== undefined && semanticallyMatchesExisting(join(rootPath, path), file);
  };
  return materialized.skippedFiles
    .filter((path) => !unchanged.has(path) && !sameBytes(path))
    .map((path) => ({
      harness: harnessOf.get(path) ?? "",
      path,
      category: "unowned-file",
      message: classifyManagedPathOwnership(rootPath, path) === "modified"
        ? `${path} changed after HarnessTap wrote it. Left it as it is.`
        : `${path} is already there and HarnessTap did not write it. Left it as it is.`,
      alias_harnesses: [],
    }));
}

/**
 * The results with each `sync:` ownership id replaced by the id of the
 * resource row of the same type, name and namespace; an ownership with no row
 * is dropped, so nothing is recorded for it.
 */
function withResourceRowIds(
  results: readonly ApplyResult[],
  emitted: readonly Resource[],
): ApplyResult[] {
  const rowIds = new Map<string, string | undefined>();
  for (const resource of emitted) {
    if (rowIds.has(resource.id)) continue;
    rowIds.set(resource.id, findResourceByKey(resource.type, resource.name, resource.namespace ?? "")?.id);
  }
  return results.map((result) => ({
    ...result,
    files: result.files.map((file) => {
      if (!file.ownership?.length) return file;
      const ownership = file.ownership.flatMap((entry) => {
        const id = entry.resource_id.startsWith("sync:") ? rowIds.get(entry.resource_id) : entry.resource_id;
        return id ? [{ ...entry, resource_id: id }] : [];
      });
      return { ...file, ownership };
    }),
  }));
}
