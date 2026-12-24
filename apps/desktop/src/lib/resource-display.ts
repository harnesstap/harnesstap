export {
  AGENTS_INSTRUCTIONS_RESOURCE_NAME,
  AGENTS_MD_DISPLAY_NAME,
  GLOBAL_SCOPE_LABEL,
  containedFileStem,
  duplicatePluginNames,
  formatHookInventoryLabel,
  formatHookInventoryTooltipLines,
  formatInstructionInventoryLabel,
  formatOriginDisplayLabel,
  formatOriginKindLabel,
  formatResourceDisplayName,
  formatResourceScopeLabel,
  groupedOriginKind,
  hookInventoryWireFromResource,
  inferContainedFileType,
  instructionHarnessParts,
  isAgentsMdResource,
  isPackageEntryFileName,
  packageDirectoryDisplayPath,
  resourceHumanName,
} from "../shared/ui/resource-display.ts";
export { formatPluginOriginDisplay } from "../shared/ui/plugin-origin-display.ts";
export type {
  HookDisplayInput,
  HookInventoryWire,
  InstructionHarnessParts,
  PluginDisplayOptions,
} from "../shared/ui/resource-display.ts";
