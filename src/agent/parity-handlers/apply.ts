import { requireAgentBearerAuth } from "../auth.js";
import { jsonResponse } from "../http.js";
import { isProfilePlugin } from "../../constants/profile.js";
import {
  getPluginById,
  mergePluginsById,
  resolvePluginSelector,
} from "../../models/plugin-model.js";
import { applyConfiguredPluginToProject } from "../../models/project.js";
import { createSnapshot } from "../../models/snapshot.js";
import {
  generateFiles,
  materializeFiles,
  planMaterializationAcrossHarnesses,
  planMaterializationConflicts,
  removeStaleProjectDeployedFiles,
} from "../../services/applier.js";
import { persistWrittenMaterializations } from "../../services/materialization-ownership.js";
import { skillPlacementsFromPaths } from "../../services/shared-emit-paths.js";
import {
  collectPluginPinsForPrepare,
  preparePluginPinsForApply,
  type PlannedPluginInstall,
} from "../../services/plugin-pin-apply.js";
import { resolveComposition } from "../../services/resolve/index.js";
import { resolveEnvironmentCascadeForApply } from "../../services/environment-cascade.js";
import { substituteResourcesForApply } from "../../services/environment-var-substitution.js";
import { resolveApplySelectorsFromProjectManifest } from "../../services/apm-project-plugin.js";
import {
  lockfileFromResolution,
  lockIsUsable,
  lockedVersionsFrom,
  readLockfile,
  writeLockfile,
  type ApmGitLockFields,
} from "../../services/lockfile.js";
import { gateDeployFiles, LockIntegrityError } from "../../services/deploy-gate.js";
import { CriticalUnicodeError } from "../../services/unicode-scan.js";
import {
  assertPolicyAllowsApply,
  evaluateApplyPolicy,
  PolicyError,
} from "../../services/apm-policy.js";
import {
  applyExecutableTrustGate,
  executableTrustResponseFields,
  overlappingDeployedHashes,
} from "../../services/executable-trust.js";
import { findProjectConfig } from "../../services/project-config.js";
import { detectProfileOwnedOverwriteConflicts } from "../../services/profile-owned-overwrite.js";
import { applyProfilePlugin } from "../../services/profile-apply.js";
import { withProfileApplyLock } from "../../services/profile-apply-lock.js";
import { useProfileCommand } from "../../services/profile-commands.js";
import { resolveProjectCompileTargets } from "../../services/compile-apm.js";
import { resolveHomeRoot } from "../../utils/home-root.js";
import { captureManagedSnapshotState } from "../../services/snapshot-capture.js";
import {
  SingletonConflictError,
  UnsatisfiableConstraintError,
} from "../../services/resolve/types.js";
import { trackPluginApplied } from "../../telemetry/index.js";
import { ensureProjectForRoot } from "../../services/project-identity.js";

let applyInFlight = false;

export function isAgentApplyInProgress(): boolean {
  return applyInFlight;
}

export function resetAgentApplyInProgressForTests(): void {
  applyInFlight = false;
}

