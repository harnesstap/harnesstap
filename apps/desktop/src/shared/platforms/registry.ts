import type {
  MaterialResourceType,
  PlatformDefinition,
  PlatformFeature,
} from "../types.js";

// ── Platform definitions ────────────────────────────────────────────────
// Each platform declares what features it supports and where files live.

type PlatformDefOptions = {
  skillEmission?: PlatformDefinition["skillEmission"];
  hostManagedPaths?: PlatformDefinition["hostManagedPaths"];
  relatedLocations?: PlatformDefinition["relatedLocations"];
  hostPluginRuntimeModules?: boolean;
  detectionPaths?: PlatformDefinition["detectionPaths"];
};

/** `.agents/` convention harnesses that also read a JSON `mcpServers` file. */
/** Skill folders a harness used before its current ones; still scanned. */
const AGENTS_CONVENTION_PREVIOUS_SKILLS: Partial<Record<string, { project: string; global: string }>> = {
  kilo: { project: ".kilocode/skills/", global: "~/.kilocode/skills/" },
};

const AGENTS_CONVENTION_MCP: Record<string, { project: string; global: string }> = {
  droid: { project: ".factory/mcp.json", global: "~/.factory/mcp.json" },
};

function def(
  id: string,
  name: string,
  features: PlatformFeature[],
  projectPaths: PlatformDefinition["projectPaths"],
  globalPaths: PlatformDefinition["globalPaths"],
  options?: PlatformDefinition["skillEmission"] | PlatformDefOptions,
): PlatformDefinition {
  const normalized: PlatformDefOptions =
    typeof options === "string" || options === undefined
      ? { skillEmission: options }
      : options;
  return {
    id,
    name,
    supports: new Set(features),
    projectPaths,
    globalPaths,
    ...(normalized.skillEmission ? { skillEmission: normalized.skillEmission } : {}),
    ...(normalized.hostManagedPaths
      ? { hostManagedPaths: normalized.hostManagedPaths }
      : {}),
    ...(normalized.relatedLocations
      ? { relatedLocations: normalized.relatedLocations }
      : {}),
    ...(normalized.hostPluginRuntimeModules
      ? { hostPluginRuntimeModules: true }
      : {}),
    ...(normalized.detectionPaths ? { detectionPaths: normalized.detectionPaths } : {}),
  };
}

const ALL: PlatformFeature[] = [
  "instructions",
  "skills",
  "rules",
  "mcp",
  "permissions",
  "hooks",
  "agents",
  "commands",
  "env_vars",
  "model_config",
];

