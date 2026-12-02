import { existsSync } from "node:fs";
import { join } from "node:path";
import { writeFiles } from "../services/applier.js";
import { emitHostPluginTrees } from "../services/host-plugin-serialize.js";
import { resolveInstallRoot } from "../services/resource-sync.js";
import type { Resource, SerializedFile } from "../types.js";
import { listCursorPluginInstalls } from "./cursor-inventory.js";
import {
  CURSOR_LOCAL_PLUGIN_SIDECAR,
  CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT,
  readCursorLocalPluginSidecar,
} from "./cursor-local-plugin.js";
import { parsePluginRef } from "./host-plugin-manifest.js";
import type { PluginContext, PluginInstallOptions, PluginInstallResult } from "./types.js";

function pinResource(ref: string): Resource {
  const parsed = parsePluginRef(ref);
  const marketplace = parsed.marketplace || "local";
  return {
    id: "",
    type: "plugin",
    name: parsed.name,
    description: "",
    content: "{}",
    metadata: {
      source_kind: marketplace === "local" ? "local" : "marketplace",
      ...(marketplace === "local" ? {} : { marketplace_name: marketplace }),
    },
    source: "",
    namespace: marketplace,
    origin_kind: marketplace === "local" ? "manual" : "marketplace_link",
    origin_ref: ref,
    content_hash: "",
    content_blob_ref: "",
    created_at: "",
    updated_at: "",
  };
}

/**
 * A folder in `~/.cursor/plugins/local` that `files` would write into while it
 * already holds something HarnessTap did not install there for this plugin:
 * it has no sidecar, or the sidecar names another plugin.
 */
function foreignLocalFolder(homeRoot: string, files: readonly SerializedFile[]): string | undefined {
  const prefix = `${CURSOR_LOCAL_PLUGINS_RELATIVE_ROOT}/`;
  for (const file of files) {
    const path = file.path.replaceAll("\\", "/");
    if (!path.startsWith(prefix) || !path.endsWith(`/${CURSOR_LOCAL_PLUGIN_SIDECAR}`)) continue;
    const folder = path.slice(0, -(CURSOR_LOCAL_PLUGIN_SIDECAR.length + 1));
    const installPath = join(homeRoot, folder);
    if (!existsSync(installPath)) continue;
    const wanted = (JSON.parse(file.content) as { origin_ref?: unknown }).origin_ref;
    if (readCursorLocalPluginSidecar(installPath)?.origin_ref !== wanted) return folder;
  }
  return undefined;
}

function marketplaceShadows(homeRoot: string, name: string): boolean {
  return listCursorPluginInstalls(homeRoot).some(
    (install) => install.scope !== "local" && install.enabled && install.name === name,
  );
}

/**
 * Copy an on-disk plugin tree into `~/.cursor/plugins/local`. Cursor loads that
 * directory on reload. Marketplace installs of the same name are left alone.
 */
export function installCursorLocalPlugin(
  ctx: PluginContext,
  opts: PluginInstallOptions,
): PluginInstallResult {
  const ref = opts.ref;
  const scope = opts.scope ?? "user";
  const parsed = parsePluginRef(ref);
  if (marketplaceShadows(ctx.homeRoot, parsed.name)) {
    return {
      ref,
      platformId: "cursor",
      scope,
      status: "already_installed",
      message: `Cursor already runs ${parsed.name} from a marketplace install, which takes precedence over ~/.cursor/plugins/local. Left that install in place.`,
    };
  }

  const source = resolveInstallRoot(ref, ctx.homeRoot, undefined, {
    preferCanonicalPackage: false,
  });
  if (!source) {
    return {
      ref,
      platformId: "cursor",
      scope,
      status: "failed",
      message: `No on-disk plugin tree for ${ref}. Sync or install it on a host that has the tree, then copy it into ~/.cursor/plugins/local.`,
    };
  }

  const files = emitHostPluginTrees([pinResource(ref)], {
    layout: "cursor",
    homeRoot: ctx.homeRoot,
  });
  if (!files.some((file) => file.path.startsWith(".cursor/plugins/local/"))) {
    return {
      ref,
      platformId: "cursor",
      scope,
      status: "failed",
      message: `Could not copy ${ref} into ~/.cursor/plugins/local.`,
    };
  }

  // Never write into a folder the user (or another install) made: its files
  // would be overwritten without a backup.
  const foreign = foreignLocalFolder(ctx.homeRoot, files);
  if (foreign) {
    return {
      ref,
      platformId: "cursor",
      scope,
      status: "failed",
      message: `~/${foreign} already holds a plugin HarnessTap did not install. Left it in place.`,
    };
  }

  writeFiles(files, ctx.homeRoot);
  return {
    ref,
    platformId: "cursor",
    scope,
    status: "installed",
    message: `Copied ${ref} into ~/.cursor/plugins/local. Reload Cursor to load it.`,
  };
}
