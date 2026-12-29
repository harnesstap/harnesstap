import { invoke } from "@tauri-apps/api/core";
import {
  AgentApiError,
  agentFetch,
  throwAgentError,
} from "./api/http";
import { formatSidecarDetail, type SidecarDiagnostics } from "./sidecar-diagnostics";
import { CONNECT_SPLASH_COPY } from "./ui-copy";
import { desktopAgentText } from "./desktop-agent-message";
import type {
  AgentHealth,
  AgentSwitchFinalEvent,
  AgentSwitchStreamEvent,
  CloudAuthLoginPollResult,
  CloudAuthStatus,
  GithubAuthLoginPollResult,
  GithubAuthStatus,
  CloudProfile,
  CloudProfilePullRequest,
  CloudProfilePullResult,
  GlobalProfileStatus,
  GlobalProfileStatusDepth,
  HarnessSettingsPayload,
  PutHarnessSettingsInput,
  PutHarnessSettingsResult,
  TelemetryConsentStatus,
  EnvironmentsListResult,
  LibraryPlugin,
  LibraryResource,
  LibraryResourceDetail,
  LibraryResourceFilesPage,
  MigrateDetectImportScopeResult,
  MigrateExportInput,
  MigrateExportResult,
  MigrateImportInput,
  MigrateImportResult,
  MarketplaceAddRequest,
  MarketplaceAddResult,
  MarketplaceListResult,
  MarketplaceReachabilityListResult,
  MarketplacePluginsResult,
  MarketplaceSourceBranchesResult,
  MarketplaceTypeDetectResult,
  ProfileApplyPreview,
  ProfileApplyPreviewRequest,
  ProfileAddAllResourcesRequest,
  ProfileAddAllResourcesResult,
  ProfileAddResourceRequest,
  ProfileDiscardAllResourcesRequest,
  ProfileDiscardAllResourcesResult,
  ProfileDiscardResourceResult,
  ProfileAddResourceResult,
  OpenPathRequest,
  OpenPathResult,
  ProfileRemoveResourceRequest,
  ProfileRemoveResourceResult,
  ProfileRestoreFileRequest,
  ProfileRestoreFileResult,
  ProfileFileDiffRequest,
  ProfileFileDiffResult,
  ProfilePluginAddRequest,
  ProfilePluginAddResult,
  ProfileCreatePreview,
  ProfileCreateRequest,
  ProfileCreateResult,
  ProfileDetail,
  ProfileSummary,
  ProfileSwitchStepEvent,
  ProfileTagResult,
  ProfileRenameResult,
  RecoveryAction,
  ProfileStashListResult,
  ProfileStashPopResult,
  ProfileStashPushResult,
  ResourceTrackedDirectoriesResult,
  ResourceTrackedDirectoriesRescanResult,
  ResourceTrackedDirectoryAddResult,
  SwitchScope,
} from "./types";

export {
  AgentApiError,
  agentFetch,
  throwAgentError,
} from "./api/http";

/**
 * True when running inside the Tauri webview. In a plain browser (web-only
 * dev, Playwright screenshot walk) `invoke`/`listen` throw, so callers skip
 * native commands and rely on VITE_AGENT_URL / VITE_AGENT_PORT instead.
 */
export function hasTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

async function readToken(): Promise<string | null> {
  try {
    return await invoke<string | null>("read_agent_token");
  } catch {
    return import.meta.env.VITE_AGENT_TOKEN ?? null;
  }
}

function resolveBaseUrl(port?: number): string {
  if (import.meta.env.VITE_AGENT_URL) {
    return import.meta.env.VITE_AGENT_URL;
  }
  const resolvedPort = port ?? Number(import.meta.env.VITE_AGENT_PORT ?? 7474);
  return `http://127.0.0.1:${resolvedPort}`;
}

async function readNativeSidecarPort(): Promise<number | null> {
  try {
    return await invoke<number | null>("get_sidecar_port");
  } catch {
    return null;
  }
}