const PLATFORMS: PlatformDefinition[] = [
  // ── Full-featured platforms ──────────────────────────────────────────
  def("claude-code", "Claude Code", ALL, {
    instructions: "CLAUDE.md",
    skills: ".claude/skills/",
    rules: ".claude/rules/",
    mcp: ".mcp.json",
    permissions: ".claude/settings.json",
    hooks: ".claude/settings.json",
    agents: ".claude/agents/",
    commands: ".claude/commands/",
    settings: ".claude/settings.json",
  }, {
    instructions: "~/.claude/CLAUDE.md",
    skills: "~/.claude/skills/",
    rules: "~/.claude/rules/",
    mcp: "~/.claude.json",
    agents: "~/.claude/agents/",
    commands: "~/.claude/commands/",
    settings: "~/.claude/settings.json",
    plugins: "~/.claude/plugins/",
  }, { hostPluginRuntimeModules: true }),

  def("codex", "Codex", [
    "instructions", "skills", "rules", "mcp", "permissions",
    "hooks", "agents", "commands", "env_vars", "model_config",
  ], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    mcp: ".codex/config.toml",
    permissions: ".codex/config.toml",
    hooks: ".codex/hooks.json",
    agents: ".codex/agents/",
    commands: ".codex/prompts/",
    settings: ".codex/config.toml",
  }, {
    instructions: "~/.codex/AGENTS.md",
    skills: "~/.agents/skills/",
    settings: "~/.codex/config.toml",
    agents: "~/.codex/agents/",
    commands: "~/.codex/prompts/",
  }),

  def("cursor", "Cursor", [
    "instructions", "skills", "rules", "mcp", "agents", "hooks"
  ], {
    instructions: "AGENTS.md",
    legacy_instructions: ".cursorrules",
    rules: ".cursor/rules/",
    skills: ".agents/skills/",
    mcp: ".cursor/mcp.json",
    agents: ".cursor/agents/",
    hooks: ".cursor/hooks.json",
  }, {
    rules: "~/.cursor/rules/",
    skills: "~/.cursor/skills/",
    settings: "~/.cursor/mcp.json",
    agents: "~/.cursor/agents/",
    hooks: "~/.cursor/hooks.json",
    plugins: "~/.cursor/plugins/",
  }, {
    hostManagedPaths: {
      skills: "~/.cursor/skills-cursor/",
    },
    relatedLocations: [
      // Shown on the Cursor harness only while Cursor still loads third-party
      // Plugins, Skills, and other configs. Cursor does not load Claude's
      // plugin install tree as its own plugins.
      { path: "~/.claude/plugins/", surfaces: ["plugins"] },
      { path: "~/.claude/skills/", surfaces: ["skills"] },
    ],
  }),

  // ── Platforms using .agents/ convention ──────────────────────────────
  def("warp", "Warp", ["instructions", "skills"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
  }, {
    skills: "~/.agents/skills/",
  }, {
    detectionPaths: {
      project: [".warp/"],
      global: ["~/.warp"],
    },
  }),

  def("opencode", "OpenCode", ["instructions", "skills", "mcp", "agents", "commands"], {
    instructions: "AGENTS.md",
    skills: ".opencode/skills/",
    agents: ".opencode/agents/",
    commands: ".opencode/commands/",
    pathAlternates: {
      commands: [".opencode/command/"],
      agents: [".opencode/agent/"],
      skills: [".agents/skills/"],
    },
    mcp: "opencode.json",
  }, {
    skills: "~/.config/opencode/skills/",
    agents: "~/.config/opencode/agents/",
    commands: "~/.config/opencode/commands/",
    settings: "~/.config/opencode/opencode.json",
    pathAlternates: {
      commands: ["~/.config/opencode/command/"],
      agents: ["~/.config/opencode/agent/"],
    },
  }, {
    relatedLocations: [
      { path: "~/.agents/skills/", surfaces: ["skills"] },
      { path: "~/.claude/skills/", surfaces: ["skills"] },
      { path: "~/.agents/AGENTS.md", surfaces: ["instructions"] },
    ],
  }),

  // Copilot reads workspace MCP servers from `.mcp.json` (`.github/mcp.json`
  // only when the folder has no `.mcp.json`); `.vscode/mcp.json` is no longer read.
  // https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-mcp-servers
  // https://code.visualstudio.com/docs/agents/reference/mcp-configuration
  def("github-copilot", "GitHub Copilot", ["instructions", "skills", "rules", "mcp", "agents"], {
    instructions: ".github/copilot-instructions.md",
    rules: ".github/instructions/",
    skills: ".agents/skills/",
    agents: ".github/agents/",
    mcp: ".mcp.json",
  }, {
    skills: "~/.copilot/skills/",
    settings: "~/.copilot/mcp-config.json",
  }, "instruction-only"),

  def("copilot-cli", "Copilot CLI", ["instructions", "skills", "mcp", "agents"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    mcp: ".mcp.json",
    agents: ".github/agents/",
  }, {
    skills: "~/.copilot/skills/",
    settings: "~/.copilot/mcp-config.json",
    plugins: "~/.copilot/installed-plugins/",
    pathAlternates: {
      settings: ["~/.copilot/settings.json"],
    },
  }),

  def("gemini-cli", "Gemini CLI", ["instructions", "skills", "commands", "mcp"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    commands: "commands/",
    settings: "gemini-extension.json",
    mcp: ".gemini/settings.json",
  }, {
    skills: "~/.gemini/skills/",
    settings: "~/.gemini/settings.json",
  }, "instruction-only"),

  // Windsurf is now Devin Desktop. Its Devin Local agent uses the Devin CLI
  // layout: rules in `.devin/rules/` with `trigger` frontmatter (`.windsurf/rules/`
  // and `.windsurfrules` still load), skills in `.agents/skills/` and
  // `~/.agents/skills/` (also `~/.config/devin/skills/`), MCP in `.devin/mcp_config.json` and
  // `~/.config/devin/mcp_config.json`.
  // https://docs.devin.ai/desktop/devin-local/customizations
  def("windsurf", "Windsurf", ["instructions", "skills", "rules", "mcp"], {
    instructions: ".windsurfrules",
    rules: ".devin/rules/",
    legacy_rules: ".windsurf/rules/",
    skills: ".agents/skills/",
    mcp: ".devin/mcp_config.json",
    pathAlternates: {
      rules: [".windsurf/rules/"],
      skills: [".devin/skills/", ".windsurf/skills/"],
    },
  }, {
    skills: "~/.agents/skills/",
    rules: "~/.devin/rules/",
    mcp: "~/.config/devin/mcp_config.json",
    settings: "~/.codeium/windsurf/mcp_config.json",
    pathAlternates: {
      skills: ["~/.config/devin/skills/", "~/.codeium/windsurf/skills/"],
    },
  }),

  def("cline", "Cline", ["instructions", "skills", "rules", "mcp"], {
    instructions: "AGENTS.md",
    rules: ".clinerules/",
    legacy_rules: ".clinerules",
    skills: ".agents/skills/",
  }, {
    skills: "~/.agents/skills/",
    settings: "~/.cline/data/settings/cline_mcp_settings.json",
  }, "instruction-only"),

  // Roo reads every file under `.roo/rules/` as plain text; `.roomodes` holds
  // custom modes, not rules.
  // https://roocodeinc.github.io/Roo-Code/features/custom-instructions/
  def("roo", "Roo Code", ["instructions", "skills", "rules", "mcp"], {
    instructions: "AGENTS.md",
    rules: ".roo/rules/",
    skills: ".roo/skills/",
    mcp: ".roo/mcp.json",
  }, {
    skills: "~/.roo/skills/",
    settings: "~/Library/Application Support/Code/User/globalStorage/rooveterinaryinc.roo-cline/settings/mcp_settings.json",
  }),

  def("continue", "Continue", ["instructions", "skills", "mcp"], {
    instructions: "AGENTS.md",
    skills: ".continue/skills/",
    mcp: ".continue/mcp.json",
  }, {
    skills: "~/.continue/skills/",
  }),

  def("goose", "Goose", ["instructions", "skills", "mcp", "hooks", "commands"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    commands: "recipes/",
    mcp: ".config/goose/config.yaml",
    pathAlternates: {
      instructions: [".goosehints"],
      skills: [".goose/skills/"],
    },
  }, {
    instructions: "~/.config/goose/.goosehints",
    skills: "~/.agents/skills/",
    settings: "~/.config/goose/config.yaml",
    plugins: "~/.agents/plugins/",
  }),

  def("trae", "Trae", ["instructions", "skills", "rules", "mcp"], {
    instructions: "AGENTS.md",
    rules: ".traerules",
    skills: ".trae/skills/",
    mcp: ".trae/mcp.json",
  }, {
    skills: "~/.trae/skills/",
  }),

  def("openhands", "OpenHands", ["instructions", "skills", "mcp"], {
    instructions: "AGENTS.md",
    skills: ".openhands/skills/",
  }, {
    skills: "~/.openhands/skills/",
    settings: "~/.openhands/mcp.json",
  }),

  def("kiro", "Kiro", ["instructions", "skills", "rules", "mcp", "hooks"], {
    instructions: "AGENTS.md",
    rules: ".kiro/steering/",
    skills: ".kiro/skills/",
    mcp: ".kiro/settings/mcp.json",
    hooks: ".kiro/hooks/",
    pathAlternates: {
      skills: [".agents/skills/"],
    },
  }, {
    skills: "~/.kiro/skills/",
    settings: "~/.kiro/settings/mcp.json",
    hooks: "~/.kiro/hooks/",
  }),

  // Pi extensions install via `pi install git:...`, not plugin apply.
  // HarnessTap can scan `.agents/skills/` but cannot materialize pi-extension/index.js.
  def("pi", "Pi", ["instructions", "skills"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
  }, {}),

  // Google Antigravity (IDE / CLI / AGY) share the same workspace layout.
  // Workflows stopped working on 2026-10-19; commands are emitted as skills
  // and the old workflow folders are only scanned for import.
  // https://antigravity.google/docs/migration/workflows-to-skills
  def("antigravity", "Antigravity", [
    "instructions", "skills", "rules", "mcp", "commands",
  ], {
    instructions: "AGENTS.md",
    rules: ".agents/rules/",
    skills: ".agents/skills/",
    commands: ".agents/skills/",
    mcp: ".agents/mcp_config.json",
    pathAlternates: {
      instructions: ["GEMINI.md"],
      commands: [".agents/workflows/"],
    },
  }, {
    instructions: "~/.gemini/GEMINI.md",
    skills: "~/.gemini/skills/",
    commands: "~/.gemini/skills/",
    pathAlternates: {
      commands: ["~/.gemini/config/global_workflows/", "~/.gemini/config/workflows/"],
    },
    settings: "~/.gemini/config/mcp_config.json",
  }),

  def("amazon-q", "Amazon Q Developer", ["instructions", "rules", "mcp"], {
    instructions: "AmazonQ.md",
    rules: ".amazonq/rules/",
    mcp: ".amazonq/mcp.json",
    pathAlternates: {
      instructions: ["AGENTS.md"],
    },
  }, {
    settings: "~/.aws/amazonq/mcp.json",
  }),

  def("aider", "Aider", ["instructions"], {
    instructions: "CONVENTIONS.md",
    settings: ".aider.conf.yml",
    pathAlternates: {
      instructions: ["AGENTS.md"],
    },
  }, {
    settings: "~/.aider.conf.yml",
  }),

  def("zed", "Zed", ["instructions", "skills", "mcp"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    mcp: ".zed/settings.json",
    pathAlternates: {
      instructions: [".rules"],
    },
  }, {
    instructions: "~/.config/zed/AGENTS.md",
    skills: "~/.agents/skills/",
    settings: "~/.config/zed/settings.json",
  }),

  // Devin CLI keeps MCP servers in dedicated `mcp_config.json` files (servers
  // still in `config.json` are migrated by Devin on startup) and rules in
  // `.devin/rules/` with `trigger` frontmatter.
  // https://docs.devin.ai/cli/extensibility/mcp
  // https://docs.devin.ai/cli/extensibility/rules
  def("devin", "Devin", ["instructions", "skills", "rules", "mcp"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    rules: ".devin/rules/",
    mcp: ".devin/mcp_config.json",
    settings: ".devin/config.json",
    pathAlternates: {
      instructions: ["AGENTS.local.md", "AGENT.md"],
      skills: [".devin/skills/"],
    },
  }, {
    instructions: "~/.config/devin/AGENTS.md",
    skills: "~/.agents/skills/",
    rules: "~/.devin/rules/",
    mcp: "~/.config/devin/mcp_config.json",
    settings: "~/.config/devin/config.json",
  }),

  def("jules", "Jules", ["instructions", "skills"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    pathAlternates: {
      instructions: ["JULES.md"],
    },
  }, {
    skills: "~/.agents/skills/",
  }, {
    detectionPaths: {
      project: ["JULES.md"],
      global: ["~/.jules", "~/JULES.md"],
    },
  }),

  def("cody", "Sourcegraph Cody", ["instructions", "mcp"], {
    instructions: "AGENTS.md",
    settings: "cody.json",
  }, {
    settings: "~/.config/sourcegraph/cody.json",
  }),

  def("grok-build", "Grok Build", [
    "instructions",
    "skills",
    "mcp",
    "permissions",
    "hooks",
    "agents",
    "commands",
    "model_config",
  ], {
    instructions: "AGENTS.md",
    skills: ".grok/skills/",
    agents: ".grok/agents/",
    hooks: ".grok/hooks/",
    commands: ".agents/commands/",
    mcp: ".grok/config.toml",
    permissions: ".grok/config.toml",
    settings: ".grok/config.toml",
    pathAlternates: {
      instructions: ["AGENT.md", "Agents.md"],
      skills: [".agents/skills/"],
    },
  }, {
    skills: "~/.grok/skills/",
    agents: "~/.grok/agents/",
    hooks: "~/.grok/hooks/",
    commands: "~/.agents/commands/",
    settings: "~/.grok/config.toml",
    pathAlternates: {
      skills: ["~/.agents/skills/"],
    },
  }, {
    relatedLocations: [
      { path: "~/.claude/skills/", surfaces: ["skills"] },
    ],
  }),

  def("deepseek-harness", "DeepSeek Harness", [
    "instructions",
    "skills",
    "mcp",
    "permissions",
    "hooks",
    "agents",
    "model_config",
  ], {
    instructions: "AGENTS.md",
    skills: ".dsh/skills/",
    hooks: ".dsh/hooks/",
    pathAlternates: {
      skills: [".agents/skills/"],
    },
  }, {
    instructions: "~/.dsh/AGENTS.md",
    skills: "~/.dsh/skills/",
    hooks: "~/.dsh/hooks/",
    mcp: "~/.dsh/cordis.patch.yml",
    settings: "~/.dsh/settings.yaml",
    agents: "~/.dsh/.agent-presets/",
    plugins: "~/.dsh/profiles/web/",
  }),

  def("muse-code", "Muse Code", ["instructions", "skills", "mcp", "hooks"], {
    instructions: "AGENTS.md",
    skills: ".agents/skills/",
    hooks: ".muse/hooks.json",
  }, {
    settings: "~/.config/muse/settings.json",
    mcp: "~/.config/muse/settings.json",
    skills: "~/.config/muse/skills/",
    pathAlternates: {
      settings: ["~/.config/muse/"],
    },
  }, {
    relatedLocations: [
      { path: "~/.agents/skills/", surfaces: ["skills"] },
      { path: "~/.claude/skills/", surfaces: ["skills"] },
      { path: "~/.codex/skills/", surfaces: ["skills"] },
    ],
  }),

  def("minimax-code", "MiniMax Code", ["instructions", "skills", "mcp"], {
    instructions: "AGENTS.md",
    skills: ".minimax/skills/",
    plugins: ".minimax-plugin/",
    pathAlternates: {
      skills: [".agents/skills/"],
    },
  }, {
    settings: "~/.minimax/config.yaml",
    mcp: "~/.minimax/mcp.json",
    skills: "~/.minimax/skills/",
    plugins: "~/.minimax/plugins/",
    pathAlternates: {
      settings: ["~/.minimax/", "~/.mavis/"],
    },
  }, {
    relatedLocations: [
      { path: "~/.agents/skills/", surfaces: ["skills"] },
      { path: "~/.claude/skills/", surfaces: ["skills"] },
      { path: "~/.codex/skills/", surfaces: ["skills"] },
    ],
  }),

  // Hermes Agent (Nous Research). Home is ~/.hermes on macOS and Linux, and
  // %LOCALAPPDATA%\hermes on native Windows. MCP lives in config.yaml under
  // mcp_servers (global only). Project skills: .hermes/skills/ and .agents/skills/.
  // https://github.com/NousResearch/hermes-agent
  // https://hermesagent.com/docs/user-guide/configuration
  // https://hermesagent.com/docs/user-guide/features/skills
  // https://hermesagent.com/docs/user-guide/features/mcp
  // https://hermesagent.com/docs/user-guide/features/context-files
  // https://hermesagent.com/docs/reference/environment-variables
  def("hermes-agent", "Hermes Agent", ["instructions", "skills", "mcp"], {
    instructions: "AGENTS.md",
    skills: ".hermes/skills/",
    pathAlternates: {
      instructions: [".hermes.md", "HERMES.md", "AGENTS.override.md"],
      skills: [".agents/skills/"],
    },
  }, {
    settings: "~/.hermes/config.yaml",
    mcp: "~/.hermes/config.yaml",
    skills: "~/.hermes/skills/",
    plugins: "~/.hermes/plugins/",
    pathAlternates: {
      settings: ["~/.hermes/", "~/AppData/Local/hermes/"],
    },
  }, {
    detectionPaths: {
      project: [".hermes/", ".hermes.md", "HERMES.md"],
      global: ["~/.hermes", "~/.hermes/config.yaml", "~/.hermes/skills/", "~/AppData/Local/hermes"],
    },
  }),

  // ── .agents/ convention platforms (skills + instructions) ───────────
  ...([
    ["amp", "Amp", ".agents/skills/", "~/.config/agents/skills/"],
    // Kilo moved its skills from `.kilocode/` to `.kilo/`:
    // https://kilo.ai/docs/customize/skills
    ["kilo", "Kilo Code", ".kilo/skills/", "~/.kilo/skills/"],
    ["augment", "Augment", ".augment/skills/", "~/.augment/skills/"],
    ["firebender", "Firebender", ".agents/skills/", "~/.firebender/skills/"],
    ["junie", "Junie", ".junie/skills/", "~/.junie/skills/"],
    ["zencoder", "Zencoder", ".zencoder/skills/", "~/.zencoder/skills/"],
    ["deepagents", "Deep Agents", ".agents/skills/", "~/.deepagents/agent/skills/"],
    ["qwen-code", "Qwen Code", ".qwen/skills/", "~/.qwen/skills/"],
    ["crush", "Crush", ".crush/skills/", "~/.config/crush/skills/"],
    ["droid", "Droid", ".factory/skills/", "~/.factory/skills/"],
    ["codebuddy", "CodeBuddy", ".codebuddy/skills/", "~/.codebuddy/skills/"],
    ["mux", "Mux", ".mux/skills/", "~/.mux/skills/"],
    ["kode", "Kode", ".kode/skills/", "~/.kode/skills/"],
    ["command-code", "Command Code", ".commandcode/skills/", "~/.commandcode/skills/"],
    ["cortex", "Cortex Code", ".cortex/skills/", "~/.snowflake/cortex/skills/"],
    ["neovate", "Neovate", ".neovate/skills/", "~/.neovate/skills/"],
  ] as const).map(([id, name, projSkills, globalSkills]) => {
    // Droid project and user MCP: https://docs.factory.com/cli/configuration/mcp
    const mcp = AGENTS_CONVENTION_MCP[id];
    const previous = AGENTS_CONVENTION_PREVIOUS_SKILLS[id];
    return def(id, name, mcp ? ["instructions", "skills", "mcp"] : ["instructions", "skills"], {
      instructions: "AGENTS.md",
      skills: projSkills,
      ...(mcp ? { mcp: mcp.project } : {}),
      ...(previous ? { pathAlternates: { skills: [previous.project] } } : {}),
    }, {
      skills: globalSkills,
      ...(mcp ? { settings: mcp.global } : {}),
      ...(previous ? { pathAlternates: { skills: [previous.global] } } : {}),
    });
  }),
];

