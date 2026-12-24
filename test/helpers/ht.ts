import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const repoRoot = resolve(import.meta.dirname, "../..");

export interface HtResult {
  exitCode: number;
  stdout: string;
  stderr: string;
}

export interface HtSandbox {
  rootDir: string;
  homeDir: string;
  projectDir: string;
  /** Runs the built CLI in the project folder, with this sandbox as its home. */
  ht(...args: string[]): HtResult;
  cleanup(): void;
}

/** `HT_BIN`, or what `bun run build` leaves in dist/native. */
function htBinary(): string {
  const suffix = process.platform === "win32" ? ".exe" : "";
  const path =
    process.env.HT_BIN ?? join(repoRoot, "dist/native", `ht-${process.platform}-${process.arch}${suffix}`);
  if (!existsSync(path)) {
    throw new Error(`No ht binary at ${path}. Run \`bun run build\`, or set HT_BIN.`);
  }
  return path;
}

export function createHtSandbox(prefix: string): HtSandbox {
  const rootDir = mkdtempSync(join(tmpdir(), prefix));
  const homeDir = join(rootDir, "home");
  const projectDir = join(rootDir, "project");
  mkdirSync(homeDir);
  mkdirSync(projectDir);
  const bin = htBinary();
  const env = {
    PATH: process.env.PATH ?? "",
    HOME: homeDir,
    USERPROFILE: homeDir,
    NO_COLOR: "1",
    HARNESSTAP_TELEMETRY: "0",
    HARNESSTAP_UPDATE_CHECK: "0",
    // Nothing listens there: a test never reaches the public catalog.
    HARNESSTAP_CLOUD_URL: "http://127.0.0.1:9",
  };
  return {
    rootDir,
    homeDir,
    projectDir,
    ht(...args) {
      const result = spawnSync(bin, args, { cwd: projectDir, env, encoding: "utf-8", input: "" });
      if (result.error) throw result.error;
      return { exitCode: result.status ?? 1, stdout: result.stdout, stderr: result.stderr };
    },
    cleanup() {
      rmSync(rootDir, { recursive: true, force: true });
    },
  };
}
