import { useCallback, useEffect, useRef, useSyncExternalStore } from "react";
import {
  fetchApplyPreview,
  fetchProfiles,
  fetchProfileStash,
  fetchStatus,
} from "../lib/agent-client";
import { scopeToView, type Scope } from "../lib/api/scope";
import { mergeStatusUpdate } from "../lib/status-merge";
import type {
  GlobalProfileStatus,
  GlobalProfileStatusDepth,
  ProfileApplyPreview,
  ProfileApplyPreviewRequest,
  ProfileStashEntry,
  ProfileStashListResult,
  ProfileSummary,
} from "../lib/types";
import type { AgentClient } from "./agent-session";
import { LIVE_STATUS_POLL_MS, shouldPollLiveStatus } from "./status-poll";

export const POLL_MS = LIVE_STATUS_POLL_MS;

export interface PreviewKey {
  scope: Scope;
  projectPath: string | null;
  profile: string;
}

export function previewKeyId(key: PreviewKey): string {
  return `${key.scope}\u0000${key.projectPath ?? ""}\u0000${key.profile}`;
}

export function previewKeyFromId(id: string): PreviewKey | null {
  const parts = id.split("\u0000");
  const scope = parts[0];
  const projectPath = parts[1];
  const profile = parts[2];
  if (
    parts.length !== 3
    || projectPath === undefined
    || !profile
    || (scope !== "global" && scope !== "project")
  ) {
    return null;
  }
  return {
    scope,
    projectPath: projectPath.length > 0 ? projectPath : null,
    profile,
  };
}

export interface PreviewEntry {
  data: ProfileApplyPreview | null;
  error: string | null;
  refreshing: boolean;
}

export const EMPTY_PREVIEW: PreviewEntry = {
  data: null,
  error: null,
  refreshing: false,
};

export interface StatusStoreState {
  status: GlobalProfileStatus | null;
  statusError: string | null;
  statusRefreshing: boolean;
  /** A `full` status has been merged for the current agent connection. */
  harnessSnapshotComplete: boolean;
  profiles: ProfileSummary[];
  profilesError: string | null;
  profilesRefreshing: boolean;
  stash: ProfileStashEntry[];
  previews: Record<string, PreviewEntry>;
}

export const initialStatusStoreState: StatusStoreState = {
  status: null,
  statusError: null,
  statusRefreshing: false,
  harnessSnapshotComplete: false,
  profiles: [],
  profilesError: null,
  profilesRefreshing: false,
  stash: [],
  previews: {},
};

export interface StatusFetchers {
  fetchStatus: (
    baseUrl: string,
    token: string | null,
    depth: GlobalProfileStatusDepth,
    projectPath?: string,
    init?: { signal?: AbortSignal },
  ) => Promise<GlobalProfileStatus>;
  fetchProfiles: (
    baseUrl: string,
    token: string | null,
    projectPath?: string,
    init?: { signal?: AbortSignal },
  ) => Promise<ProfileSummary[]>;
  fetchProfileStash: (
    baseUrl: string,
    token: string | null,
    init?: { signal?: AbortSignal },
  ) => Promise<ProfileStashListResult>;
  fetchApplyPreview: (
    baseUrl: string,
    token: string | null,
    body: ProfileApplyPreviewRequest,
    init?: { signal?: AbortSignal },
  ) => Promise<ProfileApplyPreview>;
}

const defaultFetchers: StatusFetchers = {
  fetchStatus,
  fetchProfiles,
  fetchProfileStash,
  fetchApplyPreview,
};

function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error ? error.message : fallback;
}

export interface StatusStore {
  getState: () => StatusStoreState;
  subscribe: (listener: () => void) => () => void;
  /** Bind the agent connection. A changed `baseUrl` resets the harness snapshot flag. */
  setClient: (client: AgentClient | null) => void;
  getClient: () => AgentClient | null;
  refreshStatus: (
    depth: GlobalProfileStatusDepth,
    projectPath: string,
  ) => Promise<boolean>;
  refreshProfiles: (projectPath: string) => Promise<void>;
  refreshStash: () => Promise<void>;
  /** Fetch a preview while keeping the previous value on screen. */
  loadPreview: (
    key: PreviewKey,
    options?: LoadPreviewOptions,
  ) => Promise<ProfileApplyPreview | null>;
  /**
   * A fresh preview for a caller that decides something from it. `loadPreview` resolves
   * to `null` when a newer load supersedes it: this waits for that one instead.
   */
  loadLatestPreview: (key: PreviewKey) => Promise<ProfileApplyPreview | null>;
  setPreview: (key: PreviewKey, preview: ProfileApplyPreview) => void;
  setPreviewError: (key: PreviewKey, error: string | null) => void;
  setStatusError: (error: string | null) => void;
  /**
   * Abort in-flight project apply-previews whose path is not `keepProjectPath`.
   * Global preview and status polls are left running.
   */
  abortProjectPreviews: (keepProjectPath: string | null) => void;
  /** Abort in-flight requests and invalidate their generations. */
  abortInFlight: () => void;
}

