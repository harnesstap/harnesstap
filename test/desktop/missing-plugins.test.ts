import { describe, expect, test } from "bun:test";
import {
  detachAction,
  installAction,
  missingPluginsToList,
  runInTurn,
} from "../../apps/desktop/src/lib/missing-plugins.ts";
import type {
  MissingPlugin,
  ProfileApplyPreview,
  RecoveryBatchStep,
} from "../../apps/desktop/src/lib/types.ts";

const plugin = (pluginName: string, sourceKind = "marketplace"): MissingPlugin => ({
  pluginName,
  sourceKind,
  requiredBy: "current",
  detachable: true,
});

const preview = (partial: Partial<ProfileApplyPreview>) => partial as ProfileApplyPreview;

const sync = { id: "sync-install", label: "Install a", pluginName: "a" } as const;

describe("missing plugins", () => {
  test("several missing plugins are one list", () => {
    const missing_plugins = [plugin("a"), plugin("b")];
    expect(missingPluginsToList(preview({ recovery_actions: [sync], missing_plugins }))).toEqual(
      missing_plugins,
    );
  });

  test("one missing plugin, or another problem first, keeps the resolver's message", () => {
    expect(
      missingPluginsToList(preview({ recovery_actions: [sync], missing_plugins: [plugin("a")] })),
    ).toBeNull();
    const conflict = {
      id: "clear-override",
      label: "Clear override for a",
      rootName: "current",
      pluginName: "a",
    } as const;
    expect(
      missingPluginsToList(
        preview({ recovery_actions: [conflict], missing_plugins: [plugin("a"), plugin("b")] }),
      ),
    ).toBeNull();
  });

  test("installs by source kind and detaches from the profile", () => {
    expect(installAction(plugin("a")).id).toBe("sync-install");
    expect(installAction(plugin("a", "local")).id).toBe("create-plugin");
    expect(detachAction("current", plugin("a"))).toMatchObject({
      id: "detach-dependency",
      rootName: "current",
      pluginName: "a",
    });
  });

  test("a failure is reported for its plugin and the rest still run", async () => {
    const ran: string[] = [];
    const steps: [string, RecoveryBatchStep["kind"]][] = [];
    const failed = await runInTurn(
      ["a", "b", "c"].map((name) => installAction(plugin(name))),
      async (action) => {
        ran.push(action.pluginName);
        if (action.pluginName === "b") {
          throw new Error("no such plugin");
        }
      },
      (name, step) => steps.push([name, step.kind]),
      String,
    );
    expect(failed).toBe(1);
    expect(ran).toEqual(["a", "b", "c"]);
    expect(steps.filter(([, kind]) => kind !== "running")).toEqual([
      ["a", "done"],
      ["b", "failed"],
      ["c", "done"],
    ]);
  });
});
