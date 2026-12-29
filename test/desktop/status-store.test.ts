import { describe, expect, it } from "bun:test";
import type {
  GlobalProfileStatus,
  ProfileApplyPreview,
  ProfileSummary,
} from "../../apps/desktop/src/lib/types.ts";
import {
  createStatusStore,
  type PreviewKey,
  previewKeyId,
  type StatusFetchers,
} from "../../apps/desktop/src/state/status-store.ts";

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function status(activeProfile: string, overrides: Partial<GlobalProfileStatus> = {}): GlobalProfileStatus {
  return {
    active_profile: activeProfile,
    profile_exists: true,
    applied: true,
    snapshot_id: null,
    snapshot_at: null,
    stack_in_sync: true,
    has_drift: false,
    depth: "full",
    as_of: "2026-01-01T00:00:00.000Z",
    panel: { status: "green", reasons: [] },
    harnesses: {},
    ...overrides,
  };
}

function preview(profile: string): ProfileApplyPreview {
  return { profile, scope: "home", contents: null, untracked_resources: [] };
}

function profiles(...names: string[]): ProfileSummary[] {
  return names.map((name) => ({ name }) as ProfileSummary);
}

const unused = () => Promise.reject(new Error("not used in this test"));

function storeWith(overrides: Partial<StatusFetchers>) {
  const store = createStatusStore({
    fetchStatus: unused,
    fetchProfiles: unused,
    fetchProfileStash: unused,
    fetchApplyPreview: unused,
    ...overrides,
  });
  store.setClient({ baseUrl: "http://127.0.0.1:7474", token: "t" });
  return store;
}

const globalKey: PreviewKey = { scope: "global", projectPath: null, profile: "work" };

describe("status store generation counter", () => {
  it("drops a late response when a newer request for the same key resolved first", async () => {
    const first = deferred<GlobalProfileStatus>();
    const second = deferred<GlobalProfileStatus>();
    const calls: Deferred<GlobalProfileStatus>[] = [first, second];
    const store = storeWith({
      fetchStatus: () => calls.shift()?.promise ?? unused(),
    });

    const firstRequest = store.refreshStatus("full", "");
    const secondRequest = store.refreshStatus("full", "");

    second.resolve(status("newer"));
    expect(await secondRequest).toBe(true);
    expect(store.getState().status?.active_profile).toBe("newer");

    first.resolve(status("stale"));
    expect(await firstRequest).toBe(false);
    expect(store.getState().status?.active_profile).toBe("newer");
  });

  it("keeps fast and full status requests on separate keys so neither drops the other", async () => {
    const full = deferred<GlobalProfileStatus>();
    const fast = deferred<GlobalProfileStatus>();
    const store = storeWith({
      fetchStatus: (_baseUrl, _token, depth) => (depth === "full" ? full.promise : fast.promise),
    });

    const fullRequest = store.refreshStatus("full", "");
    const fastRequest = store.refreshStatus("fast", "");
    fast.resolve(status("fast", { depth: "fast", harnesses: {} }));
    await fastRequest;
    full.resolve(
      status("full", { harnesses: { cursor: { plugins: [], mcp: [] } } }),
    );
    expect(await fullRequest).toBe(true);
    expect(store.getState().harnessSnapshotComplete).toBe(true);
    expect(Object.keys(store.getState().status?.harnesses ?? {})).toEqual(["cursor"]);
  });

  it("ignores a stale preview response after a direct write for the same key", async () => {
    const pending = deferred<ProfileApplyPreview>();
    const store = storeWith({ fetchApplyPreview: () => pending.promise });

    const load = store.loadPreview(globalKey);
    store.setPreview(globalKey, preview("written"));
    pending.resolve(preview("stale"));
    expect(await load).toBeNull();
      expect(store.getState().previews[previewKeyId(globalKey)]?.data?.profile).toBe("written");
  });

  it("reloads held apply previews when full live status refresh succeeds", async () => {
    const previews: ProfileApplyPreview[] = [preview("stale"), preview("fresh")];
    const store = storeWith({
      fetchStatus: () => Promise.resolve(status("work")),
      fetchApplyPreview: () => Promise.resolve(previews.shift() ?? preview("extra")),
    });

    await store.loadPreview(globalKey);
    expect(store.getState().previews[previewKeyId(globalKey)]?.data?.profile).toBe(
      "stale",
    );

    expect(await store.refreshStatus("full", "")).toBe(true);
    expect(store.getState().previews[previewKeyId(globalKey)]?.data?.profile).toBe(
      "fresh",
    );
  });

  it("does not reload apply previews on fast status polls", async () => {
    let previewCalls = 0;
    const store = storeWith({
      fetchStatus: () => Promise.resolve(status("work", { depth: "fast" })),
      fetchApplyPreview: () => {
        previewCalls += 1;
        return Promise.resolve(preview("held"));
      },
    });

    await store.loadPreview(globalKey);
    expect(previewCalls).toBe(1);
    expect(await store.refreshStatus("fast", "")).toBe(true);
    expect(previewCalls).toBe(1);
    expect(store.getState().previews[previewKeyId(globalKey)]?.data?.profile).toBe(
      "held",
    );
  });

  it("invalidates every in-flight request when aborted", async () => {
    const pending = deferred<ProfileSummary[]>();
    const store = storeWith({ fetchProfiles: () => pending.promise });
    const request = store.refreshProfiles("");
    expect(store.getState().profilesRefreshing).toBe(true);
    store.abortInFlight();
    pending.resolve(profiles("late"));
    await request;
    expect(store.getState().profiles).toEqual([]);
    expect(store.getState().profilesRefreshing).toBe(false);
  });
});

