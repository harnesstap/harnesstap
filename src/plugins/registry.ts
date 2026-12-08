import type { PluginProvider } from "./types.js";
import { ClaudeCodePluginProvider } from "./providers/claude-code.js";
import { CopilotPluginProvider } from "./providers/copilot-cli.js";
import { CursorPluginProvider } from "./providers/cursor.js";
import { DeepSeekHarnessPluginProvider } from "./providers/deepseek-harness.js";
import { GoosePluginProvider } from "./providers/goose.js";

// Built on first use: a provider module can reach this one through an import cycle
// (copilot-cli -> claude-installed -> ... -> plugin-install -> registry), so building the
// map while this module loads can touch a provider class before its module has run.
let providerMap: Map<string, PluginProvider> | undefined;

function providers(): Map<string, PluginProvider> {
  providerMap ??= new Map<string, PluginProvider>([
    ["claude-code", new ClaudeCodePluginProvider()],
    ["cursor", new CursorPluginProvider()],
    ["goose", new GoosePluginProvider()],
    ["copilot-cli", new CopilotPluginProvider()],
    ["deepseek-harness", new DeepSeekHarnessPluginProvider()],
  ]);
  return providerMap;
}

export function getPluginProvider(platformId: string): PluginProvider | undefined {
  return providers().get(platformId);
}

export function getPluginProviders(platformIds?: string[]): PluginProvider[] {
  const ids = platformIds ?? [...providers().keys()];
  return ids
    .map((id) => getPluginProvider(id))
    .filter((p): p is PluginProvider => p !== undefined);
}

export function getRegisteredPluginPlatformIds(): string[] {
  return [...providers().keys()];
}