export function setAgentApplyInProgressForTests(value: boolean): void {
  applyInFlight = value;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

type ApplyScope = "home" | "project";
type OnConflict = "replace" | "skip";

interface ParsedApplyBody {
  plugins: string[];
  scope: ApplyScope;
  projectPath?: string;
  onConflict: OnConflict;
  dryRun: boolean;
  confirmOwnedOverwrite: boolean;
  harness?: string;
  force?: boolean;
  update?: boolean;
  forceRemove?: boolean;
}

function parseBody(body: unknown): ParsedApplyBody | Response {
  if (!isRecord(body)) {
    return jsonResponse({ error: "invalid_body", message: "Body must be a JSON object" }, { status: 400 });
  }
  if (body.scope === "both") {
    return jsonResponse(
      { error: "invalid_scope", message: "scope must be home or project" },
      { status: 400 },
    );
  }
  if (body.scope !== "home" && body.scope !== "project") {
    return jsonResponse(
      { error: "invalid_scope", message: "scope must be home or project" },
      { status: 400 },
    );
  }
  if (!Array.isArray(body.plugins)) {
    return jsonResponse(
      { error: "invalid_plugins", message: "plugins must be an array of strings" },
      { status: 400 },
    );
  }
  const plugins: string[] = [];
  for (const entry of body.plugins) {
    if (typeof entry !== "string" || entry.trim().length === 0) {
      return jsonResponse(
        { error: "invalid_plugins", message: "plugins must be an array of strings" },
        { status: 400 },
      );
    }
    plugins.push(entry.trim());
  }
  if (body.scope === "home" && plugins.length !== 1) {
    return jsonResponse(
      {
        error: "invalid_plugins",
        message: "Global apply accepts exactly one plugin.",
      },
      { status: 400 },
    );
  }
  const onConflict = body.onConflict === undefined ? "replace" : body.onConflict;
  if (onConflict !== "replace" && onConflict !== "skip") {
    return jsonResponse(
      { error: "invalid_body", message: "onConflict must be replace or skip" },
      { status: 400 },
    );
  }
  if (body.dryRun !== undefined && typeof body.dryRun !== "boolean") {
    return jsonResponse({ error: "invalid_body", message: "dryRun must be a boolean" }, { status: 400 });
  }
  if (
    body.confirmOwnedOverwrite !== undefined
    && typeof body.confirmOwnedOverwrite !== "boolean"
  ) {
    return jsonResponse(
      { error: "invalid_body", message: "confirmOwnedOverwrite must be a boolean" },
      { status: 400 },
    );
  }
  if (body.harness !== undefined && typeof body.harness !== "string") {
    return jsonResponse({ error: "invalid_body", message: "harness must be a string" }, { status: 400 });
  }
  if (body.force !== undefined && typeof body.force !== "boolean") {
    return jsonResponse({ error: "invalid_body", message: "force must be a boolean" }, { status: 400 });
  }
  if (body.update !== undefined && typeof body.update !== "boolean") {
    return jsonResponse({ error: "invalid_body", message: "update must be a boolean" }, { status: 400 });
  }
  if (body.forceRemove !== undefined && typeof body.forceRemove !== "boolean") {
    return jsonResponse({ error: "invalid_body", message: "forceRemove must be a boolean" }, { status: 400 });
  }
  if (body.projectPath !== undefined && typeof body.projectPath !== "string") {
    return jsonResponse(
      { error: "invalid_body", message: "projectPath must be a string" },
      { status: 400 },
    );
  }
  if (body.scope === "project" && (!body.projectPath || body.projectPath.trim().length === 0)) {
    return jsonResponse(
      {
        error: "missing_project_path",
        message: "projectPath is required when scope is project",
      },
      { status: 400 },
    );
  }

  return {
    plugins,
    scope: body.scope,
    onConflict,
    dryRun: body.dryRun === true,
    confirmOwnedOverwrite: body.confirmOwnedOverwrite === true,
    ...(body.projectPath?.trim() ? { projectPath: body.projectPath.trim() } : {}),
    ...(body.harness?.trim() ? { harness: body.harness.trim() } : {}),
    ...(body.force === true ? { force: true } : {}),
    ...(body.update === true ? { update: true } : {}),
    ...(body.forceRemove === true ? { forceRemove: true } : {}),
  };
}

function resolveProjectHarnesses(
  projectRoot: string,
  harnessOption: string | undefined,
): string[] {
  return resolveProjectCompileTargets({
    projectRoot,
    ...(harnessOption ? { cliHarness: harnessOption } : {}),
  }).harnessTargets;
}

async function ownedOverwriteSummary(
  selector: string,
  harness?: string,
): Promise<{ paths: string[]; conflicts: unknown[] }> {
  const plugin = resolvePluginSelector(selector);
  if (plugin && isProfilePlugin(plugin)) {
    return detectProfileOwnedOverwriteConflicts(selector, harness ? { harness } : {});
  }
  const preview = await applyProfilePlugin(selector, {
    dryRun: true,
    conflictPolicy: "prompt",
    recordActiveProfile: false,
    ...(harness ? { harness } : {}),
  });
  if (!preview.expected_files || preview.expected_files.length === 0) {
    return { paths: [], conflicts: [] };
  }
  const planned = await planMaterializationConflicts(
    preview.expected_files.map((file) => ({ path: file.path, content: file.content })),
    resolveHomeRoot(),
  );
  const owned = planned.filter((conflict) => conflict.owners.length > 0);
  return {
    paths: owned.map((conflict) => conflict.path),
    conflicts: owned.map((conflict) => ({
      path: conflict.path,
      owners: conflict.owners,
    })),
  };
}

async function executeHomeApply(parsed: ParsedApplyBody): Promise<Response> {
  const selector = parsed.plugins[0];
  if (!selector) {
    return jsonResponse(
      { error: "invalid_plugins", message: "Global apply accepts exactly one plugin." },
      { status: 400 },
    );
  }
  const plugin = resolvePluginSelector(selector);
  if (!plugin) {
    return jsonResponse(
      { error: "plugin_not_found", message: `Plugin not found: ${selector}` },
      { status: 404 },
    );
  }

  if (parsed.onConflict === "replace" && !parsed.dryRun && !parsed.confirmOwnedOverwrite) {
    const summary = await ownedOverwriteSummary(selector, parsed.harness);
    if (summary.paths.length > 0) {
      return jsonResponse(
        {
          error: "owned_overwrite_confirmation_required",
          message:
            "Owned-path conflicts would be replaced. Set confirmOwnedOverwrite to proceed.",
          conflicts: summary,
        },
        { status: 409 },
      );
    }
  }

  const applyOptions = {
    dryRun: parsed.dryRun,
    conflictPolicy: parsed.onConflict,
    ...(parsed.harness ? { harness: parsed.harness } : {}),
    ...(parsed.force ? { forceUnicode: true } : {}),
    ...(parsed.forceRemove ? { forceRemove: true } : {}),
  };

  const payload = isProfilePlugin(plugin)
    ? await useProfileCommand(selector, applyOptions)
    : await withProfileApplyLock(() =>
        applyProfilePlugin(selector, {
          ...applyOptions,
          recordActiveProfile: false,
        }),
      );

  if (payload.cancelled) {
    return jsonResponse(
      { error: "apply_failed", message: "Apply cancelled.", scope: "home", ...payload },
      { status: 400 },
    );
  }

  if (!parsed.dryRun) {
    trackPluginApplied({
      pluginSlug: plugin.name,
      harness: payload.harnesses[0],
    });
  }

  return jsonResponse({ scope: "home", ...payload });
}

async function executeProjectApply(parsed: ParsedApplyBody): Promise<Response> {
  const projectRoot = parsed.projectPath;
  if (!projectRoot) {
    return jsonResponse(
      { error: "missing_project_path", message: "projectPath is required when scope is project" },
      { status: 400 },
    );
  }

  let pluginIds = parsed.plugins;
  let manifestGitLocks: ApmGitLockFields[] = [];
  if (pluginIds.length === 0) {
    const fromManifest = await resolveApplySelectorsFromProjectManifest(projectRoot, {
      dryRun: parsed.dryRun,
      update: parsed.update,
    });
    if (!fromManifest || fromManifest.selectors.length === 0) {
      return jsonResponse(
        {
          error: "invalid_plugins",
          message:
            "plugins must be a non-empty array of strings, or declare plugins in apm.yml.",
        },
        { status: 400 },
      );
    }
    pluginIds = fromManifest.selectors;
    manifestGitLocks = fromManifest.gitLocks;
  }

  for (const selector of pluginIds) {
    if (!resolvePluginSelector(selector)) {
      return jsonResponse(
        { error: "plugin_not_found", message: `Plugin not found: ${selector}` },
        { status: 404 },
      );
    }
  }

  const recordedLock = readLockfile(projectRoot);
  const existingLock = parsed.update ? undefined : recordedLock;
  const previousDeployedPaths = Object.keys(recordedLock?.deployed_file_hashes ?? {});
  const primaryName = pluginIds[0] ?? "";
  const lockedVersions =
    existingLock && lockIsUsable(existingLock, primaryName)
      ? lockedVersionsFrom(existingLock)
      : undefined;

  const rootPluginIds = pluginIds.map((selector) => {
    const plugin = resolvePluginSelector(selector);
    if (!plugin) {
      throw new Error(`Plugin not found: ${selector}`);
    }
    return plugin.id;
  });
  const rootPluginPins = collectPluginPinsForPrepare(rootPluginIds);
  let plannedInstalls: PlannedPluginInstall[] = [];
  if (rootPluginPins.length > 0) {
    const prepared = await preparePluginPinsForApply({
      pins: rootPluginPins,
      baseResources: [],
      projectRoot,
      claudeConfig: mergePluginsById(rootPluginIds).claude,
      skipSync: false,
      ignoreMissingInstall: parsed.dryRun,
      planOnly: parsed.dryRun,
    });
    plannedInstalls = prepared.planned ?? [];
  }

  const resolution = resolveComposition({
    rootSelectors: pluginIds,
    ...(lockedVersions ? { lockedVersions } : {}),
  });
  const configuredPluginIds = resolution.selected.map((row) => row.pluginId);
  const plugins = configuredPluginIds
    .map((id) => getPluginById(id))
    .filter((plugin): plugin is NonNullable<typeof plugin> => plugin != null);
  const primaryPlugin = plugins[0];
  if (!primaryPlugin) {
    return jsonResponse(
      { error: "apply_failed", message: "No plugin resolved for apply" },
      { status: 400 },
    );
  }

  const platforms = resolveProjectHarnesses(projectRoot, parsed.harness);
  if (platforms.length === 0) {
    return jsonResponse(
      {
        error: "apply_failed",
        message:
          "No harness targets configured. Declare targets: in apm.yml or pass --target / --harness.",
      },
      { status: 400 },
    );
  }

  const resolvedEnvironment = resolveEnvironmentCascadeForApply({ configuredPluginIds });
  const substituted = substituteResourcesForApply(resolution.resources, resolvedEnvironment.vars);
  const manifestForPolicy = findProjectConfig(projectRoot);
  try {
    assertPolicyAllowsApply(
      evaluateApplyPolicy({
        projectRoot,
        resolution,
        resources: substituted.resources,
        apmDependencies: manifestForPolicy?.apmDependencies,
        mcpDependencies: manifestForPolicy?.mcpDependencies,
        gitLocks: manifestGitLocks,
        ...(manifestForPolicy?.policyPin ? { pin: manifestForPolicy.policyPin } : {}),
      }),
    );
  } catch (err) {
    if (err instanceof PolicyError) {
      return jsonResponse(
        { error: "policy_blocked", message: err.message },
        { status: 400 },
      );
    }
    throw err;
  }
  const executableTrust = applyExecutableTrustGate({
    projectRoot,
    resolution,
    resources: substituted.resources,
    gitLocks: manifestGitLocks,
  });
  const generated = await generateFiles(executableTrust.resources, platforms, projectRoot, {
    claudeConfig: mergePluginsById(configuredPluginIds).claude,
    resolvedEnvironment,
    skillSourceRoot: projectRoot,
    ...(existingLock?.deployed_file_hashes
      ? {
          previousManagedPlacements: skillPlacementsFromPaths(
            Object.keys(existingLock.deployed_file_hashes),
          ),
        }
      : {}),
  });

  const generatedFiles = generated.flatMap((result) =>
    result.files.map((file) => ({
      path: file.path,
      content: file.content,
      ...(file.managedKeys ? { managedKeys: file.managedKeys } : {}),
    })),
  );
  const shouldVerifyHashes = Boolean(
    !parsed.update &&
      existingLock &&
      lockIsUsable(existingLock, primaryName) &&
      existingLock.deployed_file_hashes &&
      Object.keys(existingLock.deployed_file_hashes).length > 0,
  );
  try {
    const expectedHashes = existingLock?.deployed_file_hashes;
    gateDeployFiles(generatedFiles, {
      forceUnicode: parsed.force,
      verifyHashes: shouldVerifyHashes,
      rootPath: projectRoot,
      expectedHashes:
        executableTrust.optedIn && expectedHashes
          ? overlappingDeployedHashes(expectedHashes, generatedFiles)
          : expectedHashes,
      ...(existingLock?.deployed_managed_hashes
        ? { expectedManagedHashes: existingLock.deployed_managed_hashes }
        : {}),
    });
  } catch (err) {
    if (err instanceof CriticalUnicodeError || err instanceof LockIntegrityError) {
      return jsonResponse(
        { error: "apply_blocked", message: err.message },
        { status: 400 },
      );
    }
    throw err;
  }

  const desiredPaths = generated.flatMap((result) =>
    result.files.map((file) => file.path),
  );
  const stalePlan = removeStaleProjectDeployedFiles(
    projectRoot,
    previousDeployedPaths,
    desiredPaths,
    { dryRun: true, forceRemove: parsed.forceRemove },
  );

  if (parsed.dryRun) {
    return jsonResponse({
      scope: "project",
      plugin: primaryPlugin.name,
      plugins: pluginIds,
      project_root: projectRoot,
      platforms: generated.map((result) => ({
        platform: result.platformId,
        files: result.files.map((file) => ({ path: file.path })),
      })),
      would_remove: stalePlan.removed,
      would_install_plugins: plannedInstalls,
      would_keep: stalePlan.skipped.map((entry) => ({
        path: entry.path,
        reason: entry.reason,
      })),
      ...executableTrustResponseFields(executableTrust),
    });
  }

  // Written only after every harness applied, so a cancelled apply keeps the
  // previous lock and the next apply still knows which files it owns.
  const pendingLock = resolution.root.ephemeral
    ? undefined
    : (() => {
        const manifest = findProjectConfig(projectRoot);
        return lockfileFromResolution(resolution, {
          ...(manifest?.default_environment
            ? { environment: manifest.default_environment }
            : {}),
          deployedFiles: generatedFiles,
          ...(manifestGitLocks.length > 0 ? { gitLocks: manifestGitLocks } : {}),
          ...(executableTrust.optedIn ? { execStatuses: executableTrust.execStatuses } : {}),
        });
      })();

  // Settle every conflict across all harnesses before the first write: a
  // cancelled apply leaves files, lock, ownership records and project
  // binding exactly as they were.
  const plan = await planMaterializationAcrossHarnesses(generated, projectRoot, {
    conflictPolicy: parsed.onConflict,
  });
  if (plan.cancelled) {
    return jsonResponse({
      scope: "project",
      plugin: primaryPlugin.name,
      plugins: parsed.plugins,
      project_root: projectRoot,
      platforms: generated.map((result) => ({
        platform: result.platformId,
        written_files: [],
        skipped_files: [],
      })),
      removed_files: [],
      snapshot_id: undefined,
      cancelled: true,
      conflicts: plan.conflicts.map((conflict) => conflict.path),
      ...executableTrustResponseFields(executableTrust),
    });
  }

  const capturedState = captureManagedSnapshotState({
    rootPath: projectRoot,
    plugins,
    resources: substituted.resources,
    generated,
    extraPaths: previousDeployedPaths,
  });

  // Ephemeral multi-plugin roots are deleted when resolveComposition returns,
  // so skip project-config binding (CLI uses a still-live bundle id).
  let trackedProjectId: string | undefined;
  if (!resolution.root.ephemeral) {
    const project = ensureProjectForRoot(projectRoot);
    trackedProjectId = project.id;
    applyConfiguredPluginToProject({
      project_id: project.id,
      configured_plugin_id: resolution.root.pluginId,
      platforms,
    });
  }

  const platformResults = [];
  for (const result of generated) {
    const materialized = await materializeFiles(result.files, projectRoot, { plan });
    persistWrittenMaterializations({
      scope: "project",
      project_id: trackedProjectId ?? null,
      root_path: projectRoot,
      platformResults: [{
        platformId: result.platformId,
        files: result.files,
        writtenPaths: materialized.writtenFiles,
      }],
    });
    platformResults.push({
      platform: result.platformId,
      written_files: materialized.writtenFiles,
      skipped_files: materialized.skippedFiles,
    });
  }

  const staleRemoved = removeStaleProjectDeployedFiles(
    projectRoot,
    previousDeployedPaths,
    desiredPaths,
    { forceRemove: parsed.forceRemove },
  );
  if (pendingLock) {
    writeLockfile(projectRoot, pendingLock);
  }

  const wroteCount = platformResults.reduce(
    (n, row) => n + row.written_files.length,
    0,
  );
  let snapshotId: string | undefined;
  if (
    trackedProjectId
    && (wroteCount > 0 || staleRemoved.removed.length > 0)
  ) {
    const snapshot = createSnapshot({
      project_id: trackedProjectId,
      label:
        parsed.plugins.length > 1
          ? `Before applying: ${parsed.plugins.join(" + ")}`
          : `Before applying: ${primaryPlugin.name}`,
      state: capturedState,
    });
    snapshotId = snapshot.id;
  }

  if (!parsed.dryRun) {
    trackPluginApplied({
      pluginSlug: primaryPlugin.name,
      harness: platformResults[0]?.platform,
    });
  }

  return jsonResponse({
    scope: "project",
    plugin: primaryPlugin.name,
    plugins: parsed.plugins,
    project_root: projectRoot,
    platforms: platformResults,
    removed_files: staleRemoved.removed,
    snapshot_id: snapshotId,
    cancelled: false,
    ...executableTrustResponseFields(executableTrust),
  });
}

function mapApplyError(error: unknown): Response {
  const message = error instanceof Error ? error.message : String(error);
  if (/plugin not found/i.test(message)) {
    return jsonResponse({ error: "plugin_not_found", message }, { status: 404 });
  }
  if (
    error instanceof UnsatisfiableConstraintError
    || error instanceof SingletonConflictError
  ) {
    return jsonResponse({ error: "apply_failed", message }, { status: 400 });
  }
  if (error instanceof PolicyError) {
    return jsonResponse({ error: "policy_blocked", message }, { status: 400 });
  }
  return jsonResponse({ error: "apply_failed", message }, { status: 400 });
}

export async function tryHandle(
  request: Request,
  token: string,
  deps: { isAgentSwitchInProgress: () => boolean },
): Promise<Response | null> {
  const url = new URL(request.url);
  if (request.method !== "POST" || url.pathname !== "/v1/apply") {
    return null;
  }

  const authError = requireAgentBearerAuth(request, token);
  if (authError) {
    return authError;
  }

  let raw: unknown;
  try {
    raw = await request.json();
  } catch {
    return jsonResponse({ error: "invalid_json" }, { status: 400 });
  }

  const parsed = parseBody(raw);
  if (parsed instanceof Response) {
    return parsed;
  }

  if (deps.isAgentSwitchInProgress()) {
    return jsonResponse(
      { error: "switch_in_progress", message: "Another profile switch is already running" },
      { status: 409 },
    );
  }
  if (applyInFlight) {
    return jsonResponse(
      { error: "apply_in_progress", message: "Another apply is already running" },
      { status: 409 },
    );
  }

  applyInFlight = true;
  try {
    switch (parsed.scope) {
      case "home":
        return await executeHomeApply(parsed);
      case "project":
        return await executeProjectApply(parsed);
      default: {
        const _exhaustive: never = parsed.scope;
        return jsonResponse(
          { error: "invalid_scope", message: String(_exhaustive) },
          { status: 400 },
        );
      }
    }
  } catch (error) {
    return mapApplyError(error);
  } finally {
    applyInFlight = false;
  }
}