describe("status store never nulls a held value on refetch", () => {
  it("keeps the previous status visible and flags refreshing while a poll is in flight", async () => {
    const calls: Deferred<GlobalProfileStatus>[] = [deferred(), deferred()];
    let index = 0;
    const store = storeWith({ fetchStatus: () => calls[index++]!.promise });

    const first = store.refreshStatus("full", "");
    calls[0]!.resolve(status("held"));
    await first;

    const second = store.refreshStatus("full", "");
    expect(store.getState().statusRefreshing).toBe(true);
    expect(store.getState().status?.active_profile).toBe("held");

    calls[1]!.resolve(status("replaced"));
    await second;
    expect(store.getState().statusRefreshing).toBe(false);
    expect(store.getState().status?.active_profile).toBe("replaced");
  });

  it("keeps the previous apply preview while reloading and after a failed reload", async () => {
    const calls: Deferred<ProfileApplyPreview>[] = [deferred(), deferred(), deferred()];
    let index = 0;
    const store = storeWith({ fetchApplyPreview: () => calls[index++]!.promise });
    const id = previewKeyId(globalKey);

    const first = store.loadPreview(globalKey);
    expect(store.getState().previews[id]).toEqual({ data: null, error: null, refreshing: true });
    calls[0]!.resolve(preview("work"));
    await first;

    const second = store.loadPreview(globalKey);
    expect(store.getState().previews[id]?.refreshing).toBe(true);
    expect(store.getState().previews[id]?.data?.profile).toBe("work");
    calls[1]!.resolve(preview("work"));
    await second;

    const third = store.loadPreview(globalKey);
    calls[2]!.reject(new Error("agent offline"));
    await third;
    expect(store.getState().previews[id]).toEqual({
      data: preview("work"),
      error: "agent offline",
      refreshing: false,
    });
  });

  it("keeps the previous profiles list when a refetch fails", async () => {
    const calls: Deferred<ProfileSummary[]>[] = [deferred(), deferred()];
    let index = 0;
    const store = storeWith({ fetchProfiles: () => calls[index++]!.promise });

    const first = store.refreshProfiles("");
    calls[0]!.resolve(profiles("work", "home"));
    await first;

    const second = store.refreshProfiles("");
    calls[1]!.reject(new Error("boom"));
    await second;
    expect(store.getState().profiles.map((profile) => profile.name)).toEqual(["work", "home"]);
    expect(store.getState().profilesError).toBe("boom");
    expect(store.getState().profilesRefreshing).toBe(false);
  });

  it("resets the harness snapshot flag only when the agent base URL changes", async () => {
    const store = storeWith({ fetchStatus: () => Promise.resolve(status("work")) });
    await store.refreshStatus("full", "");
    expect(store.getState().harnessSnapshotComplete).toBe(true);

    store.setClient({ baseUrl: "http://127.0.0.1:7474", token: "rotated" });
    expect(store.getState().harnessSnapshotComplete).toBe(true);

    store.setClient({ baseUrl: "http://127.0.0.1:7500", token: "rotated" });
    expect(store.getState().harnessSnapshotComplete).toBe(false);
  });
});

const projectKey: PreviewKey = {
  scope: "project",
  projectPath: "/repo",
  profile: "project default",
};

function projectPreview(profile: string): ProfileApplyPreview {
  return { profile, scope: "project", contents: null, untracked_resources: [] };
}

