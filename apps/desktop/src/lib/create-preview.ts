import { harnessDisplayName } from "./harness-meta";
import type { ProfileCreatePreviewItem } from "./types";
import { hoverTypeLabel } from "./ui-copy";

export interface CreatePreviewRow {
  key: string;
  name: string;
  detail: string;
}

/**
 * The rows of the create preview: plugins first, then by type and name. The harness is named
 * only when the items come from more than one.
 */
export function createPreviewRows(items: ProfileCreatePreviewItem[]): CreatePreviewRow[] {
  const manyHarnesses = new Set(items.map((item) => item.harness).filter(Boolean)).size > 1;
  const rank = (item: ProfileCreatePreviewItem) => (item.type === "plugin" ? 0 : 1);
  return [...items]
    .sort(
      (a, b) =>
        rank(a) - rank(b) ||
        hoverTypeLabel(a.type).localeCompare(hoverTypeLabel(b.type)) ||
        a.name.localeCompare(b.name),
    )
    .map((item, index) => ({
      key: `${item.harness ?? ""}:${item.type}:${item.name}:${index}`,
      name: item.name,
      detail:
        manyHarnesses && item.harness
          ? `${hoverTypeLabel(item.type)}, ${harnessDisplayName(item.harness)}`
          : hoverTypeLabel(item.type),
    }));
}
