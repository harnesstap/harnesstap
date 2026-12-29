import { describe, expect, it } from "bun:test";
import type { LibraryPluginHead } from "../../apps/desktop/src/lib/api/library-plugins.ts";
import {
  groupLibraryListByFilterType,
  groupScopedLibraryRows,
  libraryFilterType,
  libraryFilterTypeLabel,
  LIBRARY_ROW_HEIGHT,
  LIBRARY_ROW_HEIGHT_WITH_SUBTITLE,
  libraryRowBadge,
  libraryRowFormatBadge,
  libraryRowHeight,
  libraryRowSelector,
  libraryRowTreatAsScoped,
  libraryRowUpdateBadge,
  mergeLibraryList,
  parseLibraryScopeName,
  libraryRowScopeChip,
  scopedCopyHoverText,
  type LibraryListEntry,
  type LibraryListKind,
} from "../../apps/desktop/src/lib/library-list.ts";
import { duplicatePluginNames } from "../../apps/desktop/src/shared/ui/resource-display.ts";
import { resourceDisplayName } from "../../apps/desktop/src/lib/resource-search.ts";
import type { LibraryResource } from "../../apps/desktop/src/lib/types.ts";

function resource(
  partial: Partial<LibraryResource> &
    Pick<LibraryResource, "id" | "name" | "type">,
): LibraryResource {
  return {
    namespace: null,
    description: null,
    ...partial,
  };
}

const pluginHead: LibraryPluginHead = {
  id: "p1",
  name: "devx",
  version: "1.0.0",
  tags: [],
  description: "Upstream plugin",
  origin: "upstream",
  dirty: false,
  org_slug: "",
  catalog_slug: "",
};

function entryOfKind(
  entries: LibraryListEntry[],
  kind: LibraryListKind,
): LibraryListEntry {
  const found = entries.find((entry) => entry.listKind === kind);
  if (!found) {
    throw new Error(`missing ${kind} row`);
  }
  return found;
}

describe("libraryFilterType", () => {
  it("maps plugin packages to plugin and composition refs to plugin_ref", () => {
    const entries = mergeLibraryList(
      [resource({ id: "r1", type: "plugin", name: "devx@teads-plugins" })],
      [pluginHead],
    );
    expect(libraryFilterType(entryOfKind(entries, "plugin-package"))).toBe(
      "plugin",
    );
    expect(libraryFilterType(entryOfKind(entries, "resource"))).toBe(
      "plugin_ref",
    );
    expect(
      libraryFilterType(resource({ id: "s", type: "skill", name: "ship" })),
    ).toBe("skill");
  });

  it("labels plugin_ref as plugin ref", () => {
    expect(libraryFilterTypeLabel("plugin_ref")).toBe("Plugin refs");
    expect(libraryFilterTypeLabel("plugin")).toBe("Plugins");
    expect(libraryFilterTypeLabel("mcp_server")).toBe("MCPs");
    expect(libraryFilterTypeLabel("skill")).toBe("Skills");
    expect(libraryFilterTypeLabel("agent")).toBe("Subagents");
  });
});

describe("groupLibraryListByFilterType", () => {
  it("splits plugin packages and plugin refs into separate groups", () => {
    const entries = mergeLibraryList(
      [
        resource({ id: "r1", type: "plugin", name: "zeta-ref" }),
        resource({ id: "r2", type: "skill", name: "ship" }),
        resource({ id: "r3", type: "plugin", name: "alpha-ref" }),
      ],
      [pluginHead],
    );
    const groups = groupLibraryListByFilterType(entries);
    expect(groups.map((group) => group.type)).toEqual([
      "plugin",
      "plugin_ref",
      "skill",
    ]);
    expect(groups.map((group) => group.label)).toEqual([
      "Plugins",
      "Plugin refs",
      "Skills",
    ]);
    expect(groups[0]?.resources.map((row) => row.name)).toEqual(["devx"]);
    expect(groups[1]?.resources.map((row) => row.name)).toEqual([
      "alpha-ref",
      "zeta-ref",
    ]);
  });
});

describe("libraryRowBadge", () => {
  it("keeps version on packages and no plugin ref badge on composition rows", () => {
    const entries = mergeLibraryList(
      [resource({ id: "r1", type: "plugin", name: "nested" })],
      [pluginHead],
    );
    expect(libraryRowBadge(entryOfKind(entries, "plugin-package"))).toBe(
      "1.0.0",
    );
    expect(libraryRowBadge(entryOfKind(entries, "resource"))).toBe(null);
    const fromCodync = mergeLibraryList(
      [resource({ id: "codync:pdf", type: "skill", name: "pdf", origin_kind: "codync" })],
      [],
    );
    const fromCodyncRow = fromCodync[0];
    expect(fromCodyncRow).toBeDefined();
    if (fromCodyncRow) {
      expect(libraryRowBadge(fromCodyncRow)).toBe("Codync");
    }
    expect(libraryRowFormatBadge(entryOfKind(entries, "plugin-package"))).toBe(null);
    const labeled = mergeLibraryList(
      [],
      [{ ...pluginHead, format_label: "Agent Plugins 1.0" }],
    );
    expect(libraryRowFormatBadge(entryOfKind(labeled, "plugin-package"))).toBe(
      "Agent Plugins 1.0",
    );
  });
});