describe("status store preview preload", () => {
  it("dedupes in-flight loadPreview calls for the same key", async () => {
    const pending = deferred<ProfileApplyPreview>();
    let calls = 0;
    const store = storeWith({
      fetchApplyPreview: () => {
        calls += 1;
        return pending.promise;
      },
    });

    const first = store.loadPreview(projectKey, { mode: "ensure", background: true });
    const second = store.loadPreview(projectKey, { mode: "ensure" });
    pending.resolve(projectPreview("project default"));
    expect(await first).toEqual(projectPreview("project default"));
    expect(await second).toEqual(projectPreview("project default"));
    expect(calls).toBe(1);
  });

  it("ensure reuses a warm cache so the first Project open does not rescan", async () => {
    let calls = 0;
    const store = storeWith({
      fetchApplyPreview: () => {
        calls += 1;
        return Promise.resolve(projectPreview("project default"));
      },
    });

    await store.loadPreview(projectKey, { mode: "ensure", background: true });
    expect(calls).toBe(1);
    expect(await store.loadPreview(projectKey, { mode: "ensure" })).toEqual(
      projectPreview("project default"),
    );
    expect(calls).toBe(1);
  });

  it("waits for the newer load when a decision's preview is superseded", async () => {
    const calls: Deferred<ProfileApplyPreview>[] = [deferred(), deferred()];
    let index = 0;
    const store = storeWith({
      fetchApplyPreview: () => calls[index++]!.promise,
    });

    const first = store.loadLatestPreview(globalKey);
    const second = store.loadPreview(globalKey, { mode: "refresh" });
    calls[0]!.resolve(preview("stale"));
    calls[1]!.resolve(preview("fresh"));

    expect(await first).toEqual(preview("fresh"));
    expect(await second).toEqual(preview("fresh"));
  });

  it("refresh does not reuse a preview fetch that started earlier", async () => {
    const calls: Deferred<ProfileApplyPreview>[] = [deferred(), deferred()];
    let index = 0;
    const store = storeWith({
      fetchApplyPreview: () => calls[index++]!.promise,
    });
    const id = previewKeyId(globalKey);

    const first = store.loadPreview(globalKey);
    const second = store.loadPreview(globalKey, { mode: "refresh" });
    calls[0]!.resolve(preview("stale"));
    calls[1]!.resolve(preview("fresh"));

    expect(await first).toBeNull();
    expect(await second).toEqual(preview("fresh"));
    expect(store.getState().previews[id]?.data?.profile).toBe("fresh");
  });

  it("refresh still fetches after a warm ensure", async () => {
    let calls = 0;
    const store = storeWith({
      fetchApplyPreview: () => {
        calls += 1;
        return Promise.resolve(projectPreview(`v${calls}`));
      },
    });

    await store.loadPreview(projectKey, { mode: "ensure", background: true });
    await store.loadPreview(projectKey, { mode: "refresh" });
    expect(calls).toBe(2);
    expect(store.getState().previews[previewKeyId(projectKey)]?.data?.profile).toBe("v2");
  });

  it("aborts an in-flight project preload when the project path changes", async () => {
    const pending = deferred<ProfileApplyPreview>();
    const store = storeWith({ fetchApplyPreview: () => pending.promise });
    const load = store.loadPreview(projectKey, { mode: "ensure", background: true });
    expect(store.getState().previews[previewKeyId(projectKey)]?.refreshing).toBe(true);

    store.abortProjectPreviews("/other");
    pending.resolve(projectPreview("stale"));
    expect(await load).toBeNull();
    expect(store.getState().previews[previewKeyId(projectKey)]?.refreshing).toBe(false);
    expect(store.getState().previews[previewKeyId(projectKey)]?.data).toBeNull();
  });

  it("does not abort a preload for the project path that is still selected", async () => {
    const pending = deferred<ProfileApplyPreview>();
    const store = storeWith({ fetchApplyPreview: () => pending.promise });
    const load = store.loadPreview(projectKey, { mode: "ensure", background: true });
    store.abortProjectPreviews("/repo");
    pending.resolve(projectPreview("project default"));
    expect(await load).toEqual(projectPreview("project default"));
  });

  it("does not wait on a background project preview when full status refresh finishes", async () => {
    const statusPending = deferred<GlobalProfileStatus>();
    const previewPending = deferred<ProfileApplyPreview>();
    const store = storeWith({
      fetchStatus: () => statusPending.promise,
      fetchApplyPreview: () => previewPending.promise,
    });

    const preload = store.loadPreview(projectKey, { mode: "ensure", background: true });
    const refresh = store.refreshStatus("full", "/repo");
    statusPending.resolve(status("work"));
    expect(await refresh).toBe(true);
    expect(store.getState().previews[previewKeyId(projectKey)]?.refreshing).toBe(true);

    previewPending.resolve(projectPreview("project default"));
    await preload;
  });
});

