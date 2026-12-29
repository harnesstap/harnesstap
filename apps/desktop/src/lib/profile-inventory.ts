import { duplicatePluginNames, formatResourceDisplayName } from "./resource-display";
import { filterContentsResourcesBySearch } from "./resource-search";
import {
  ALL_RESOURCE_TYPE_TAB,
  RESOURCE_TYPE_TAB_ORDER,
  countResourceTypeTabs,
  foldResourceTypeTab,
  type TypeTabAttention,
} from "./resource-type-tabs";
import {
  preferredFileChangeForResource,
  type ProfileResourceListRow,
} from "./contents-diff";
import type {
  DriftFileChange,
  ProfileContentsResource,
} from "./types";

export const PROFILE_INVENTORY_SECTION_ORDER = [
  "not_in_profile",
  "inactive",
  "active",
] as const;

/** Compact chip height for wrap clusters (name + trailing icon actions). */
export const INVENTORY_CHIP_HEIGHT_PX = 26;

/**
 * Wrap chips have no stable row height. Virtualize type-subsection blocks
 * only when a status panel has this many items or more; otherwise paint the
 * wrap like Harnesses.
 */
export const INVENTORY_CHIP_VIRTUALIZE_MIN_ITEMS = 80;

/** Parallel Add all / Activate all workers per tick. */
export const MUTATION_CHUNK_SIZE = 4;

export type ProfileInventorySectionId =
  (typeof PROFILE_INVENTORY_SECTION_ORDER)[number];

const SHARED_FILE_RESOURCE_TYPES = new Set(["mcp_server", "permission", "hook", "env_var"]);
const CONTENT_DELTA_CHIP_TYPES = new Set([
  ...SHARED_FILE_RESOURCE_TYPES,
  "skill",
  "agent",
]);

export interface ProfileInventoryItem {
  section: ProfileInventorySectionId;
  key: string;
  type: string;
  label: string;
  resource: ProfileContentsResource;
  pluginId?: string;
  pluginName?: string;
  drifted: boolean;
  driftChange?: DriftFileChange;
}

export type ProfileInventoryOpenTarget =
  | { kind: "plugin-package"; name: string }
  | { kind: "resource"; resource: ProfileContentsResource };

/**
 * Plugin package membership rows belong in Library plugin details (by name).
 * Their `resource.id` is the plugin ULID, not a library resource id.
 */
export function profileInventoryOpenTarget(
  item: Pick<ProfileInventoryItem, "type" | "label" | "pluginId" | "resource">,
): ProfileInventoryOpenTarget {
  const isPluginPackage =
    item.type === "plugin"
    && item.resource.type === "plugin"
    && !item.pluginId;
  if (isPluginPackage) {
    const name = item.resource.name.trim() || item.label.trim();
    return { kind: "plugin-package", name };
  }
  return { kind: "resource", resource: item.resource };
}

export interface PartitionProfileInventoryInput {
  profileRows: ProfileResourceListRow[];
  liveRows: ProfileResourceListRow[];
  notStaged: ProfileContentsResource[];
  fileChanges?: DriftFileChange[];
}

export function membershipKey(
  resource: Pick<ProfileContentsResource, "type" | "name">,
): string {
  return `${resource.type}:${resource.name}`;
}

function harnessSourceLabel(scope: ProfileContentsResource["harness_scope"]): string {
  if (!scope || scope === "all" || scope.length === 0) {
    return "";
  }
  return scope.join(",");
}

function pluginLabelResource(
  resource: ProfileContentsResource,
  peers: readonly ProfileContentsResource[],
): ProfileContentsResource {
  if (resource.type !== "plugin") {
    return resource;
  }
  const sameName = peers.filter(
    (row) => row.type === "plugin" && row.name === resource.name,
  );
  if (sameName.length < 2) {
    return resource;
  }
  const refs = new Set(sameName.map((row) => row.origin_ref?.trim() ?? ""));
  const originDistinguishes =
    refs.size === sameName.length && [...refs].every((ref) => ref.includes("@"));
  if (originDistinguishes) {
    return resource;
  }
  const scopes = new Set(sameName.map((row) => harnessSourceLabel(row.harness_scope)));
  const scope = harnessSourceLabel(resource.harness_scope);
  if (scopes.size === sameName.length && scope) {
    return { ...resource, origin_ref: undefined, namespace: scope };
  }
  return resource;
}