// ── Registry API ────────────────────────────────────────────────────────

const platformMap = new Map<string, PlatformDefinition>(
  PLATFORMS.map((p) => [p.id, p]),
);

export function getPlatform(id: string): PlatformDefinition | undefined {
  return platformMap.get(id);
}

export function getAllPlatforms(): PlatformDefinition[] {
  return [...PLATFORMS];
}

export function getPlatformIds(): string[] {
  return PLATFORMS.map((p) => p.id);
}

/**
 * Detect which platforms have configuration files in a project directory.
 * Returns platform IDs that have at least one recognizable file present.
 */
export function detectPlatforms(projectRoot: string): string[] {
  // This is a stub: actual detection reads the filesystem.
  // Implemented in the scanner service.
  void projectRoot;
  return [];
}

// ── Resource conflict classes ───────────────────────────────────────────
// Set-like types are keyed by distinct names; losing one side of an
// equal-depth collision is recoverable, so it warns. Singleton types change
// behavior or weaken a security posture when silently dropped, so an
// equal-depth collision is an error.

export type ResourceClass = "set" | "singleton";

export const RESOURCE_CLASSES: Record<MaterialResourceType, ResourceClass> = {
  skill: "set",
  rule: "set",
  agent: "set",
  command: "set",
  hook: "set",
  mcp_server: "set",
  instruction: "singleton",
  model_config: "singleton",
  permission: "singleton",
  env_var: "singleton",
};

export function resourceClass(type: MaterialResourceType): ResourceClass {
  return RESOURCE_CLASSES[type];
}
