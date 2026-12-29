import { resourceTypeGlyph, type TypeGlyph } from "./type-glyph";

/** Canonical type-tab order for Library and other typed inventories. */
export const RESOURCE_TYPE_TAB_ORDER = [
  "plugin",
  "mcp_server",
  "skill",
  "agent",
  "rule",
  "command",
  "hook",
  "instruction",
  "permission",
  "env_var",
  "model_config",
  "plugin_ref",
] as const;

export type ResourceTypeTabId = (typeof RESOURCE_TYPE_TAB_ORDER)[number];

export const ALL_RESOURCE_TYPE_TAB = "all";

export type ResourceTypeTabGlyph = TypeGlyph | "layout-grid";

/**
 * Tab glyph ids. Sparkles is skill only; plugins use Layers, plugin refs
 * Package, instructions FileText.
 */
export function resourceTypeTabGlyph(type: string): ResourceTypeTabGlyph {
  if (type === ALL_RESOURCE_TYPE_TAB) {
    return "layout-grid";
  }
  return resourceTypeGlyph(type);
}

const KNOWN_TAB_TYPES = new Set<string>(RESOURCE_TYPE_TAB_ORDER);

/** Pin rows share the Plugins tab. */
const RESOURCE_TYPE_TAB_FOLD: Record<string, string> = {
  plugin_pin: "plugin",
};

/** Alias tabs: hidden when empty, even where every type shows. */
const ALIAS_TAB_TYPES = new Set<string>(["plugin_ref"]);

/** Fold pin (and other aliases) into the tab they belong to. */
export function foldResourceTypeTab(type: string): string {
  return RESOURCE_TYPE_TAB_FOLD[type] ?? type;
}

function tabHasItems(type: string, counts: ReadonlyMap<string, number>): boolean {
  return (counts.get(type) ?? 0) > 0;
}

/** Short human labels for type tabs (Desktop voice). */
export function resourceTypeTabLabel(type: string): string {
  switch (type) {
    case ALL_RESOURCE_TYPE_TAB:
      return "All";
    case "plugin":
      return "Plugins";
    case "mcp_server":
      return "MCPs";
    case "skill":
      return "Skills";
    case "agent":
      return "Subagents";
    case "rule":
      return "Rules";
    case "command":
      return "Commands";
    case "hook":
      return "Hooks";
    case "instruction":
      return "Instructions";
    case "permission":
      return "Permissions";
    case "env_var":
      return "Env vars";
    case "model_config":
      return "Model config";
    case "plugin_ref":
      return "Plugin refs";
    case "plugin_pin":
      return "Plugin pins";
    default:
      return type.replaceAll("_", " ");
  }
}

export function countResourceTypeTabs(
  types: Iterable<string>,
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const type of types) {
    const folded = foldResourceTypeTab(type);
    counts.set(folded, (counts.get(folded) ?? 0) + 1);
  }
  return counts;
}

/** Fold inventory `type_counts` records into tab keys (pins share Plugins). */
export function typeTabCountsFromRecord(
  record: Readonly<Record<string, number>>,
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const [type, n] of Object.entries(record)) {
    if (n <= 0) {
      continue;
    }
    const folded = foldResourceTypeTab(type);
    counts.set(folded, (counts.get(folded) ?? 0) + n);
  }
  return counts;
}

export type ResourceTypeTabEmptyMode = "hide" | "disable" | "show";

export type TypeTabZeroSurface = "library" | "profile" | "project" | "harness";

export type ResourceTypeTabOptions = {
  /** When false, omit the All tab even if several types are present. Default true. */
  includeAll?: boolean;
  /**
   * hide (default): presence-filter empty types.
   * disable: always keep All; zero-count types are still hidden.
   * show (Library): always keep All and every type, zero-count ones included.
   */
  emptyMode?: ResourceTypeTabEmptyMode;
  /** Muted zero-count tooltip. Default profile. */
  emptySurface?: TypeTabZeroSurface;
};

