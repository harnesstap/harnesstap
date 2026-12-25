#!/usr/bin/env node
// Runs the ht binary for this machine: the npm package holds one per platform in dist/native.
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";

const platform = `${process.platform}-${process.arch}`;
const suffix = process.platform === "win32" ? ".exe" : "";
const binary = fileURLToPath(new URL(`./native/ht-${platform}${suffix}`, import.meta.url));

if (!existsSync(binary)) {
  console.error(`HarnessTap has no build for ${platform}.`);
  console.error("It runs on macOS, Linux and Windows, on x64 and arm64.");
  process.exit(1);
}

const child = spawn(binary, process.argv.slice(2), { stdio: "inherit" });

// A terminal sends Ctrl-C and Ctrl-\ to ht too: only wait for its answer. Anything else is passed on.
const signals = ["SIGINT", "SIGQUIT", "SIGTERM", "SIGHUP"];
for (const signal of signals) {
  process.on(signal, () => {
    const fromTerminal = process.stdin.isTTY && (signal === "SIGINT" || signal === "SIGQUIT");
    if (!fromTerminal) child.kill(signal);
  });
}

child.on("error", (error) => {
  console.error(`HarnessTap could not start: ${error.message}`);
  process.exit(1);
});
child.on("exit", (code, signal) => {
  if (signal) {
    for (const name of signals) process.removeAllListeners(name);
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code ?? 1);
});