export interface LoadPreviewOptions {
  /** `ensure` reuses in-flight work or a warm cache. `refresh` always fetches. */
  mode?: "ensure" | "refresh";
  /** Background preloads are not awaited by a full status refresh. */
  background?: boolean;
}

export function createStatusStore(
  fetchers: StatusFetchers = defaultFetchers,
): StatusStore {
  let state = initialStatusStoreState;
  let client: AgentClient | null = null;
  let controller = new AbortController();
  const listeners = new Set<() => void>();
  const generations = new Map<string, number>();
  const previewControllers = new Map<string, AbortController>();
  const inFlightPreviews = new Map<string, Promise<ProfileApplyPreview | null>>();
  const backgroundPreviewIds = new Set<string>();

  const setState = (patch: Partial<StatusStoreState>) => {
    state = { ...state, ...patch };
    for (const listener of listeners) {
      listener();
    }
  };

  const nextGeneration = (key: string): number => {
    const next = (generations.get(key) ?? 0) + 1;
    generations.set(key, next);
    return next;
  };

  const isCurrent = (key: string, generation: number): boolean =>
    generations.get(key) === generation;

  const patchPreview = (id: string, patch: Partial<PreviewEntry>) => {
    const current = state.previews[id] ?? EMPTY_PREVIEW;
    setState({ previews: { ...state.previews, [id]: { ...current, ...patch } } });
  };

  const previewRequestController = (id: string): AbortController => {
    previewControllers.get(id)?.abort();
    const previewController = new AbortController();
    previewControllers.set(id, previewController);
    return previewController;
  };

  const previewSignal = (previewController: AbortController): AbortSignal => {
    if (typeof AbortSignal.any === "function") {
      return AbortSignal.any([controller.signal, previewController.signal]);
    }
    return previewController.signal;
  };

  const abortPreviewId = (id: string, clearRefreshing: boolean) => {
    previewControllers.get(id)?.abort();
    previewControllers.delete(id);
    inFlightPreviews.delete(id);
    nextGeneration(`preview:${id}`);
    if (clearRefreshing) {
      const current = state.previews[id];
      if (current?.refreshing) {
        patchPreview(id, { refreshing: false });
      }
    }
  };

  const abortProjectPreviews = (keepProjectPath: string | null) => {
    const keep = keepProjectPath?.trim() || null;
    const ids = new Set([...inFlightPreviews.keys(), ...previewControllers.keys()]);
    for (const id of ids) {
      const key = previewKeyFromId(id);
      if (key?.scope !== "project") {
        continue;
      }
      if (keep && key.projectPath === keep) {
        continue;
      }
      abortPreviewId(id, true);
    }
  };

  const fetchPreview = async (
    previewKey: PreviewKey,
    id: string,
  ): Promise<ProfileApplyPreview | null> => {
    if (!client) {
      return null;
    }
    const key = `preview:${id}`;
    const generation = nextGeneration(key);
    const previewController = previewRequestController(id);
    const signal = previewSignal(previewController);
    patchPreview(id, { refreshing: true, error: null });
    try {
      const preview = await fetchers.fetchApplyPreview(
        client.baseUrl,
        client.token,
        {
          profile: previewKey.profile,
          scope: scopeToView(previewKey.scope),
          ...(previewKey.scope === "project" && previewKey.projectPath
            ? { projectPath: previewKey.projectPath }
            : {}),
        },
        { signal },
      );
      if (!isCurrent(key, generation)) {
        return null;
      }
      patchPreview(id, { data: preview, error: null, refreshing: false });
      return preview;
    } catch (error) {
      if (!isCurrent(key, generation) || isAbortError(error)) {
        if (isCurrent(key, generation)) {
          patchPreview(id, { refreshing: false });
        }
        return null;
      }
      patchPreview(id, {
        error: errorMessage(error, "Could not preview profile apply"),
        refreshing: false,
      });
      return null;
    } finally {
      if (previewControllers.get(id) === previewController) {
        previewControllers.delete(id);
      }
    }
  };

  const loadPreview = async (
    previewKey: PreviewKey,
    options?: LoadPreviewOptions,
  ): Promise<ProfileApplyPreview | null> => {
    if (!client) {
      return null;
    }
    const id = previewKeyId(previewKey);
    const mode = options?.mode ?? "refresh";
    if (options?.background) {
      backgroundPreviewIds.add(id);
    } else {
      backgroundPreviewIds.delete(id);
    }

    const inFlight = inFlightPreviews.get(id);
    if (inFlight && mode !== "refresh") {
      return inFlight;
    }
    // A refresh after apply must not reuse a fetch that started before the write.
    if (inFlight) {
      abortPreviewId(id, false);
    }
    if (mode === "ensure") {
      const existing = state.previews[id];
      if (existing?.data && !existing.refreshing) {
        return existing.data;
      }
    }

    const request = fetchPreview(previewKey, id).finally(() => {
      if (inFlightPreviews.get(id) === request) {
        inFlightPreviews.delete(id);
      }
    });
    inFlightPreviews.set(id, request);
    return request;
  };

  const loadLatestPreview = async (
    previewKey: PreviewKey,
  ): Promise<ProfileApplyPreview | null> => {
    const id = previewKeyId(previewKey);
    let preview = await loadPreview(previewKey);
    let newer = inFlightPreviews.get(id);
    while (!preview && newer) {
      preview = await newer;
      newer = inFlightPreviews.get(id);
    }
    return preview ?? state.previews[id]?.data ?? null;
  };

  const reloadLoadedPreviews = async (): Promise<void> => {
    const keys = Object.keys(state.previews)
      .map((id) => previewKeyFromId(id))
      .filter((key): key is PreviewKey => key !== null);
    if (keys.length === 0) {
      return;
    }
    const foreground: PreviewKey[] = [];
    const background: PreviewKey[] = [];
    for (const key of keys) {
      if (backgroundPreviewIds.has(previewKeyId(key))) {
        background.push(key);
      } else {
        foreground.push(key);
      }
    }
    await Promise.all(foreground.map((key) => loadPreview(key, { mode: "refresh" })));
    for (const key of background) {
      void loadPreview(key, { mode: "ensure", background: true });
    }
  };

  return {
    getState: () => state,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    setClient: (next) => {
      const previousBaseUrl = client?.baseUrl ?? null;
      client = next;
      if ((next?.baseUrl ?? null) !== previousBaseUrl) {
        setState({ harnessSnapshotComplete: false });
      }
    },
    getClient: () => client,
    async refreshStatus(depth, projectPath) {
      if (!client) {
        return false;
      }
      const key = `status:${depth}`;
      const generation = nextGeneration(key);
      const { signal } = controller;
      setState({ statusRefreshing: true });
      try {
        const next = await fetchers.fetchStatus(
          client.baseUrl,
          client.token,
          depth,
          projectPath || undefined,
          { signal },
        );
        if (!isCurrent(key, generation)) {
          return false;
        }
        setState({
          status: mergeStatusUpdate(state.status, next, depth),
          statusError: null,
          statusRefreshing: false,
          ...(depth === "full" ? { harnessSnapshotComplete: true } : {}),
        });
        if (depth === "full") {
          await reloadLoadedPreviews();
        }
        return true;
      } catch (error) {
        if (!isCurrent(key, generation) || isAbortError(error)) {
          return false;
        }
        setState({
          statusError: errorMessage(error, "Could not read live status"),
          statusRefreshing: false,
        });
        return false;
      }
    },
    async refreshProfiles(projectPath) {
      if (!client) {
        return;
      }
      const key = "profiles";
      const generation = nextGeneration(key);
      const { signal } = controller;
      setState({ profilesRefreshing: true });
      try {
        const next = await fetchers.fetchProfiles(
          client.baseUrl,
          client.token,
          projectPath || undefined,
          { signal },
        );
        if (!isCurrent(key, generation)) {
          return;
        }
        setState({ profiles: next, profilesError: null, profilesRefreshing: false });
      } catch (error) {
        if (!isCurrent(key, generation) || isAbortError(error)) {
          return;
        }
        setState({
          profilesError: errorMessage(error, "Could not list profiles"),
          profilesRefreshing: false,
        });
      }
    },
    async refreshStash() {
      if (!client) {
        return;
      }
      const key = "stash";
      const generation = nextGeneration(key);
      const { signal } = controller;
      try {
        const next = await fetchers.fetchProfileStash(client.baseUrl, client.token, {
          signal,
        });
        if (!isCurrent(key, generation)) {
          return;
        }
        setState({ stash: next.entries });
      } catch (error) {
        if (!isCurrent(key, generation) || isAbortError(error)) {
          return;
        }
        // Stash is best-effort; an unreadable stash reads as empty (matches CLI).
        setState({ stash: [] });
      }
    },
    loadPreview,
    loadLatestPreview,
    setPreview(previewKey, preview) {
      const id = previewKeyId(previewKey);
      abortPreviewId(id, false);
      patchPreview(id, { data: preview, error: null, refreshing: false });
    },
    setPreviewError(previewKey, error) {
      patchPreview(previewKeyId(previewKey), { error });
    },
    setStatusError(error) {
      setState({ statusError: error });
    },
    abortProjectPreviews,
    abortInFlight() {
      controller.abort();
      controller = new AbortController();
      for (const previewController of previewControllers.values()) {
        previewController.abort();
      }
      previewControllers.clear();
      inFlightPreviews.clear();
      for (const key of generations.keys()) {
        nextGeneration(key);
      }
      setState({
        statusRefreshing: false,
        profilesRefreshing: false,
        previews: Object.fromEntries(
          Object.entries(state.previews).map(([id, entry]) => [
            id,
            { ...entry, refreshing: false },
          ]),
        ),
      });
    },
  };
}

