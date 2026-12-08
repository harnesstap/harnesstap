import { lstatSync, mkdirSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import type { ResourceCreateInput } from "../types.js";
import type { ApplyResult } from "./applier.js";
import type { SkillHubPlan } from "./host-plugin-material.js";
import type { ExtractHostPluginMaterialResult } from "./host-plugin-material.js";
import { getPlatformSerializer } from "./platform-serializers.js";
import { resourceIdentity } from "./reference-resources.js";
import type { SerializerTarget, SerializeOptions } from "../types.js";
import { toPortableEmitResources } from "./harness-resource-union.js";
import {
  findPluginPinResourceIdByOriginRef,
  matchesPluginPinMaterialization,
  upsertPluginPinMaterialization,
} from "../models/plugin-pin-materialization.js";
import type { MaterializationScope } from "../types.js";
import {
  PLUGIN_TRANSLATION_SCHEMA,
  type PluginTranslationMarkerEntry,
  type PluginTranslationMarkerFile,
} from "./plugin-translation-source.js";
import { readPluginTranslationMarker } from "./plugin-translation-marker-file.js";
import { hashFolder } from "./sync-replace-guard.js";

function resolveConfiguredPath(rootPath: string, configuredPath: string): string {
  return configuredPath.startsWith("~/")
    ? join(rootPath, configuredPath.slice(2))
    : join(rootPath, configuredPath);
}

export { readPluginTranslationMarker } from "./plugin-translation-marker-file.js";

export {
  PLUGIN_TRANSLATION_SCHEMA,
  type PluginTranslationMarkerEntry,
  type PluginTranslationMarkerFile,
  type PluginTranslationSource,
  pluginTranslationSourceFromPin,
} from "./plugin-translation-source.js";

function entryKey(entry: Pick<PluginTranslationMarkerEntry, "type" | "name">): string {
  return `${entry.type}:${entry.name}`;
}

function writeMarkerFile(markerPath: string, entries: PluginTranslationMarkerEntry[]): void {
  mkdirSync(dirname(markerPath), { recursive: true });
  const file: PluginTranslationMarkerFile = {
    schema: PLUGIN_TRANSLATION_SCHEMA,
    entries,
  };
  writeFileSync(markerPath, `${JSON.stringify(file, null, 2)}\n`, "utf8");
}

const PLUGIN_SOURCE_SEGMENTS = ["/plugins/cache/", "/plugins/marketplaces/"];

/**
 * A marker goes only where no `.harnesstap` exists yet or the one there is a
 * HarnessTap marker, and never into a host plugin's own folder (a link in the
 * skills hub leads there): those files are not the sync's to change.
 */
function markerMayBeWritten(markerDirectory: string, markerPath: string): boolean {
  try {
    const real = `${realpathSync(markerDirectory).replace(/\\/g, "/")}/`;
    if (PLUGIN_SOURCE_SEGMENTS.some((segment) => real.includes(segment))) return false;
  } catch {
    // The folder does not exist yet: nothing there to be a plugin folder.
  }
  try {
    lstatSync(markerPath);
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT";
  }
  return readPluginTranslationMarker(markerPath) !== null;
}

/**
 * Skill directories get an exclusive marker; shared parent dirs merge entries.
 * Returns false when the marker was left unwritten (see `markerMayBeWritten`).
 */
export function writePluginTranslationMarker(
  markerDirectory: string,
  entry: PluginTranslationMarkerEntry,
  options?: { exclusive?: boolean },
): boolean {
  const markerPath = join(markerDirectory, ".harnesstap");
  if (!markerMayBeWritten(markerDirectory, markerPath)) return false;
  if (options?.exclusive) {
    writeMarkerFile(markerPath, [entry]);
    return true;
  }
  const existing = readPluginTranslationMarker(markerPath);
  const byKey = new Map<string, PluginTranslationMarkerEntry>();
  for (const prior of existing?.entries ?? []) {
    byKey.set(entryKey(prior), prior);
  }
  byKey.set(entryKey(entry), entry);
  writeMarkerFile(markerPath, [...byKey.values()]);
  return true;
}

function markerDirectoryForSource(
  rootPath: string,
  resource: Pick<ResourceCreateInput, "type" | "source">,
): string | null {
  const source = resource.source?.trim();
  if (!source) return null;
  const absolute = resolveConfiguredPath(rootPath, source);
  if (resource.type === "skill") {
    const normalized = source.replace(/\\/g, "/");
    if (normalized.endsWith("/SKILL.md") || normalized.endsWith("SKILL.md")) {
      return dirname(absolute);
    }
    return absolute;
  }
  return dirname(absolute);
}

function resourceMatchesMarkerEntry(
  resource: Pick<ResourceCreateInput, "type" | "name">,
  entry: PluginTranslationMarkerEntry,
): boolean {
  return entry.type === resource.type && entry.name === resource.name;
}

export function isPluginTranslatedResource(
  rootPath: string,
  resource: ResourceCreateInput,
): boolean {
  if (matchesPluginPinMaterialization(rootPath, resource)) {
    return true;
  }
  const markerDir = markerDirectoryForSource(rootPath, resource);
  if (!markerDir) return false;
  const marker = readPluginTranslationMarker(join(markerDir, ".harnesstap"));
  if (!marker) return false;
  return marker.entries.some((entry) => resourceMatchesMarkerEntry(resource, entry));
}

export function dropPluginTranslatedResources(
  rootPath: string,
  resources: readonly ResourceCreateInput[],
): ResourceCreateInput[] {
  return resources.filter((resource) => !isPluginTranslatedResource(rootPath, resource));
}

function recordTranslationProvenance(input: {
  scope: MaterializationScope;
  rootPath: string;
  relativePath: string;
  entry: PluginTranslationMarkerEntry;
}): void {
  const pinId = findPluginPinResourceIdByOriginRef(input.entry.origin_ref);
  upsertPluginPinMaterialization({
    scope: input.scope,
    root_path: input.rootPath,
    relative_path: input.relativePath.replace(/\\/g, "/"),
    origin_ref: input.entry.origin_ref,
    resource_type: input.entry.type,
    resource_name: input.entry.name,
    plugin_pin_resource_id: pinId,
  });
}

export async function writeHarnessSyncPluginTranslationMarkers(input: {
  rootPath: string;
  scope: MaterializationScope;
  extracted: ExtractHostPluginMaterialResult;
  skillHubPlans: readonly SkillHubPlan[];
  extraResults: readonly ApplyResult[];
  portablePlatforms: readonly string[];
  target: SerializerTarget;
  serializeOptions?: Omit<SerializeOptions, "target">;
}): Promise<void> {
  const skillPluginByName = new Map(
    input.extracted.skills.map((skill) => [skill.name, skill.plugin]),
  );

  for (const plan of input.skillHubPlans) {
    const skillName = plan.destDir.replace(/\\/g, "/").split("/").pop() ?? "";
    const plugin = skillPluginByName.get(skillName);
    if (!plugin || !skillName) continue;
    const entry: PluginTranslationMarkerEntry = {
      ...plugin,
      type: "skill",
      name: skillName,
    };
    // A link leads into the plugin's own folder, which is never written to.
    // A folder HarnessTap copied records its hash, so a later sync can tell
    // whether the user changed it.
    const hubDir = join(input.rootPath, plan.destDir);
    if (!lstatSync(hubDir).isSymbolicLink()) {
      writePluginTranslationMarker(
        hubDir,
        { ...entry, content_hash: hashFolder(hubDir) },
        { exclusive: true },
      );
    }
    recordTranslationProvenance({
      scope: input.scope,
      rootPath: input.rootPath,
      relativePath: plan.destDir,
      entry,
    });
    recordTranslationProvenance({
      scope: input.scope,
      rootPath: input.rootPath,
      relativePath: plan.skillMdPath,
      entry,
    });
  }

  const serializedPaths = new Set<string>();
  for (const result of input.extraResults) {
    for (const file of result.files) {
      serializedPaths.add(file.path.replace(/\\/g, "/"));
    }
  }

  for (const resource of input.extracted.resources) {
    const plugin = input.extracted.resourcePlugins.get(resourceIdentity(resource));
    if (!plugin) continue;
    const portable = toPortableEmitResources([resource]);
    for (const platformId of input.portablePlatforms) {
      const serializer = getPlatformSerializer(platformId);
      const files = await serializer.serialize(
        portable,
        input.rootPath,
        { target: input.target, ...input.serializeOptions },
      );
      for (const file of files) {
        const relative = file.path.replace(/\\/g, "/");
        if (!serializedPaths.has(relative)) continue;
        const absolute = join(input.rootPath, relative);
        const markerDir = relative.endsWith("/SKILL.md")
          ? dirname(absolute)
          : dirname(absolute);
        const entry: PluginTranslationMarkerEntry = {
          ...plugin,
          type: resource.type,
          name: resource.name,
        };
        writePluginTranslationMarker(markerDir, entry, {
          exclusive: relative.endsWith("/SKILL.md"),
        });
        recordTranslationProvenance({
          scope: input.scope,
          rootPath: input.rootPath,
          relativePath: relative,
          entry,
        });
      }
    }
  }
}