export async function waitForHealth(
  preferredPort?: number,
  maxAttempts = 40,
  delayMs = 250,
): Promise<AgentHealth> {
  let lastError: string = CONNECT_SPLASH_COPY.unreachable;
  for (let attempt = 0; attempt < maxAttempts; attempt++) {
    try {
      const portFromNative = await readNativeSidecarPort();
      const candidates = [
        preferredPort,
        portFromNative ?? undefined,
        Number(import.meta.env.VITE_AGENT_PORT ?? 7474),
        7474,
        7475,
        7476,
      ].filter((port, index, all): port is number => {
        return typeof port === "number" && Number.isFinite(port) && all.indexOf(port) === index;
      });

      for (const port of candidates) {
        const baseUrl = resolveBaseUrl(port);
        const response = await fetch(`${baseUrl}/v1/health`);
        if (response.ok) {
          return (await response.json()) as AgentHealth;
        }
        lastError = `Health check failed (${response.status}) on ${baseUrl}`;
      }
    } catch (error) {
      lastError = error instanceof Error ? error.message : String(error);
    }
    await new Promise((resolve) => setTimeout(resolve, delayMs));
  }
  throw new Error(lastError);
}

/** One-shot health probe used after the first successful connect. */
export async function probeHealth(
  baseUrl: string,
  init?: { signal?: AbortSignal },
): Promise<AgentHealth> {
  const response = await fetch(`${baseUrl}/v1/health`, { signal: init?.signal });
  if (!response.ok) {
    throw new Error(`Health check failed (${response.status}) on ${baseUrl}`);
  }
  return (await response.json()) as AgentHealth;
}

/** Connect failure carrying whatever the sidecar printed before it died. */
export class SidecarConnectError extends Error {
  readonly detail: string | null;

  constructor(message: string, detail: string | null) {
    super(message);
    this.name = "SidecarConnectError";
    this.detail = detail;
  }
}

async function readSidecarDetail(): Promise<string | null> {
  if (!hasTauriRuntime()) {
    return null;
  }
  try {
    return formatSidecarDetail(await invoke<SidecarDiagnostics>("get_sidecar_diagnostics"));
  } catch {
    return null;
  }
}

function connectFailureMessage(error: unknown): string {
  // Tauri rejects invoke() with the Rust error string, not an Error.
  if (error instanceof Error && error.message) {
    return error.message;
  }
  if (typeof error === "string" && error) {
    return error;
  }
  return CONNECT_SPLASH_COPY.sidecarConnectionFailed;
}

export async function connectAgent(options?: {
  restart?: boolean;
}): Promise<{
  baseUrl: string;
  token: string | null;
  health: AgentHealth;
}> {
  try {
    let preferredPort: number | undefined;
    try {
      preferredPort = options?.restart
        ? await invoke<number>("restart_sidecar")
        : await invoke<number>("start_sidecar");
    } catch (error) {
      // Without a Tauri runtime there is no sidecar to spawn; the agent is
      // started manually and discovered through VITE_AGENT_URL / port probing.
      if (hasTauriRuntime() && !import.meta.env.VITE_AGENT_URL) {
        throw error;
      }
    }

    const health = await waitForHealth(preferredPort);
    const token = await readToken();
    return {
      baseUrl: resolveBaseUrl(health.port),
      token,
      health,
    };
  } catch (error) {
    throw new SidecarConnectError(connectFailureMessage(error), await readSidecarDetail());
  }
}