export const statusStore: StatusStore = createStatusStore();

function shallowEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) {
    return true;
  }
  if (
    typeof a !== "object"
    || typeof b !== "object"
    || a === null
    || b === null
  ) {
    return false;
  }
  if (Array.isArray(a) !== Array.isArray(b)) {
    return false;
  }
  const keysA = Object.keys(a);
  const keysB = Object.keys(b);
  if (keysA.length !== keysB.length) {
    return false;
  }
  const recordB = b as Record<string, unknown>;
  return keysA.every((key) =>
    Object.prototype.hasOwnProperty.call(recordB, key)
    && Object.is((a as Record<string, unknown>)[key], recordB[key]),
  );
}

/**
 * Subscribe to a slice of the status store. The selector may return a fresh
 * object; shallow-equal results keep the previous reference so consumers do
 * not re-render on every poll.
 */
export function useStatusStore<T>(
  selector: (state: StatusStoreState) => T,
  store: StatusStore = statusStore,
): T {
  const selectorRef = useRef(selector);
  selectorRef.current = selector;
  const cacheRef = useRef<{ state: StatusStoreState; value: T } | null>(null);
  const getSnapshot = useCallback(() => {
    const state = store.getState();
    const cached = cacheRef.current;
    if (cached && cached.state === state) {
      return cached.value;
    }
    const next = selectorRef.current(state);
    if (cached && shallowEqual(cached.value, next)) {
      cacheRef.current = { state, value: cached.value };
      return cached.value;
    }
    cacheRef.current = { state, value: next };
    return next;
  }, [store]);
  return useSyncExternalStore(store.subscribe, getSnapshot, getSnapshot);
}

