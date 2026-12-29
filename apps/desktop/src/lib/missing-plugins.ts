import type {
  MissingPlugin,
  PluginRecoveryAction,
  ProfileApplyPreview,
  RecoveryBatchStep,
} from "./types";

/**
 * The missing plugins to show in place of the resolver's own message, or `null` when what
 * stops the apply is something else.
 */
export function missingPluginsToList(
  preview: ProfileApplyPreview | null | undefined,
): MissingPlugin[] | null {
  const first = preview?.recovery_actions?.[0]?.id;
  if (first !== "sync-install" && first !== "create-plugin" && first !== "detach-dependency") {
    return null;
  }
  const missing = preview?.missing_plugins ?? [];
  return missing.length > 0 ? missing : null;
}

/** Whether an apply failed for the reason the preview lists as missing plugins. */
export function isMissingPluginFailure(
  preview: ProfileApplyPreview | null | undefined,
  message: string,
): boolean {
  const warning = preview?.warning;
  return Boolean(warning && missingPluginsToList(preview) && message.includes(warning));
}

/** What to say about the one missing plugin of a profile. */
export function missingPluginSentence(profile: string, plugin: MissingPlugin): string {
  const { requiredBy, sourceKind, detachable } = plugin;
  const needs = requiredBy === profile ? "This profile needs it." : `${requiredBy} needs it.`;
  const add = sourceKind === "local" ? "Create it" : "Install it";
  return `${needs} ${detachable ? `${add} or detach it.` : `${add}.`}`;
}

/** A dependency of a local kind has nothing to install from: it is created instead. */
export function installAction(plugin: MissingPlugin): PluginRecoveryAction {
  const { pluginName, sourceKind } = plugin;
  if (sourceKind === "local") {
    return { id: "create-plugin", label: `Create ${pluginName}`, pluginName };
  }
  return { id: "sync-install", label: `Install ${pluginName}`, pluginName, sourceKind };
}

export function detachAction(profile: string, plugin: MissingPlugin): PluginRecoveryAction {
  const { pluginName } = plugin;
  return {
    id: "detach-dependency",
    label: `Detach ${pluginName} from ${profile}`,
    rootName: profile,
    pluginName,
  };
}

/** One action after the other: a failure does not stop the rest. Returns how many failed. */
export async function runInTurn(
  actions: PluginRecoveryAction[],
  run: (action: PluginRecoveryAction) => Promise<unknown>,
  onStep: (pluginName: string, step: RecoveryBatchStep) => void,
  errorMessage: (error: unknown) => string,
): Promise<number> {
  let failed = 0;
  for (const action of actions) {
    onStep(action.pluginName, { kind: "running" });
    try {
      await run(action);
      onStep(action.pluginName, { kind: "done" });
    } catch (error) {
      failed += 1;
      onStep(action.pluginName, { kind: "failed", message: errorMessage(error) });
    }
  }
  return failed;
}