export async function fetchProfiles(
  baseUrl: string,
  token: string | null,
  projectPath?: string,
  init?: { signal?: AbortSignal },
): Promise<ProfileSummary[]> {
  const params = new URLSearchParams();
  if (projectPath) {
    params.set("projectPath", projectPath);
  }
  const query = params.toString();
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles${query ? `?${query}` : ""}`,
    { signal: init?.signal },
  );
  if (!response.ok) {
    throw new AgentApiError("Could not list profiles", response.status);
  }
  const body = (await response.json()) as { profiles: ProfileSummary[] };
  return body.profiles
    .filter((profile) => profile.name !== "empty")
    .map((profile) => ({
      ...profile,
      scopes: profile.scopes?.length ? profile.scopes : (["home"] as const),
    }));
}

export async function fetchProfileStash(
  baseUrl: string,
  token: string | null,
  init?: { signal?: AbortSignal },
): Promise<ProfileStashListResult> {
  const response = await agentFetch(baseUrl, token, "/v1/profiles/stash", {
    signal: init?.signal,
  });
  if (!response.ok) {
    throw new AgentApiError("Could not list stashed profiles", response.status);
  }
  return (await response.json()) as ProfileStashListResult;
}

export async function stashActiveProfile(
  baseUrl: string,
  token: string | null,
): Promise<ProfileStashPushResult> {
  const response = await agentFetch(baseUrl, token, "/v1/profiles/stash", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  if (response.status === 409) {
    const body = (await response.json()) as { message?: string; error?: string };
    throw new AgentApiError(
      body.message ?? "Another profile operation is in progress",
      response.status,
      body.error,
    );
  }
  if (!response.ok) {
    const body = (await response.json().catch(() => ({}))) as { message?: string };
    throw new AgentApiError(
      body.message ?? "Could not stash active profile",
      response.status,
    );
  }
  return (await response.json()) as ProfileStashPushResult;
}

export async function popProfileStash(
  baseUrl: string,
  token: string | null,
): Promise<ProfileStashPopResult> {
  const response = await agentFetch(baseUrl, token, "/v1/profiles/stash/pop", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  if (response.status === 409) {
    const body = (await response.json()) as { message?: string; error?: string };
    throw new AgentApiError(
      body.message ?? "Another profile operation is in progress",
      response.status,
      body.error,
    );
  }
  if (!response.ok) {
    const body = (await response.json().catch(() => ({}))) as { message?: string };
    throw new AgentApiError(
      body.message ?? "Could not restore stashed profile",
      response.status,
    );
  }
  return (await response.json()) as ProfileStashPopResult;
}

export async function fetchLibraryPlugins(
  baseUrl: string,
  token: string | null,
): Promise<LibraryPlugin[]> {
  const response = await agentFetch(baseUrl, token, "/v1/library/plugins");
  if (!response.ok) {
    return throwAgentError(response, "Could not load library plugins");
  }
  const body = (await response.json()) as { plugins: LibraryPlugin[] };
  return body.plugins;
}

export async function fetchLibraryResources(
  baseUrl: string,
  token: string | null,
): Promise<LibraryResource[]> {
  const response = await agentFetch(baseUrl, token, "/v1/library/resources");
  if (!response.ok) {
    return throwAgentError(response, "Could not load library resources");
  }
  const body = (await response.json()) as { resources: LibraryResource[] };
  return body.resources;
}

export async function fetchEnvironments(
  baseUrl: string,
  token: string | null,
): Promise<EnvironmentsListResult> {
  const response = await agentFetch(baseUrl, token, "/v1/environments");
  if (!response.ok) {
    return throwAgentError(response, "Could not list environments");
  }
  return (await response.json()) as EnvironmentsListResult;
}

export async function detectMigrateImportScope(
  baseUrl: string,
  token: string | null,
  path: string,
): Promise<MigrateDetectImportScopeResult> {
  const response = await agentFetch(baseUrl, token, "/v1/migrate/detect-import-scope", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ path }),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not detect import scope");
  }
  return (await response.json()) as MigrateDetectImportScopeResult;
}

export async function migrateExport(
  baseUrl: string,
  token: string | null,
  body: MigrateExportInput,
): Promise<MigrateExportResult> {
  const response = await agentFetch(baseUrl, token, "/v1/migrate/export", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not export");
  }
  return (await response.json()) as MigrateExportResult;
}

export async function migrateImport(
  baseUrl: string,
  token: string | null,
  body: MigrateImportInput,
): Promise<MigrateImportResult> {
  const response = await agentFetch(baseUrl, token, "/v1/migrate/import", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not import");
  }
  return (await response.json()) as MigrateImportResult;
}

export async function fetchResourceTrackedDirectories(
  baseUrl: string,
  token: string | null,
): Promise<ResourceTrackedDirectoriesResult> {
  const response = await agentFetch(baseUrl, token, "/v1/library/resource-directories");
  if (!response.ok) {
    return throwAgentError(response, "Could not load tracked directories");
  }
  return (await response.json()) as ResourceTrackedDirectoriesResult;
}

export async function addResourceTrackedDirectory(
  baseUrl: string,
  token: string | null,
  path: string,
): Promise<ResourceTrackedDirectoryAddResult> {
  const response = await agentFetch(baseUrl, token, "/v1/library/resource-directories", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ path }),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not add tracked directory");
  }
  return (await response.json()) as ResourceTrackedDirectoryAddResult;
}

export async function removeResourceTrackedDirectory(
  baseUrl: string,
  token: string | null,
  path: string,
): Promise<void> {
  const response = await agentFetch(baseUrl, token, "/v1/library/resource-directories", {
    method: "DELETE",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ path }),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not remove tracked directory");
  }
}

export async function rescanResourceTrackedDirectories(
  baseUrl: string,
  token: string | null,
): Promise<ResourceTrackedDirectoriesRescanResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    "/v1/library/resource-directories/rescan",
    { method: "POST" },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not rescan tracked directories");
  }
  return (await response.json()) as ResourceTrackedDirectoriesRescanResult;
}

export async function fetchLibraryResourceDetail(
  baseUrl: string,
  token: string | null,
  selector: string,
  options?: { pathHint?: string | null; includeContained?: boolean },
): Promise<LibraryResourceDetail> {
  const params = new URLSearchParams();
  const pathHint = options?.pathHint?.trim();
  if (pathHint) {
    params.set("path", pathHint);
  }
  if (options?.includeContained === false) {
    params.set("include_contained", "0");
  }
  const query = params.toString() ? `?${params.toString()}` : "";
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/library/resources/${encodeURIComponent(selector)}${query}`,
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not load resource details");
  }
  const body = (await response.json()) as { resource: LibraryResourceDetail };
  return body.resource;
}