/** Select the preview entry for a key (or the empty entry when there is no key). */
export function selectPreview(
  state: StatusStoreState,
  key: PreviewKey | null,
): PreviewEntry {
  if (!key) {
    return EMPTY_PREVIEW;
  }
  return state.previews[previewKeyId(key)] ?? EMPTY_PREVIEW;
}

/**
 * Fast status poll. Runs while `enabled` and the window is visible and
 * focused. A tick does not start while an earlier poll is still running.
 * Focusing a visible window polls once, so the user does not wait for the
 * interval. Aborts in-flight requests on unmount.
 */
export function useStatusPolling(input: {
  enabled: boolean;
  projectPath: string;
  store?: StatusStore;
}): void {
  const store = input.store ?? statusStore;
  const inFlightRef = useRef(false);
  const projectPathRef = useRef(input.projectPath);
  projectPathRef.current = input.projectPath;

  useEffect(() => {
    if (!input.enabled) {
      return;
    }

    const poll = () => {
      const visible = document.visibilityState === "visible";
      const focused = document.hasFocus();
      if (!shouldPollLiveStatus({
        enabled: true,
        visible,
        focused,
        inFlight: inFlightRef.current,
      })) {
        return;
      }
      inFlightRef.current = true;
      void store.refreshStatus("fast", projectPathRef.current).finally(() => {
        inFlightRef.current = false;
      });
    };

    const onVisibleOrFocused = () => {
      if (document.visibilityState === "visible" && document.hasFocus()) {
        poll();
      }
    };

    document.addEventListener("visibilitychange", onVisibleOrFocused);
    window.addEventListener("focus", onVisibleOrFocused);
    const timer = window.setInterval(poll, POLL_MS);
    return () => {
      document.removeEventListener("visibilitychange", onVisibleOrFocused);
      window.removeEventListener("focus", onVisibleOrFocused);
      window.clearInterval(timer);
    };
  }, [input.enabled, store]);

  useEffect(() => () => store.abortInFlight(), [store]);
}