/** `name@marketplace` in its two parts. A leading `@` is part of the name. */
function splitPluginRef(ref: string): { name: string; marketplace: string } {
  const at = ref.lastIndexOf("@");
  return at > 0
    ? { name: ref.slice(0, at), marketplace: ref.slice(at + 1) }
    : { name: ref, marketplace: "" };
}

function isPluginRef(resource: ProfileContentsResource): boolean {
  return resource.type === "plugin" || resource.type === "plugin_pin";
}

/** The `@marketplace` of a ref shows only when another marketplace has a plugin of that name. */
function pluginRefLabel(
  ref: string,
  peers: readonly ProfileContentsResource[],
): string {
  const { name, marketplace } = splitPluginRef(ref);
  const collides = peers.some((peer) => {
    if (!isPluginRef(peer)) {
      return false;
    }
    const other = splitPluginRef(peer.name);
    return other.name === name && other.marketplace !== "" && other.marketplace !== marketplace;
  });
  return collides ? ref : name;
}

function inventoryLabel(
  resource: ProfileContentsResource,
  peers: readonly ProfileContentsResource[],
  duplicateNames: ReadonlySet<string>,
): string {
  if (isPluginRef(resource) && splitPluginRef(resource.name).marketplace) {
    return pluginRefLabel(resource.name, peers);
  }
  return formatResourceDisplayName(pluginLabelResource(resource, peers), {
    disambiguatePlugin: resource.type === "plugin" && duplicateNames.has(resource.name),
  });
}

function resourceFromRow(row: ProfileResourceListRow): ProfileContentsResource {
  switch (row.kind) {
    case "plugin":
      return {
        type: "plugin",
        name: row.plugin.name,
        id: row.plugin.attachment_id ?? row.plugin.id,
        source: row.plugin.id,
        ...(row.plugin.harness_scope ? { harness_scope: row.plugin.harness_scope } : {}),
        ...(row.plugin.origin_ref ? { origin_ref: row.plugin.origin_ref } : {}),
        ...(row.plugin.namespace ? { namespace: row.plugin.namespace } : {}),
      };
    case "pin":
      return {
        type: "plugin_pin",
        name: row.pin.ref,
        id: row.pin.attachment_id ?? row.pin.ref,
        source: row.pin.version_constraint,
        ...(row.pin.harness_scope ? { harness_scope: row.pin.harness_scope } : {}),
      };
    case "resource":
      return row.resource;
    default: {
      const neverRow: never = row;
      return neverRow;
    }
  }
}

function rowAliases(row: ProfileResourceListRow): string[] {
  switch (row.kind) {
    case "plugin":
      return [
        membershipKey({ type: "plugin", name: row.plugin.name }),
        membershipKey({ type: "plugin", name: row.plugin.id }),
      ];
    case "pin":
      return [
        membershipKey({ type: "plugin_pin", name: row.pin.ref }),
        membershipKey({ type: "plugin", name: row.pin.ref }),
        // `name@marketplace` pins cover the installed plugin `name`.
        membershipKey({ type: "plugin", name: row.pin.ref.split("@")[0] ?? row.pin.ref }),
      ];
    case "resource":
      return [membershipKey(row.resource)];
    default: {
      const neverRow: never = row;
      return neverRow;
    }
  }
}

function collectKeys(rows: ProfileResourceListRow[]): Set<string> {
  const keys = new Set<string>();
  for (const row of rows) {
    for (const alias of rowAliases(row)) {
      keys.add(alias);
    }
  }
  return keys;
}

/** Direct rows plus nested contents of attached plugins (coverage, not listing). */
export function coveredProfileMembershipKeys(
  rows: ProfileResourceListRow[],
): Set<string> {
  const keys = collectKeys(rows);
  for (const row of rows) {
    if (row.kind !== "plugin") {
      continue;
    }
    for (const resource of row.plugin.resources ?? []) {
      keys.add(membershipKey(resource));
    }
  }
  return keys;
}

function fileChangeForResource(
  resource: ProfileContentsResource,
  fileChanges: DriftFileChange[],
  liveUpdate?: ProfileContentsResource,
): DriftFileChange | undefined {
  return (
    preferredFileChangeForResource(resource, fileChanges)
    ?? (liveUpdate
      ? preferredFileChangeForResource(liveUpdate, fileChanges)
      : undefined)
  );
}

