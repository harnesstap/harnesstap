import { type ReactNode, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Download, PackagePlus, Unlink } from "lucide-react";
import { desktopAgentText } from "../../lib/desktop-agent-message";
import { detachAction, installAction, missingPluginSentence } from "../../lib/missing-plugins";
import type { MissingPlugin, PluginRecoveryAction, RecoveryBatchStep } from "../../lib/types";
import { ConfirmDialog } from "../ConfirmDialog";
import { IconActionButton } from "../IconActionButton";

const ICON_SIZE = 14;

export type RunRecoveryBatch = (
  actions: PluginRecoveryAction[],
  onStep: (pluginName: string, step: RecoveryBatchStep) => void,
) => Promise<void>;

export function MissingPluginsList({
  profile,
  missing,
  busy,
  onRunBatch,
  reveal = 0,
  onRevealed,
}: {
  profile: string;
  missing: MissingPlugin[];
  busy: boolean;
  onRunBatch: RunRecoveryBatch;
  /** Goes up each time an apply fails on these plugins: scrolls them into view. */
  reveal?: number;
  /** Called once scrolled, so selecting another profile does not scroll again. */
  onRevealed?: () => void;
}): ReactNode {
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (reveal > 0) {
      root.current?.scrollIntoView({ block: "nearest" });
      onRevealed?.();
    }
  }, [reveal, onRevealed]);
  const [unchecked, setUnchecked] = useState<ReadonlySet<string>>(new Set());
  const [steps, setSteps] = useState<Readonly<Record<string, RecoveryBatchStep>>>({});
  const [running, setRunning] = useState<PluginRecoveryAction[]>([]);
  const [confirming, setConfirming] = useState<MissingPlugin[] | null>(null);

  const selected = missing.filter((plugin) => !unchecked.has(plugin.pluginName));
  const installable = selected.filter((plugin) => plugin.sourceKind !== "local");
  const detachable = selected.filter((plugin) => plugin.detachable);
  const finished = running.filter((action) => {
    const kind = steps[action.pluginName]?.kind;
    return kind === "done" || kind === "failed";
  }).length;

  const run = (actions: PluginRecoveryAction[]) => {
    setSteps({});
    setRunning(actions);
    void onRunBatch(actions, (pluginName, step) =>
      setSteps((current) => ({ ...current, [pluginName]: step })),
    ).finally(() => setRunning([]));
  };

  const toggle = (pluginName: string) => {
    setUnchecked((current) => {
      const next = new Set(current);
      if (!next.delete(pluginName)) {
        next.add(pluginName);
      }
      return next;
    });
  };

  // The banner's rise-in transform would trap a fixed backdrop inside it.
  const confirmDialog = (
    <ConfirmDialog
      open={confirming !== null}
      tone="destructive"
      title={
        confirming?.length === 1
          ? `Detach ${confirming[0]?.pluginName} from ${profile}?`
          : `Detach ${confirming?.length ?? 0} plugins from ${profile}?`
      }
      description={`The profile will no longer list ${
        confirming?.length === 1 ? "it" : "them"
      }. No plugin files are deleted.`}
      confirmLabel="Detach"
      onCancel={() => setConfirming(null)}
      onConfirm={() => {
        const plugins = confirming ?? [];
        setConfirming(null);
        run(plugins.map((plugin) => detachAction(profile, plugin)));
      }}
    />
  );

  const portal =
    typeof document === "undefined" ? null : createPortal(confirmDialog, document.body);

  const only = missing.length === 1 ? missing[0] : undefined;
  if (only) {
    const step = steps[only.pluginName];
    const creates = only.sourceKind === "local";
    const working = step?.kind === "running";
    return (
      <div className="missing-plugins" ref={root}>
        <div className="missing-plugins-head">
          <div className="missing-plugins-text">
            <strong className="missing-plugins-name" title={only.pluginName}>
              {only.pluginName} is missing
            </strong>
            <span className="muted">{missingPluginSentence(profile, only)}</span>
            {step?.kind === "failed" ? (
              <span className="missing-plugins-error" role="alert">
                {desktopAgentText(step.message)}
              </span>
            ) : null}
          </div>
          <div className="banner-actions">
            {only.detachable ? (
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() => setConfirming([only])}
              >
                <Unlink size={ICON_SIZE} strokeWidth={2} aria-hidden />
                Detach
              </button>
            ) : null}
            <button
              type="button"
              className="btn primary"
              disabled={busy}
              onClick={() => run([installAction(only)])}
            >
              <PackagePlus size={ICON_SIZE} strokeWidth={2} aria-hidden />
              {creates
                ? working ? "Creating..." : "Create"
                : working ? "Installing..." : "Install"}
            </button>
          </div>
        </div>
        {portal}
      </div>
    );
  }

  return (
    <div className="missing-plugins" ref={root}>
      <div className="missing-plugins-head">
        <label className="missing-plugins-all">
          <input
            type="checkbox"
            checked={selected.length === missing.length}
            ref={(input) => {
              if (input) {
                input.indeterminate = selected.length > 0 && selected.length < missing.length;
              }
            }}
            disabled={busy}
            onChange={() =>
              setUnchecked(
                selected.length === missing.length
                  ? new Set(missing.map((plugin) => plugin.pluginName))
                  : new Set(),
              )
            }
          />
          <strong>{missing.length} plugins are missing</strong>
        </label>
        <div className="banner-actions">
          {running.length > 0 ? (
            <span className="muted" role="status">
              {finished} of {running.length} finished
            </span>
          ) : null}
          <button
            type="button"
            className="btn"
            disabled={busy || detachable.length === 0}
            onClick={() => setConfirming(detachable)}
          >
            <Unlink size={ICON_SIZE} strokeWidth={2} aria-hidden />
            Detach selected ({detachable.length})
          </button>
          <button
            type="button"
            className="btn primary"
            disabled={busy || installable.length === 0}
            onClick={() => run(installable.map(installAction))}
          >
            <Download size={ICON_SIZE} strokeWidth={2} aria-hidden />
            Install selected ({installable.length})
          </button>
        </div>
      </div>
      <ul className="missing-plugins-rows">
        {missing.map((plugin) => {
          const { pluginName, requiredBy } = plugin;
          const step = steps[pluginName];
          const creates = plugin.sourceKind === "local";
          return (
            <li key={pluginName} className="missing-plugins-row">
              <label className="missing-plugins-choice">
                <input
                  type="checkbox"
                  aria-label={`Select ${pluginName}`}
                  checked={!unchecked.has(pluginName)}
                  disabled={busy}
                  onChange={() => toggle(pluginName)}
                />
                <span className="missing-plugins-text">
                  <span className="missing-plugins-name" title={pluginName}>
                    {pluginName}
                  </span>
                  {requiredBy !== profile ? (
                    <span className="missing-plugins-name muted" title={requiredBy}>
                      Required by {requiredBy}
                    </span>
                  ) : null}
                  {step?.kind === "failed" ? (
                    <span className="missing-plugins-error" role="alert">
                      {desktopAgentText(step.message)}
                    </span>
                  ) : null}
                </span>
              </label>
              <IconActionButton
                label={creates ? `Create ${pluginName}` : `Install ${pluginName}`}
                busy={step?.kind === "running"}
                disabled={busy}
                onClick={() => run([installAction(plugin)])}
                icon={<PackagePlus size={ICON_SIZE} strokeWidth={2} aria-hidden />}
              />
              {plugin.detachable ? (
                <IconActionButton
                  label={`Detach ${pluginName} from ${profile}`}
                  disabled={busy}
                  onClick={() => setConfirming([plugin])}
                  icon={<Unlink size={ICON_SIZE} strokeWidth={2} aria-hidden />}
                />
              ) : null}
            </li>
          );
        })}
      </ul>
      {portal}
    </div>
  );
}