describe("libraryRowUpdateBadge", () => {
  it("returns Update available only for outdated plugin-package rows", () => {
    const entries = mergeLibraryList(
      [resource({ id: "r1", type: "plugin", name: "nested" })],
      [pluginHead],
      new Set(["p1"]),
    );
    expect(libraryRowUpdateBadge(entryOfKind(entries, "plugin-package"))).toBe(
      "Update available",
    );
    expect(libraryRowUpdateBadge(entryOfKind(entries, "resource"))).toBe(null);
    const current = mergeLibraryList([], [pluginHead]);
    expect(libraryRowUpdateBadge(current[0]!)).toBe(null);
  });
});

describe("library row geometry", () => {
  it("estimates 56px rows and 72px when a subtitle exists", () => {
    const entries = mergeLibraryList(
      [resource({ id: "s1", type: "skill", name: "ship" })],
      [pluginHead],
    );
    const skill = entryOfKind(entries, "resource");
    expect(libraryRowHeight(skill)).toBe(LIBRARY_ROW_HEIGHT);
    expect(libraryRowHeight(entryOfKind(entries, "plugin-package"))).toBe(
      LIBRARY_ROW_HEIGHT_WITH_SUBTITLE,
    );
    expect(libraryRowSelector(entryOfKind(entries, "plugin-package"))).toBe(
      "devx",
    );
    expect(libraryRowSelector(skill)).toBe("s1");
  });
});

describe("plugin package origin facet", () => {
  it("maps authored packages to Local and marketplace packages to Marketplace", () => {
    const authored: LibraryPluginHead = {
      ...pluginHead,
      id: "p-authored",
      name: "mine",
      origin: "authored",
    };
    const upstream: LibraryPluginHead = {
      ...pluginHead,
      id: "p-up",
      name: "code-review-workflow",
      origin: "upstream",
      origin_locator: "code-review-workflow@claude-plugins",
    };
    const entries = mergeLibraryList([], [authored, upstream]);
    const byName = Object.fromEntries(entries.map((row) => [row.name, row]));
    expect(byName.mine?.origin_kind).toBe("manual");
    expect(byName["code-review-workflow"]?.origin_kind).toBe("marketplace_link");
    expect(byName["code-review-workflow"]?.origin_ref).toBe(
      "code-review-workflow@claude-plugins",
    );
  });
});

describe("scoped library rows", () => {
  it("parses <base>@<profile> names", () => {
    expect(parseLibraryScopeName("api")).toEqual({
      base: "api",
      profile: null,
    });
    expect(parseLibraryScopeName("api@project default")).toEqual({
      base: "api",
      profile: "project default",
    });
    expect(parseLibraryScopeName("@orphan")).toEqual({
      base: "@orphan",
      profile: null,
    });
  });

  it("indents scoped copies only when the base row exists", () => {
    const grouped = groupScopedLibraryRows(
      [
        { name: "api" },
        { name: "api@project default" },
        { name: "solo@other" },
      ],
      (row) => row.name,
    );
    expect(grouped.map((row) => [row.name, row.scopedProfile])).toEqual([
      ["api", null],
      ["api@project default", "project default"],
      ["solo@other", null],
    ]);
    expect(scopedCopyHoverText("project default")).toBe(
      "Scoped copy in project default",
    );
  });

  it("keeps plugin refs as name@marketplace instead of scoped profile copies", () => {
    const entries = mergeLibraryList(
      [
        resource({
          id: "r1",
          type: "plugin",
          name: "superpowers",
          namespace: "claude-plugins-official",
          origin_ref: "superpowers@claude-plugins-official",
        }),
        resource({
          id: "r2",
          type: "plugin",
          name: "superpowers",
          namespace: "superpowers-dev",
          origin_ref: "superpowers@superpowers-dev",
        }),
      ],
      [{ ...pluginHead, id: "p-super", name: "superpowers" }],
    );
    const dupes = duplicatePluginNames(entries);
    const labelOf = (row: LibraryListEntry) => resourceDisplayName(row, dupes);
    const grouped = groupScopedLibraryRows(entries, labelOf, {
      treatAsScoped: libraryRowTreatAsScoped,
    });
    const refs = grouped.filter((row) => row.listKind === "resource");
    expect(refs.map((row) => [labelOf(row), row.scopedProfile])).toEqual([
      ["superpowers@claude-plugins-official", null],
      ["superpowers@superpowers-dev", null],
    ]);
  });

  it("omits marketplace on a unique plugin ref", () => {
    const entries = mergeLibraryList(
      [
        resource({
          id: "r1",
          type: "plugin",
          name: "ripwire",
          namespace: "claude-plugins-official",
          origin_ref: "ripwire@claude-plugins-official",
        }),
      ],
      [],
    );
    expect(resourceDisplayName(entries[0]!, duplicatePluginNames(entries))).toBe(
      "ripwire",
    );
  });

  it("adds an @global chip for un-namespaced resource rows", () => {
    const grouped = groupScopedLibraryRows(
      mergeLibraryList(
        [
          resource({ id: "r1", type: "skill", name: "api" }),
          resource({
            id: "r2",
            type: "skill",
            name: "api",
            namespace: "project default",
          }),
        ],
        [],
      ),
      (row) => `${row.name}${row.namespace ? `@${row.namespace}` : ""}`,
    );
    expect(grouped.map((row) => [row.name, libraryRowScopeChip(row)])).toEqual([
      ["api", "global"],
      ["api", "project default"],
    ]);
    expect(libraryRowScopeChip(grouped[0]!)).toBe("global");
  });
});