/** Library type strip: All plus every type, empty ones muted. */
export const LIBRARY_RESOURCE_TYPE_TAB_OPTIONS: ResourceTypeTabOptions = {
  includeAll: true,
  emptyMode: "show",
  emptySurface: "library",
};

function includeAllTab(options?: ResourceTypeTabOptions): boolean {
  return options?.includeAll !== false;
}

function emptyMode(options?: ResourceTypeTabOptions): ResourceTypeTabEmptyMode {
  return options?.emptyMode ?? "hide";
}

function showsEmptyCanonicalTabs(mode: ResourceTypeTabEmptyMode): boolean {
  switch (mode) {
    case "hide":
      return false;
    case "disable":
    case "show":
      return true;
    default: {
      const neverMode: never = mode;
      return neverMode;
    }
  }
}

function emptyTabUsesZeroStateCopy(mode: ResourceTypeTabEmptyMode): boolean {
  switch (mode) {
    case "hide":
      return false;
    case "disable":
    case "show":
      return true;
    default: {
      const neverMode: never = mode;
      return neverMode;
    }
  }
}

/** #403 / DT-19 empty-tab tooltips. One function; no duplicate strings in ui-copy. */
export function typeTabZeroStateCopy(
  type: string,
  surface: TypeTabZeroSurface,
): string {
  if (type === ALL_RESOURCE_TYPE_TAB) {
    switch (surface) {
      case "profile":
      case "library":
      case "project":
        return "No resources yet";
      case "harness":
        return "No resources";
      default: {
        const neverSurface: never = surface;
        return neverSurface;
      }
    }
  }
  const unit = resourceTypeTabUnit(type, 0);
  switch (surface) {
    case "library":
      return `No ${unit} in your library yet`;
    case "profile":
      return `No ${unit} in this profile yet`;
    case "project":
      return `No ${unit} in this project yet`;
    case "harness":
      return `No ${unit} on this harness yet`;
    default: {
      const neverSurface: never = surface;
      return neverSurface;
    }
  }
}

function extraPresentTabs(counts: ReadonlyMap<string, number>): string[] {
  return [...counts.keys()]
    .filter((type) => !KNOWN_TAB_TYPES.has(type) && tabHasItems(type, counts))
    .sort((left, right) => left.localeCompare(right));
}

function everyResourceTypeTab(counts: ReadonlyMap<string, number>): string[] {
  return [
    ...RESOURCE_TYPE_TAB_ORDER.filter(
      (type) => !ALIAS_TAB_TYPES.has(type) || tabHasItems(type, counts),
    ),
    ...extraPresentTabs(counts),
  ];
}

function presentResourceTypeTabs(counts: ReadonlyMap<string, number>): string[] {
  const present: string[] = [];
  for (const type of RESOURCE_TYPE_TAB_ORDER) {
    if (tabHasItems(type, counts)) {
      present.push(type);
    }
  }
  present.push(...extraPresentTabs(counts));
  return present;
}

/**
 * Presence-filtered tabs: hide empty types. Show All only when at least two
 * types are present, unless `includeAll` is false.
 * `emptyMode: "disable"` or `"show"` always keeps All, even with one type or none.
 * `"show"` also keeps every type, so an empty one reads as empty, not missing.
 */
export function visibleResourceTypeTabs(
  counts: ReadonlyMap<string, number>,
  options?: ResourceTypeTabOptions,
): string[] {
  if (showsEmptyCanonicalTabs(emptyMode(options))) {
    // Profile surfaces hide zero-count types (review P1-12); Library never does.
    const tabs =
      emptyMode(options) === "show"
        ? everyResourceTypeTab(counts)
        : presentResourceTypeTabs(counts);
    if (includeAllTab(options)) {
      return [ALL_RESOURCE_TYPE_TAB, ...tabs];
    }
    return tabs;
  }
  const present = presentResourceTypeTabs(counts);
  if (includeAllTab(options) && present.length >= 2) {
    return [ALL_RESOURCE_TYPE_TAB, ...present];
  }
  return present;
}