export async function fetchLibraryResourceFiles(
  baseUrl: string,
  token: string | null,
  selector: string,
  options?: { pathHint?: string | null; limit?: number; offset?: number },
): Promise<LibraryResourceFilesPage> {
  const params = new URLSearchParams();
  const pathHint = options?.pathHint?.trim();
  if (pathHint) {
    params.set("path", pathHint);
  }
  if (options?.limit !== undefined) {
    params.set("limit", String(options.limit));
  }
  if (options?.offset !== undefined) {
    params.set("offset", String(options.offset));
  }
  const query = params.toString() ? `?${params.toString()}` : "";
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/library/resources/${encodeURIComponent(selector)}/files${query}`,
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not load resource files");
  }
  return (await response.json()) as LibraryResourceFilesPage;
}

export async function previewProfileCreate(
  baseUrl: string,
  token: string | null,
  body: ProfileCreateRequest,
): Promise<ProfileCreatePreview> {
  const response = await agentFetch(baseUrl, token, "/v1/profiles/preview", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not preview profile");
  }
  return (await response.json()) as ProfileCreatePreview;
}

export async function createProfile(
  baseUrl: string,
  token: string | null,
  body: ProfileCreateRequest,
): Promise<ProfileCreateResult> {
  const response = await agentFetch(baseUrl, token, "/v1/profiles", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not create profile");
  }
  return (await response.json()) as ProfileCreateResult;
}

export async function searchCloudProfiles(
  baseUrl: string,
  token: string | null,
  query: string,
): Promise<CloudProfile[]> {
  const params = new URLSearchParams();
  if (query.trim()) {
    params.set("q", query.trim());
  }
  const suffix = params.size > 0 ? `?${params.toString()}` : "";
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/cloud${suffix}`,
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not browse cloud profiles");
  }
  const body = (await response.json()) as { profiles: CloudProfile[] };
  return body.profiles;
}

export async function pullCloudProfile(
  baseUrl: string,
  token: string | null,
  body: CloudProfilePullRequest,
): Promise<CloudProfilePullResult> {
  const response = await agentFetch(baseUrl, token, "/v1/profiles/cloud/pull", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not pull cloud profile");
  }
  return (await response.json()) as CloudProfilePullResult;
}

export async function fetchCloudAuthStatus(
  baseUrl: string,
  token: string | null,
): Promise<CloudAuthStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/cloud/auth");
  if (!response.ok) {
    return throwAgentError(response, "Could not load cloud account");
  }
  return (await response.json()) as CloudAuthStatus;
}

export async function fetchHarnessSettings(
  baseUrl: string,
  token: string | null,
  projectPath?: string | null,
): Promise<HarnessSettingsPayload> {
  const query =
    projectPath && projectPath.trim()
      ? `?project=${encodeURIComponent(projectPath.trim())}`
      : "";
  const response = await agentFetch(baseUrl, token, `/v1/harness${query}`);
  if (!response.ok) {
    return throwAgentError(response, "Could not load harness settings");
  }
  return (await response.json()) as HarnessSettingsPayload;
}

