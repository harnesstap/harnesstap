import type {
  MissingPlugin,
  PluginRecoveryAction,
  ProfileApplyPreview,
  RecoveryBatchStep,
} from "./types";

/**
 * The plugins to show as one list, or `null` to keep the resolver's own message: with one
 * plugin, or when what stops the apply is something else.
 */
export function missingPluginsToList(
  preview: ProfileApplyPreview | null | undefined,
): MissingPlugin[] | null {
  const first = preview?.recovery_actions?.[0]?.id;
  if (first !== "sync-install" && first !== "create-plugin" && first !== "detach-dependency") {
    return null;
  }
  const missing = preview?.missing_plugins ?? [];
  return missing.length > 1 ? missing : null;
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
