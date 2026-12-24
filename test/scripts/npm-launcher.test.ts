import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const launcher = join(import.meta.dir, "../../npm/bin.js");

describe.skipIf(process.platform === "win32")("npm launcher", () => {
  let dir: string;

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "ht-launcher-"));
    mkdirSync(join(dir, "native"));
    copyFileSync(launcher, join(dir, "bin.mjs"));
  });
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  function start(script: string | null, ...args: string[]) {
    if (script !== null) {
      const binary = join(dir, "native", `ht-${process.platform}-${process.arch}`);
      writeFileSync(binary, `#!/bin/sh\n${script}\n`);
      chmodSync(binary, 0o755);
    }
    return spawn("node", [join(dir, "bin.mjs"), ...args], { stdio: ["ignore", "pipe", "pipe"] });
  }

  test("passes on arguments, output and the exit code", async () => {
    const child = start('echo "$#:$2"; exit 7', "a", "b c");
    let out = "";
    child.stdout.on("data", (chunk) => { out += chunk; });
    expect(await once(child, "close")).toEqual([7, null]);
    expect(out).toBe("2:b c\n");
  });

  test("ends with the signal that ended ht", async () => {
    const child = start("echo ready; exec sleep 20");
    await once(child.stdout, "data");
    child.kill("SIGTERM");
    expect(await once(child, "close")).toEqual([null, "SIGTERM"]);
  });

  test("says so when there is no build for this machine", async () => {
    const child = start(null);
    let err = "";
    child.stderr.on("data", (chunk) => { err += chunk; });
    expect(await once(child, "close")).toEqual([1, null]);
    expect(err).toContain(`HarnessTap has no build for ${process.platform}-${process.arch}.`);
  });
});