export async function saveHarnessSettings(
  baseUrl: string,
  token: string | null,
  body: PutHarnessSettingsInput,
): Promise<PutHarnessSettingsResult> {
  const response = await agentFetch(baseUrl, token, "/v1/harness", {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not save harness settings");
  }
  return (await response.json()) as PutHarnessSettingsResult;
}

export async function fetchTelemetryConsent(
  baseUrl: string,
  token: string | null,
): Promise<TelemetryConsentStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/telemetry");
  if (!response.ok) {
    return throwAgentError(response, "Could not load telemetry preference");
  }
  return (await response.json()) as TelemetryConsentStatus;
}

export async function saveTelemetryConsent(
  baseUrl: string,
  token: string | null,
  enabled: boolean,
): Promise<TelemetryConsentStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/telemetry", {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ enabled }),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not save telemetry preference");
  }
  return (await response.json()) as TelemetryConsentStatus;
}

export async function resetTelemetryConsent(
  baseUrl: string,
  token: string | null,
): Promise<TelemetryConsentStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/telemetry", {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ enabled: null }),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not reset telemetry preference");
  }
  return (await response.json()) as TelemetryConsentStatus;
}

export async function fetchMarketplaces(
  baseUrl: string,
  token: string | null,
): Promise<MarketplaceListResult> {
  const response = await agentFetch(baseUrl, token, "/v1/marketplaces");
  if (!response.ok) {
    return throwAgentError(response, "Could not list marketplaces");
  }
  return (await response.json()) as MarketplaceListResult;
}

export async function fetchMarketplaceReachability(
  baseUrl: string,
  token: string | null,
  signal?: AbortSignal,
): Promise<MarketplaceReachabilityListResult> {
  const response = await agentFetch(baseUrl, token, "/v1/marketplaces/reachability", {
    signal,
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not check marketplace reachability");
  }
  return (await response.json()) as MarketplaceReachabilityListResult;
}

export async function addMarketplace(
  baseUrl: string,
  token: string | null,
  body: MarketplaceAddRequest,
): Promise<MarketplaceAddResult> {
  const response = await agentFetch(baseUrl, token, "/v1/marketplaces", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not add marketplace");
  }
  return (await response.json()) as MarketplaceAddResult;
}

export async function fetchMarketplaceSourceBranches(
  baseUrl: string,
  token: string | null,
  source: string,
): Promise<MarketplaceSourceBranchesResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/marketplaces/branches?url=${encodeURIComponent(source)}`,
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not list git branches");
  }
  return (await response.json()) as MarketplaceSourceBranchesResult;
}

export async function fetchMarketplaceTypeDetection(
  baseUrl: string,
  token: string | null,
  source: string,
): Promise<MarketplaceTypeDetectResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/marketplaces/detect?url=${encodeURIComponent(source)}`,
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not detect marketplace type");
  }
  return (await response.json()) as MarketplaceTypeDetectResult;
}

export async function fetchMarketplacePlugins(
  baseUrl: string,
  token: string | null,
  name: string,
): Promise<MarketplacePluginsResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/marketplaces/${encodeURIComponent(name)}/plugins`,
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not load marketplace plugins");
  }
  return (await response.json()) as MarketplacePluginsResult;
}

export async function addProfilePlugin(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfilePluginAddRequest,
): Promise<ProfilePluginAddResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/plugins`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not add plugin to profile");
  }
  return (await response.json()) as ProfilePluginAddResult;
}

export async function startCloudLogin(
  baseUrl: string,
  token: string | null,
): Promise<CloudAuthStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/cloud/auth/login", {
    method: "POST",
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not start cloud login");
  }
  return (await response.json()) as CloudAuthStatus;
}

export async function pollCloudLogin(
  baseUrl: string,
  token: string | null,
): Promise<CloudAuthLoginPollResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    "/v1/cloud/auth/login/poll",
    { method: "POST" },
  );
  if (!response.ok) {
    const body = (await response.json().catch(() => ({}))) as {
      message?: string;
      error?: string;
      status?: string;
      intervalMs?: number;
    };
    if (body.status === "error" || body.status === "pending") {
      return body as CloudAuthLoginPollResult;
    }
    throw new AgentApiError(
      body.message ?? "Could not poll cloud login",
      response.status,
      body.error,
    );
  }
  return (await response.json()) as CloudAuthLoginPollResult;
}

export async function cancelCloudLogin(
  baseUrl: string,
  token: string | null,
): Promise<CloudAuthStatus> {
  const response = await agentFetch(
    baseUrl,
    token,
    "/v1/cloud/auth/login/cancel",
    { method: "POST" },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not cancel cloud login");
  }
  return (await response.json()) as CloudAuthStatus;
}