export function partitionProfileInventory(
  input: PartitionProfileInventoryInput,
): {
  notInProfile: ProfileInventoryItem[];
  inactive: ProfileInventoryItem[];
  active: ProfileInventoryItem[];
} {
  const liveKeys = collectKeys(input.liveRows);
  const coveredKeys = coveredProfileMembershipKeys(input.profileRows);
  const fileChanges = input.fileChanges ?? [];
  const profileResources = input.profileRows.map((row) => resourceFromRow(row));
  const labelPeers = [...profileResources, ...input.notStaged];
  const duplicateNames = duplicatePluginNames(labelPeers);
  const driftedKeys = new Set<string>();
  const notStagedUpdates = new Map<string, ProfileContentsResource>();
  const notInProfile: ProfileInventoryItem[] = [];
  const listedNotInProfile = new Set<string>();

  for (const resource of input.notStaged) {
    const key = membershipKey(resource);
    if (resource.not_staged_kind === "update") {
      driftedKeys.add(key);
      notStagedUpdates.set(key, resource);
      continue;
    }
    if (coveredKeys.has(key) || listedNotInProfile.has(key)) {
      continue;
    }
    listedNotInProfile.add(key);
    const driftChange = fileChangeForResource(resource, fileChanges);
    notInProfile.push({
      section: "not_in_profile",
      key: `not-in-profile:${key}`,
      type: resource.type,
      label: inventoryLabel(resource, labelPeers, duplicateNames),
      resource,
      drifted: false,
      ...(driftChange ? { driftChange } : {}),
    });
  }

  const inactive: ProfileInventoryItem[] = [];
  const active: ProfileInventoryItem[] = [];

  for (const row of input.profileRows) {
    const resource = resourceFromRow(row);
    const key = membershipKey(resource);
    const onHarness = rowAliases(row).some((alias) => liveKeys.has(alias));
    const liveUpdate = notStagedUpdates.get(key);
    const driftChange = fileChangeForResource(resource, fileChanges, liveUpdate);
    const fingerprintDrift =
      !CONTENT_DELTA_CHIP_TYPES.has(resource.type) && driftedKeys.has(key);
    const drifted = fingerprintDrift || Boolean(driftChange);
    const item: ProfileInventoryItem = {
      section: onHarness ? "active" : "inactive",
      key: row.key,
      type: row.type,
      label: inventoryLabel(resource, labelPeers, duplicateNames),
      resource,
      pluginId: row.kind === "resource" ? row.pluginId : undefined,
      pluginName: row.kind === "resource" ? row.pluginName : undefined,
      drifted: onHarness && drifted,
      ...(onHarness && driftChange ? { driftChange } : {}),
    };
    if (onHarness) {
      active.push(item);
    } else {
      inactive.push(item);
    }
  }

  return { notInProfile, inactive, active };
}

export interface ProfileDiskSnapshotPlan {
  toAdd: ProfileContentsResource[];
  toRemove: Array<{ resource: ProfileContentsResource; pluginId?: string }>;
  commitPaths: string[];
}

/** Add / remove / commit so the profile snapshot matches live disk. */
export function planProfileDiskSnapshot(
  parts: {
    notInProfile: ProfileInventoryItem[];
    inactive: ProfileInventoryItem[];
    active: ProfileInventoryItem[];
  },
  fileChanges: DriftFileChange[] = [],
): ProfileDiskSnapshotPlan {
  const commitPaths: string[] = [];
  const seen = new Set<string>();
  const addPath = (path: string | undefined) => {
    const next = path?.trim();
    if (!next || seen.has(next)) {
      return;
    }
    seen.add(next);
    commitPaths.push(next);
  };
  for (const item of parts.active) {
    if (!item.drifted) {
      continue;
    }
    addPath(item.driftChange?.path ?? item.resource.source);
  }
  for (const change of fileChanges) {
    if (change.type === "modified") {
      addPath(change.path);
    }
  }
  return {
    toAdd: parts.notInProfile.map((item) => item.resource),
    toRemove: parts.inactive.map((item) => ({
      resource: item.resource,
      ...(item.pluginId ? { pluginId: item.pluginId } : {}),
    })),
    commitPaths,
  };
}