/**
 * Selected type, or null (All / the full present set) when the All tab applies.
 * When All is hidden, never stay on `all`: keep a still-present type, else the
 * first presence-filtered type.
 */
export function resolveResourceTypeTab(
  selected: string | null,
  counts: ReadonlyMap<string, number>,
  options?: ResourceTypeTabOptions,
): string | null {
  const visible = visibleResourceTypeTabs(counts, options);
  const present = visible.filter((type) => type !== ALL_RESOURCE_TYPE_TAB);
  const selectedHasItems =
    selected !== null
    && selected !== ALL_RESOURCE_TYPE_TAB
    && (counts.get(selected) ?? 0) > 0;
  if (
    selected !== null &&
    selected !== ALL_RESOURCE_TYPE_TAB &&
    visible.includes(selected)
    && (!resourceTypeTabLocksEmpty(emptyMode(options)) || selectedHasItems)
  ) {
    return selected;
  }
  if (!includeAllTab(options)) {
    return present[0] ?? null;
  }
  return null;
}

/**
 * Empty/disabled styling for a type pill. Count > 0 is never empty-disabled.
 * A parent `disabled` on the tab group is separate (loading / whole-control lock).
 */
export function resourceTypeTabEmptyDisabled(
  type: string,
  counts: ReadonlyMap<string, number>,
): boolean {
  if (type === ALL_RESOURCE_TYPE_TAB) {
    return false;
  }
  return resourceTypeTabItemCount(type, counts) <= 0;
}

/** Empty pills stay visible but are not a filter target (DT-19 / #354). */
export function resourceTypeTabLocksEmpty(
  mode: ResourceTypeTabEmptyMode,
): boolean {
  switch (mode) {
    case "hide":
      return false;
    case "disable":
    case "show":
      return true;
    default: {
      const neverMode: never = mode;
      return neverMode;
    }
  }
}

export function resourceTypeTabItemCount(
  type: string,
  counts: ReadonlyMap<string, number>,
): number {
  if (type === ALL_RESOURCE_TYPE_TAB) {
    let total = 0;
    for (const n of counts.values()) {
      total += n;
    }
    return total;
  }
  return counts.get(type) ?? 0;
}

export const TYPE_TABS_LESS_LABEL = "Less";

/** Trailing overflow button text. `+1` / `+3`, never the total. */
export function typeTabsMoreLabel(hiddenCount: number): string {
  return `+${hiddenCount}`;
}

/** Accessible name for the overflow button. */
export function typeTabsMoreAriaLabel(hiddenCount: number): string {
  return `Show ${hiddenCount} more ${hiddenCount === 1 ? "type" : "types"}`;
}

export type CollapsedTypeTabFit = {
  visibleCount: number;
  hiddenCount: number;
};

/**
 * How many full pills fit on one row, leaving room for a trailing more
 * control when anything would wrap.
 */
export function collapsedTypeTabFit({
  itemWidths,
  containerWidth,
  moreWidth,
  gap,
}: {
  itemWidths: readonly number[];
  containerWidth: number;
  moreWidth: number;
  gap: number;
}): CollapsedTypeTabFit {
  const count = itemWidths.length;
  if (count === 0) {
    return { visibleCount: 0, hiddenCount: 0 };
  }
  const allWidth =
    itemWidths.reduce((sum, width) => sum + width, 0) + gap * (count - 1);
  if (allWidth <= containerWidth) {
    return { visibleCount: count, hiddenCount: 0 };
  }
  for (let visibleCount = count - 1; visibleCount >= 0; visibleCount -= 1) {
    const itemsWidth =
      visibleCount === 0
        ? 0
        : itemWidths.slice(0, visibleCount).reduce((sum, width) => sum + width, 0)
          + gap * Math.max(visibleCount - 1, 0);
    const used =
      visibleCount === 0 ? moreWidth : itemsWidth + gap + moreWidth;
    if (used <= containerWidth) {
      return { visibleCount, hiddenCount: count - visibleCount };
    }
  }
  return { visibleCount: 0, hiddenCount: count };
}