export async function logoutCloudAuth(
  baseUrl: string,
  token: string | null,
): Promise<CloudAuthStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/cloud/auth/logout", {
    method: "POST",
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not sign out of cloud");
  }
  return (await response.json()) as CloudAuthStatus;
}

export async function fetchGithubAuthStatus(
  baseUrl: string,
  token: string | null,
): Promise<GithubAuthStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/github/auth");
  if (!response.ok) {
    return throwAgentError(response, "Could not load GitHub account");
  }
  return (await response.json()) as GithubAuthStatus;
}

export async function startGithubLogin(
  baseUrl: string,
  token: string | null,
): Promise<GithubAuthStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/github/auth/login", {
    method: "POST",
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not start GitHub login");
  }
  return (await response.json()) as GithubAuthStatus;
}

export async function pollGithubLogin(
  baseUrl: string,
  token: string | null,
): Promise<GithubAuthLoginPollResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    "/v1/github/auth/login/poll",
    { method: "POST" },
  );
  if (!response.ok) {
    const body = (await response.json().catch(() => ({}))) as {
      message?: string;
      error?: string;
      status?: string;
      intervalMs?: number;
    };
    if (body.status === "error" || body.status === "pending") {
      return body as GithubAuthLoginPollResult;
    }
    throw new AgentApiError(
      body.message ?? "Could not poll GitHub login",
      response.status,
      body.error,
    );
  }
  return (await response.json()) as GithubAuthLoginPollResult;
}

export async function cancelGithubLogin(
  baseUrl: string,
  token: string | null,
): Promise<GithubAuthStatus> {
  const response = await agentFetch(
    baseUrl,
    token,
    "/v1/github/auth/login/cancel",
    { method: "POST" },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not cancel GitHub login");
  }
  return (await response.json()) as GithubAuthStatus;
}

export async function logoutGithubAuth(
  baseUrl: string,
  token: string | null,
): Promise<GithubAuthStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/github/auth/logout", {
    method: "POST",
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not sign out of GitHub");
  }
  return (await response.json()) as GithubAuthStatus;
}

export async function tagProfile(
  baseUrl: string,
  token: string | null,
  name: string,
): Promise<ProfileTagResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(name)}/tag`,
    { method: "POST" },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not tag profile");
  }
  return (await response.json()) as ProfileTagResult;
}

export interface ProfileCutResult {
  profile: {
    name: string;
    version: string;
    dirty: boolean;
  };
}

export async function cutProfile(
  baseUrl: string,
  token: string | null,
  name: string,
  version: string,
): Promise<ProfileCutResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(name)}/cut`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ version }),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not tag profile version");
  }
  return (await response.json()) as ProfileCutResult;
}

export async function renameProfile(
  baseUrl: string,
  token: string | null,
  currentName: string,
  nextName: string,
): Promise<ProfileRenameResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(currentName)}/rename`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ name: nextName }),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not rename profile");
  }
  return (await response.json()) as ProfileRenameResult;
}

export async function fetchProfileDetail(
  baseUrl: string,
  token: string | null,
  name: string,
): Promise<ProfileDetail> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(name)}`,
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not load profile");
  }
  return (await response.json()) as ProfileDetail;
}

export async function patchProfileMetadata(
  baseUrl: string,
  token: string | null,
  name: string,
  body: { description?: string; tags?: string[] },
): Promise<ProfileDetail> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(name)}`,
    {
      method: "PATCH",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not update profile");
  }
  return (await response.json()) as ProfileDetail;
}

export async function patchProfileResourceHarnessScope(
  baseUrl: string,
  token: string | null,
  name: string,
  body: { resourceId: string; harnessScope: "all" | string[] },
): Promise<ProfileDetail> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(name)}/attachments`,
    {
      method: "PATCH",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not update harness scope");
  }
  return (await response.json()) as ProfileDetail;
}

export async function attachProfileComposition(
  baseUrl: string,
  token: string | null,
  name: string,
  body: { pluginId?: string; resourceId?: string },
): Promise<ProfileDetail> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(name)}/attachments`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not attach to profile");
  }
  return (await response.json()) as ProfileDetail;
}

export async function detachProfileComposition(
  baseUrl: string,
  token: string | null,
  name: string,
  body: { resourceId?: string; dependencyName?: string },
): Promise<ProfileDetail> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(name)}/attachments`,
    {
      method: "DELETE",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not detach from profile");
  }
  return (await response.json()) as ProfileDetail;
}