export function profileDiskSnapshotHasWork(plan: ProfileDiskSnapshotPlan): boolean {
  return plan.toAdd.length > 0 || plan.toRemove.length > 0 || plan.commitPaths.length > 0;
}

/** Inventory row caption. Omit when the owner is the profile already on screen. */
export function inventoryMembershipCaption(
  pluginName: string | undefined,
  profileName: string | null | undefined,
): string | null {
  const owner = pluginName?.trim();
  if (!owner) {
    return null;
  }
  const profile = profileName?.trim();
  if (profile && owner === profile) {
    return null;
  }
  return `in ${owner}`;
}

export interface ProfileInventoryTypeGroup {
  type: string;
  items: ProfileInventoryItem[];
}

/** Type-tab order inside a status panel. Pins fold into Plugins. */
export function groupProfileInventoryByType(
  items: readonly ProfileInventoryItem[],
): ProfileInventoryTypeGroup[] {
  const buckets = new Map<string, ProfileInventoryItem[]>();
  for (const item of items) {
    const type = foldResourceTypeTab(item.type);
    const list = buckets.get(type);
    if (list) {
      list.push(item);
    } else {
      buckets.set(type, [item]);
    }
  }
  const groups: ProfileInventoryTypeGroup[] = [];
  const seen = new Set<string>();
  for (const type of RESOURCE_TYPE_TAB_ORDER) {
    const list = buckets.get(type);
    if (list && list.length > 0) {
      groups.push({ type, items: list });
      seen.add(type);
    }
  }
  for (const [type, list] of buckets) {
    if (!seen.has(type) && list.length > 0) {
      groups.push({ type, items: list });
    }
  }
  return groups;
}

export function filterProfileInventoryItems(
  items: ProfileInventoryItem[],
  search: string,
  typeTab: string | null,
): ProfileInventoryItem[] {
  const typed =
    typeTab === null
      ? items
      : items.filter((item) => foldResourceTypeTab(item.type) === typeTab);
  if (!search.trim()) {
    return typed;
  }
  const matched = new Set(
    filterContentsResourcesBySearch(
      typed.map((item) => item.resource),
      search,
    ).map((resource) => membershipKey(resource)),
  );
  return typed.filter((item) => matched.has(membershipKey(item.resource)));
}

/** Type-tab counts for the same item set as the inventory list (search-scoped). */
export function countInventoryTypeTabs(
  items: ProfileInventoryItem[],
): Map<string, number> {
  return countResourceTypeTabs(items.map((item) => item.type));
}

export function collectTypeTabAttention(
  items: ProfileInventoryItem[],
): Map<string, TypeTabAttention> {
  const byType = new Map<string, TypeTabAttention>();
  const all: TypeTabAttention = { toAdd: 0, inactive: 0 };
  for (const item of items) {
    if (item.section !== "not_in_profile" && item.section !== "inactive") {
      continue;
    }
    const type = foldResourceTypeTab(item.type);
    const bucket = byType.get(type) ?? { toAdd: 0, inactive: 0 };
    if (item.section === "not_in_profile") {
      bucket.toAdd += 1;
      all.toAdd += 1;
    } else {
      bucket.inactive += 1;
      all.inactive += 1;
    }
    byType.set(type, bucket);
  }
  if (all.toAdd > 0 || all.inactive > 0) {
    byType.set(ALL_RESOURCE_TYPE_TAB, all);
  }
  return byType;
}

export function applyOptimisticInventoryMoves(
  items: ProfileInventoryItem[],
  moves: ReadonlyMap<string, ProfileInventorySectionId>,
): ProfileInventoryItem[] {
  return items.map((item) => {
    const next = moves.get(membershipKey(item.resource));
    if (!next || next === item.section) {
      return item;
    }
    return { ...item, section: next };
  });
}

export async function settleInChunks<T>(
  items: readonly T[],
  chunkSize: number,
  worker: (item: T) => Promise<void>,
  onProgress?: (done: number, total: number) => void,
): Promise<PromiseSettledResult<void>[]> {
  const results: PromiseSettledResult<void>[] = [];
  const total = items.length;
  const size = Math.max(1, chunkSize);
  for (let index = 0; index < items.length; index += size) {
    const chunk = items.slice(index, index + size);
    const settled = await Promise.allSettled(chunk.map((item) => worker(item)));
    results.push(...settled);
    onProgress?.(results.length, total);
  }
  return results;
}