/** Visible pill copy: count then unit (`0 plugins`, `1 MCP`, `3 MCPs`). */
export function resourceTypeTabPillsText(
  type: string,
  counts: ReadonlyMap<string, number>,
  _options?: ResourceTypeTabOptions,
): string {
  const count = resourceTypeTabItemCount(type, counts);
  if (type === ALL_RESOURCE_TYPE_TAB) {
    return `${count} All`;
  }
  return `${count} ${resourceTypeTabUnit(type, count)}`;
}

/** Singular/plural unit for aria-labels (`skill` / `skills`). */
export function resourceTypeTabUnit(type: string, count: number): string {
  const plural = count !== 1;
  switch (type) {
    case ALL_RESOURCE_TYPE_TAB:
      return plural ? "resources" : "resource";
    case "plugin":
      return plural ? "plugins" : "plugin";
    case "mcp_server":
      return plural ? "MCPs" : "MCP";
    case "skill":
      return plural ? "skills" : "skill";
    case "agent":
      return plural ? "subagents" : "subagent";
    case "rule":
      return plural ? "rules" : "rule";
    case "command":
      return plural ? "commands" : "command";
    case "hook":
      return plural ? "hooks" : "hook";
    case "instruction":
      return plural ? "instructions" : "instruction";
    case "permission":
      return plural ? "permissions" : "permission";
    case "env_var":
      return plural ? "env vars" : "env var";
    case "model_config":
      return plural ? "model configs" : "model config";
    case "plugin_ref":
      return plural ? "plugin refs" : "plugin ref";
    case "plugin_pin":
      return plural ? "plugin pins" : "plugin pin";
    default:
      return plural ? `${type.replaceAll("_", " ")}s` : type.replaceAll("_", " ");
  }
}

/**
 * Accessible name: `12 resources`, `1 skill` / `3 skills`. Zero-count pills
 * use the DT-19 empty tooltip; All at 0 stays `All`.
 */
export function resourceTypeTabTooltip(
  type: string,
  counts: ReadonlyMap<string, number>,
  options?: ResourceTypeTabOptions,
): string {
  const count = resourceTypeTabItemCount(type, counts);
  if (count <= 0) {
    if (type === ALL_RESOURCE_TYPE_TAB) {
      return resourceTypeTabLabel(type);
    }
    if (emptyTabUsesZeroStateCopy(emptyMode(options))) {
      return typeTabZeroStateCopy(type, options?.emptySurface ?? "profile");
    }
    return `${count} ${resourceTypeTabUnit(type, count)}`;
  }
  return `${count} ${resourceTypeTabUnit(type, count)}`;
}

export interface TypeTabAttention {
  toAdd: number;
  inactive: number;
}

/** Title-case type noun for attention copy (`1 Skill`, `2 Skills`, `1 MCP`). */
export function resourceTypeTabAttentionNoun(type: string, count: number): string {
  const unit = resourceTypeTabUnit(type, count);
  if (type === "mcp_server") {
    return unit;
  }
  return unit.charAt(0).toUpperCase() + unit.slice(1);
}

/** `1 MCP to add · M inactive` when those buckets have rows. */
/** Lead-in for the pencil badge on a type tab (review P1-19). */
export const TYPE_TAB_ATTENTION_PREFIX = "Changed since last apply";

export function typeTabAttentionTooltip(
  attention: TypeTabAttention | undefined,
  type: string,
): string | null {
  if (!attention) {
    return null;
  }
  const parts: string[] = [];
  if (attention.toAdd > 0) {
    parts.push(
      `${attention.toAdd} ${resourceTypeTabAttentionNoun(type, attention.toAdd)} to add`,
    );
  }
  if (attention.inactive > 0) {
    parts.push(`${attention.inactive} inactive`);
  }
  if (parts.length === 0) {
    return null;
  }
  return `${TYPE_TAB_ATTENTION_PREFIX}: ${parts.join(" · ")}`;
}