export async function fetchStatus(
  baseUrl: string,
  token: string | null,
  depth: GlobalProfileStatusDepth,
  projectPath?: string,
  init?: { signal?: AbortSignal },
): Promise<GlobalProfileStatus> {
  const params = new URLSearchParams({ depth });
  if (projectPath) {
    params.set("projectPath", projectPath);
  }
  const response = await agentFetch(baseUrl, token, `/v1/status?${params.toString()}`, {
    signal: init?.signal,
  });
  if (!response.ok) {
    throw new AgentApiError("Could not read live status", response.status);
  }
  return (await response.json()) as GlobalProfileStatus;
}

export async function fetchApplyPreview(
  baseUrl: string,
  token: string | null,
  body: ProfileApplyPreviewRequest,
  init?: { signal?: AbortSignal },
): Promise<ProfileApplyPreview> {
  const response = await agentFetch(baseUrl, token, "/v1/profiles/apply-preview", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    signal: init?.signal,
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not preview profile apply");
  }
  return (await response.json()) as ProfileApplyPreview;
}

export async function runConstraintRecoveryAction(
  baseUrl: string,
  token: string | null,
  body: {
    root: string;
    action: RecoveryAction;
    chosenVersion?: string;
    projectPath?: string;
  },
): Promise<void> {
  const response = await agentFetch(baseUrl, token, "/v1/recovery/run", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not run recovery action");
  }
}

export async function addProfileResource(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileAddResourceRequest,
): Promise<ProfileAddResourceResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/add-resource`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not add resource to profile");
  }
  return (await response.json()) as ProfileAddResourceResult;
}

export async function addAllProfileResources(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileAddAllResourcesRequest,
): Promise<ProfileAddAllResourcesResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/add-all-resources`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not add all resources to profile");
  }
  return (await response.json()) as ProfileAddAllResourcesResult;
}

export async function discardProfileResource(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileAddResourceRequest,
): Promise<ProfileDiscardResourceResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/discard-resource`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not discard live resource");
  }
  return (await response.json()) as ProfileDiscardResourceResult;
}

export async function discardAllProfileResources(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileDiscardAllResourcesRequest,
): Promise<ProfileDiscardAllResourcesResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/discard-all-resources`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not discard live resources");
  }
  return (await response.json()) as ProfileDiscardAllResourcesResult;
}

export async function commitProfileResource(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileAddResourceRequest & { path?: string },
): Promise<ProfileAddResourceResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/commit-resource`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not commit resource into profile");
  }
  return (await response.json()) as ProfileAddResourceResult;
}

export async function openResourcePath(
  baseUrl: string,
  token: string | null,
  body: OpenPathRequest,
): Promise<OpenPathResult> {
  const response = await agentFetch(baseUrl, token, "/v1/open-path", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    return throwAgentError(response, "Could not open resource path");
  }
  return (await response.json()) as OpenPathResult;
}

export async function removeProfileResource(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileRemoveResourceRequest,
): Promise<ProfileRemoveResourceResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/remove-resource`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not remove resource from profile");
  }
  return (await response.json()) as ProfileRemoveResourceResult;
}

export async function restoreProfileFile(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileRestoreFileRequest,
): Promise<ProfileRestoreFileResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/restore-file`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not restore profile file");
  }
  return (await response.json()) as ProfileRestoreFileResult;
}

export async function fetchProfileFileDiff(
  baseUrl: string,
  token: string | null,
  profileName: string,
  body: ProfileFileDiffRequest,
): Promise<ProfileFileDiffResult> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/profiles/${encodeURIComponent(profileName)}/file-diff`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    },
  );
  if (!response.ok) {
    return throwAgentError(response, "Could not load file diff");
  }
  return (await response.json()) as ProfileFileDiffResult;
}

export async function bootstrapProject(
  baseUrl: string,
  token: string | null,
  input: {
    projectPath: string;
    profiles?: string[];
    defaultProfile?: string;
  },
): Promise<void> {
  const response = await agentFetch(baseUrl, token, "/v1/bootstrap", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(input),
  });
  if (!response.ok) {
    const body = (await response.json().catch(() => ({}))) as {
      message?: string;
      error?: string;
    };
    throw new AgentApiError(
      body.message ?? "Project setup failed",
      response.status,
      body.error,
    );
  }
}

