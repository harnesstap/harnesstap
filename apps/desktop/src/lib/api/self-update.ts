import { Channel, invoke } from "@tauri-apps/api/core";
import { hasTauriRuntime } from "../agent-client";
import { agentFetch, throwAgentError } from "./http";

export interface DesktopUpdateAsset {
  name: string;
  browser_download_url: string;
}

export interface DesktopUpdateStatus {
  currentVersion: string;
  latestVersion: string | null;
  updateAvailable: boolean;
  notes: string;
  htmlUrl: string;
  asset: DesktopUpdateAsset | null;
}

export async function fetchDesktopUpdateStatus(
  baseUrl: string,
  token: string | null,
): Promise<DesktopUpdateStatus> {
  const response = await agentFetch(baseUrl, token, "/v1/app-update");
  if (!response.ok) {
    return throwAgentError(response, "Could not check for Desktop updates");
  }
  return (await response.json()) as DesktopUpdateStatus;
}

/** Sent by the native shell while `install_app_update` runs. */
export type UpdateProgress =
  | { phase: "downloading"; downloaded: number; total: number | null }
  | { phase: "installing" };

/**
 * The newer version this install can put in place itself, or null when the user
 * has to get it from the release page (dev build, deb or rpm, no signed update).
 */
export async function checkInAppUpdate(): Promise<string | null> {
  if (!hasTauriRuntime()) {
    return null;
  }
  try {
    return (await invoke<string | null>("in_app_update_check")) ?? null;
  } catch {
    return null;
  }
}

/** Downloads the signed update, installs it and restarts the app. */
export async function installAppUpdate(
  onProgress: (progress: UpdateProgress) => void,
): Promise<void> {
  const channel = new Channel<UpdateProgress>();
  channel.onmessage = onProgress;
  await invoke("install_app_update", { onProgress: channel });
}

export function updateProgressLabel(progress: UpdateProgress | null): string {
  if (!progress) {
    return "Downloading...";
  }
  switch (progress.phase) {
    case "downloading": {
      const { downloaded, total } = progress;
      if (!total) {
        return "Downloading...";
      }
      return `Downloading ${Math.min(100, Math.floor((downloaded / total) * 100))}%`;
    }
    case "installing":
      return "Installing...";
    default: {
      const neverProgress: never = progress;
      return neverProgress;
    }
  }
}