export async function startSwitch(
  baseUrl: string,
  token: string | null,
  input: {
    profile: string;
    scope: SwitchScope;
    projectPath?: string;
    confirmOwnedOverwrite?: boolean;
    forceRemove?: boolean;
  },
): Promise<string> {
  const response = await agentFetch(baseUrl, token, "/v1/switch", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(input),
  });
  if (response.status === 409) {
    const body = (await response.json()) as {
      error?: string;
      message?: string;
    };
    throw new AgentApiError(
      body.message ?? "Owned overwrite confirmation required",
      response.status,
      body.error,
    );
  }
  if (!response.ok) {
    const body = (await response.json().catch(() => ({}))) as {
      message?: string;
    };
    throw new AgentApiError(
      body.message ?? "Switch request failed",
      response.status,
    );
  }
  const body = (await response.json()) as { id: string };
  return body.id;
}

function isFinalEvent(event: AgentSwitchStreamEvent): event is AgentSwitchFinalEvent {
  return "type" in event && event.type === "result";
}

/** Backoff between reconnect attempts before the stream is given up. */
export const SWITCH_EVENTS_RETRY_DELAYS_MS: readonly number[] = [500, 1500];

/** Hands over the data of each server-sent event until the stream ends. */
async function readEventStream(
  body: ReadableStream<Uint8Array>,
  onData: (data: string) => void,
): Promise<void> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let pending = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) {
      return;
    }
    pending += decoder.decode(value, { stream: true });
    const blocks = pending.split("\n\n");
    pending = blocks.pop() ?? "";
    for (const block of blocks) {
      const data = block
        .split("\n")
        .filter((line) => line.startsWith("data:"))
        .map((line) => line.slice("data:".length).trimStart())
        .join("\n");
      if (data) {
        onData(data);
      }
    }
  }
}

/** Follows a switch with `fetch`: an `EventSource` cannot send the agent token. */
export function subscribeSwitchEvents(
  baseUrl: string,
  token: string | null,
  switchId: string,
  onEvent: (event: ProfileSwitchStepEvent) => void,
  onComplete: (final: AgentSwitchFinalEvent) => void,
  onError: (message: string) => void,
): () => void {
  const controller = new AbortController();
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let attempt = 0;
  let settled = false;

  const receive = (data: string) => {
    if (settled) {
      return;
    }
    let parsed: AgentSwitchStreamEvent;
    try {
      parsed = JSON.parse(data) as AgentSwitchStreamEvent;
    } catch {
      return; // ignore malformed events
    }
    if (isFinalEvent(parsed)) {
      settled = true;
      // When the previous profile was restored, the reason is only inside `result`.
      const reason = parsed.error
        ?? (parsed.result as { apply_error?: string } | null | undefined)?.apply_error;
      onComplete(reason ? { ...parsed, error: desktopAgentText(reason) } : parsed);
      controller.abort();
      return;
    }
    onEvent(parsed);
  };

  const open = async () => {
    try {
      const response = await agentFetch(baseUrl, token, `/v1/switch/${switchId}/events`, {
        headers: { accept: "text/event-stream" },
        signal: controller.signal,
      });
      if (response.ok && response.body) {
        await readEventStream(response.body, receive);
      }
    } catch {
      // a dropped connection is retried below
    }
    if (settled) {
      return;
    }
    const delay = SWITCH_EVENTS_RETRY_DELAYS_MS[attempt];
    if (delay === undefined) {
      settled = true;
      onError("Lost connection to switch progress stream");
      return;
    }
    attempt += 1;
    retryTimer = setTimeout(() => {
      retryTimer = null;
      void open();
    }, delay);
  };

  void open();
  return () => {
    settled = true;
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
    }
    controller.abort();
  };
}

export async function cancelSwitch(
  baseUrl: string,
  token: string | null,
  switchId: string,
): Promise<void> {
  const response = await agentFetch(
    baseUrl,
    token,
    `/v1/switch/${switchId}/cancel`,
    { method: "POST" },
  );
  if (!response.ok) {
    throw new AgentApiError("Cancel not available", response.status);
  }
}
