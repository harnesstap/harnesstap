# Supported harnesses

HarnessTap registers **45 agent harnesses** today. Each harness declares which **resource types** it can scan, compose in plugins, and materialize on disk, plus default **project** and **global** paths. The registry in `apps/desktop/src/shared/platforms/registry.ts` is the source of truth; `ht harness list` prints the same set at runtime.

For portability caveats (hooks with `${*_PLUGIN_ROOT}`, Claude Code mods, OpenCode server plugins, instruction-only skill emission, and mirror warnings), see [Portability limits](portability-limits.md).

## Resource types

HarnessTap separates **context-side** resources (what the model sees) from **environment-side** resources (how it runs).

### Context-side material resources

These are the atomic resources you scan, curate, attach to plugins, and re-emit during `apply`:

| Type | Description |
| ---- | ----------- |
| **instructions** | Always-on context files (`AGENTS.md`, `CLAUDE.md`, `.windsurfrules`, `.github/copilot-instructions.md`, ...) |
| **skills** | `SKILL.md` trees under harness-native skill directories |
| **rules** | Path-scoped or always-on rules (`.cursor/rules/*.mdc`, `.claude/rules/`, `.kiro/steering/`, ...) |
| **mcp** | MCP server definitions from harness MCP config files |
| **permissions** | Allow/deny patterns (Claude Code and Codex settings) |
| **hooks** | Hook event definitions from settings or `hooks.json` |
| **agents** | Agent manifest files under harness `agents/` directories |
| **commands** | Static command definitions (markdown, TOML, or manifest pointers) |

**Plugin composition** adds two attachment kinds on top of material resources:

| Attachment | Role |
| ---------- | ---- |
| **plugin_pin** | Lazy link to a host marketplace or local plugin (`plugin_pin:name@marketplace`); materializes after `resource sync` or `apply --sync-plugins` |
| **plugin** | Nested plugin reference expanded depth-first at apply time |

### Environment resources

Environments carry **how** values that override matching plugin resources during apply (home → plugin default → deck active):

| Type | Description |
| ---- | ----------- |
| **env_var** | Plain environment variable key/value pairs |
| **model_config** | Default model and provider selection |
| **permission** | Permission allow/deny overrides |
| **secret_ref** | Indirection to secrets (`keychain`, `env`, `file`): never embedded in exports |

Only harnesses whose registry entry includes `env_vars`, `model_config`, and/or `permissions` **and** whose native serializer implements those surfaces receive environment values on disk. Today that means **Claude Code** and **Codex** for the full environment trio.

All harnesses whose serializer **emits MCP config** still receive **MCP `${VAR}` substitution** from the environment cascade at apply time (tokens in MCP `env` / `args`). OAuth sessions managed by the host IDE are outside this path: see [Environments: MCP authentication limitations](cli/concepts/environments.md#mcp-authentication-limitations).

| Harness | MCP scan/emit | Full env emission | MCP `${VAR}` substitution |
| ------- | ------------- | ----------------- | ------------------------ |
| **claude-code** | Yes (project `.mcp.json`; user `~/.claude.json`; local `projects[]` inventory-only) | Yes | Yes |
| **codex** | Yes (`config.toml`) | Yes | Yes |
| **cursor** | Yes (`.cursor/mcp.json`) | No | Yes |
| **copilot-cli**, **github-copilot** | Yes | No | Yes |
| **opencode**, **goose**, **grok-build**, **antigravity**, **amazon-q**, generic | Yes | No | Yes |
| **deepseek-harness** | Yes (`~/.dsh/cordis.patch.yml` home patch) | No | Yes |
| **muse-code** | Yes (`~/.config/muse/settings.json` `mcp_servers`, user-settings only) | No | Yes |
| **minimax-code** | Yes (project `.mcp.json`; user `~/.minimax/mcp.json`) | No | Yes |
| **hermes-agent** | Yes (`~/.hermes/config.yaml` `mcp_servers`, global only) | No | Yes |

## Plugin manifest layouts

`scan` and plugin-source import recognize these on-disk plugin trees (in addition to per-harness project files):

| Manifest path | Harness family | Imported as |
| ------------- | -------------- | ----------- |
| `.claude-plugin/plugin.json` | Claude Code | `claude-plugin` |
| `.claude-plugin/marketplace.json` | Claude Code (marketplace root) | `marketplace` |
| `.cursor-plugin/plugin.json` | Cursor | `cursor-plugin` |
| `.cursor-plugin/marketplace.json` | Cursor (marketplace root) | `marketplace` |
| `.codex-plugin/plugin.json` | Codex | `codex-plugin` |
| `.github/plugin/plugin.json` | GitHub Copilot / Copilot CLI | `copilot-plugin` |
| `plugin.json` / `.goose-plugin/plugin.json` / `.plugin/plugin.json` | Goose (Open Plugins) | `goose-plugin` |

Official Claude plugin cache trees at `~/.claude/plugins/cache/<marketplace>/<plugin>/<version>` are also valid scan/sync roots when they have **no** `plugin.json` (LSP-only plugins such as `gopls-lsp`, whose `lspServers` live in the marketplace catalog). Name and version are taken from the cache path. If that directory is a marketplace checkout, import uses the nested `plugins/<name>` tree. Marketplace `source` / `path` values like `./plugins/gopls-lsp` resolve from the marketplace repo root, not from `.claude-plugin/`.

Scanning a repo with both harness files and a plugin manifest merges both sources automatically. See [Portability limits: dual-mode scan](portability-limits.md#dual-mode-scan-for-plugin-only-repos).

### Plugin install and sync providers

During `apply`, HarnessTap can **install** and **sync** plugins from host install trees for:

| Harness | Provider | Typical install location |
| ------- | -------- | ------------------------ |
| **claude-code** | Claude Code marketplace / `claude plugin` | `~/.claude/plugins/` |
| **cursor** | Copies plugin trees into `~/.cursor/plugins/local/<folder>/` (Reload Window to load). `cursor-public` is a native git marketplace; other marketplaces can still be registered with `agent plugin marketplace add`. Marketplace installs stay in `plugins/cache` and take precedence over a local copy of the same name | `~/.cursor/plugins/` |
| **goose** | `goose plugin install` (git-backed Open Plugins) | `~/.agents/plugins/` |
| **copilot-cli** | Copilot CLI marketplace / `copilot plugin` | `~/.copilot/installed-plugins/` |
| **deepseek-harness** | `dsh plugin --profile web add` | `$DSH_HOME/profiles/web/` |

Claude Code and Copilot CLI **home scan** also import installed marketplace plugins as `plugin_pin` library resources (pins only; use `resource sync` to materialize children). Claude reads `~/.claude/plugins/installed_plugins.json`. Cursor home scan inventories `~/.cursor/plugins/local/` (including HarnessTap copies, which keep `name@marketplace` in `.harnesstap-plugin.json`) plus cache/marketplace trees referenced by Cursor install records: not every cache directory, not HarnessTap host-plugin cache, not `~/.claude/plugins/cache`. Copilot CLI reads `~/.copilot/installed-plugins/<marketplace>/<plugin>/` when `~/.copilot/settings.json` or that install tree is present.

`ht harness sync` (global) copies those install trees onto peer harnesses that have a native plugin root: Claude ←→ Cursor. Claude additionally records `installed_plugins.json` and `enabledPlugins` in `~/.claude/settings.json`. Cursor copies land in `~/.cursor/plugins/local/` as real directories (not symlinks) and are replaced on the next sync. Cursor does not load `~/.claude/plugins/`. Project apply does not write that user-wide folder. Claude **mods** (in-process `hooks.json` + JS/TS) copy only onto platforms with `hostPluginRuntimeModules` (Claude Code); Cursor still receives the portable rest of the pin. Desktop lists Claude plugin/skill trees on the Cursor harness only while Cursor still loads third-party Plugins, Skills, and other configs; when that setting is off, Harnesses does not attribute `~/.claude/` or `~/.agents/` to Cursor. When OpenCode (or another harness that does not load those plugin roots) is in the active set, the same sync also materializes plugin skills into `~/.agents/skills/` and agents/commands into that harness’s native folders. `harnessSync.pluginResources` in `config.jsonc` selects `symlink` (default), `copy`, or `clone` (copy-on-write, falls back to copy).

Other harnesses still benefit from plugin-source **scan** and **resource sync** when you point at an install tree or plugin repo, but do not have an automated install provider yet.

Claude **plugin pins** and marketplace metadata (`plugin show` → `claude` block) apply only when materializing to **claude-code**.

Cursor home scan inventories every newest cache version directory under `~/.cursor/plugins/cache/`, plus `marketplaces/` and `local/`, including when Cursor has that plugin turned off. It does not read `state.vscdb`. HarnessTap host-plugin cache and `~/.claude/plugins/cache` are still not Cursor plugins.

## Serializers

| Tier | Harnesses | Notes |
| ---- | --------- | ----- |
| **Native** | `claude-code`, `codex`, `cursor`, `goose`, `opencode`, `github-copilot`, `copilot-cli`, `gemini-cli`, `grok-build`, `deepseek-harness`, `muse-code`, `minimax-code`, `hermes-agent` | Dedicated scan/serialize logic |
| **Generic** | All other registered harnesses | Path-driven serializer driven by registry `projectPaths` / `globalPaths` |

Filter native harnesses at the CLI:

```bash
ht harness list --supported
ht harness list --format json
```

## Skill emission modes

Most harnesses emit skills to native skill directories. These harnesses declare `skillEmission: instruction-only`: skills merge into instructions or rules instead of a separate skill tree:

| Harness | Emission target |
| ------- | --------------- |
| **github-copilot** | `.github/copilot-instructions.md` |
| **gemini-cli** | Instruction/rules paths per Gemini serializer |
| **windsurf** | `.windsurf/rules/{name}.md` |
| **cline** | `.clinerules/{name}.md` (or merged rules file) |
| **kiro** | `.kiro/steering/{name}.md` |

**Cursor** additionally honors project `cursor_skill_mode` (`agents-skills` default, `agent-requested`, `always-on`). Default apply writes skills under `.agents/skills/` only, not also as `.cursor/rules/*.mdc`. Inspect with `ht harness project status --project . --format json`.

## Agent / subagent bridging

Harnesses with a delegated **subagent** model normalize into a shared canonical shape (`description`, instruction body, `model`, `reasoning_effort`, sandbox/readonly flags) via `rust/serializer-services-rs/src/agent_bridge.rs`:

| Harness | Native format | Apply notes |
| ------- | ------------- | ----------- |
| **codex** | `.codex/agents/*.toml` | `developer_instructions`, `model_reasoning_effort`, `sandbox_mode` |
| **claude-code** | `.claude/agents/*.md` + YAML | Richest metadata; extra Claude-only keys preserved in `metadata.extra` |
| **cursor** | `.cursor/agents/*.md` + YAML | `readonly` / `is_background`; `sandbox_mode: read-only` maps to `readonly: true` |
| **opencode**, **github-copilot**, **copilot-cli**, **grok-build** | `*/agents/*.md` | Markdown with optional frontmatter |
| **generic** harnesses with `agents:` paths | `*.md` | Same as OpenCode/Copilot emission |

Plugin import scans `agents/*.md` and `agents/*.toml` (Codex packs). Cross-harness apply re-emits valid native files per target harness.

## Harness reference

Legend for the **Resources** column: `instr` instructions · `skill` skills · `rule` rules · `mcp` MCP · `perm` permissions · `hook` hooks · `agent` agents · `cmd` commands · `env` env vars · `model` model config.

| ID | Name | Serializer | Resources | Skill emission | Plugin install |
| -- | ---- | ---------- | --------- | -------------- | -------------- |
| `claude-code` | Claude Code | Native | instr, skill, rule, mcp, perm, hook, agent, cmd, env, model | Native skills | Yes |
| `codex` | Codex | Native | instr, skill, rule, mcp, perm, hook, agent, env, model | Native skills |: |
| `cursor` | Cursor | Native | instr, skill, rule, mcp, hook, agent | Native skills | Yes |
| `opencode` | OpenCode | Native | instr, skill, mcp, agent, cmd | Native skills |: |
| `github-copilot` | GitHub Copilot | Native | instr, skill, mcp, agent | Instruction-only |: |
| `copilot-cli` | Copilot CLI | Native | instr, skill, mcp, agent | Native skills |: |
| `gemini-cli` | Gemini CLI | Native | instr, skill, cmd | Instruction-only |: |
| `antigravity` | Antigravity | Generic | instr, skill, rule, mcp, cmd | Native skills |: |
| `amazon-q` | Amazon Q Developer | Generic | instr, rule, mcp |: |: |
| `windsurf` | Windsurf | Generic | instr, skill, rule, mcp | Instruction-only |: |
| `cline` | Cline | Generic | instr, skill, rule, mcp | Instruction-only |: |
| `roo` | Roo Code | Generic | instr, skill, rule, mcp | Native skills |: |
| `continue` | Continue | Generic | instr, skill, mcp | Native skills |: |
| `goose` | Goose | Native | instr, skill, mcp, hook, cmd | Native skills | Yes |
| `trae` | Trae | Generic | instr, skill, rule, mcp | Native skills |: |
| `openhands` | OpenHands | Generic | instr, skill, mcp | Native skills |: |
| `kiro` | Kiro | Generic | instr, skill, rule | Instruction-only |: |
| `warp` | Warp | Generic | instr, skill | Native skills |: |
| `pi` | Pi | Generic | instr, skill | Native skills |: |
| `aider` | Aider | Generic | instr |: |: |
| `zed` | Zed | Generic | instr, skill | Native skills |: |
| `devin` | Devin | Generic | instr, skill | Native skills |: |
| `jules` | Jules | Generic | instr, skill | Native skills |: |
| `cody` | Sourcegraph Cody | Generic | instr, mcp |: |: |
| `grok-build` | Grok Build | Native | instr, skill, mcp, perm, hook, agent, cmd, model | Native skills |: |
| `deepseek-harness` | DeepSeek Harness | Native | instr, skill, mcp, perm, hook, agent, model | Native skills | Yes |
| `muse-code` | Muse Code | Native | instr, skill, mcp, hook | Native skills |: |
| `minimax-code` | MiniMax Code | Native | instr, skill, mcp | Native skills |: |
| `hermes-agent` | Hermes Agent | Native | instr, skill, mcp | Native skills |: |
| `amp` | Amp | Generic | instr, skill | Native skills |: |
| `kilo` | Kilo Code | Generic | instr, skill | Native skills |: |
| `augment` | Augment | Generic | instr, skill | Native skills |: |
| `firebender` | Firebender | Generic | instr, skill | Native skills |: |
| `junie` | Junie | Generic | instr, skill | Native skills |: |
| `zencoder` | Zencoder | Generic | instr, skill | Native skills |: |
| `deepagents` | Deep Agents | Generic | instr, skill | Native skills |: |
| `qwen-code` | Qwen Code | Generic | instr, skill | Native skills |: |
| `crush` | Crush | Generic | instr, skill | Native skills |: |
| `droid` | Droid | Generic | instr, skill | Native skills |: |
| `codebuddy` | CodeBuddy | Generic | instr, skill | Native skills |: |
| `mux` | Mux | Generic | instr, skill | Native skills |: |
| `kode` | Kode | Generic | instr, skill | Native skills |: |
| `command-code` | Command Code | Generic | instr, skill | Native skills |: |
| `cortex` | Cortex Code | Generic | instr, skill | Native skills |: |
| `neovate` | Neovate | Generic | instr, skill | Native skills |: |

## On-disk paths (selected harnesses)

These are the primary **project** paths HarnessTap scans and writes. Global paths follow the same keys under each harness home directory (see `ht harness list --format json`).

| Harness | Instructions | Skills | Rules | MCP | Agents | Commands | Settings |
| ------- | ------------ | ------ | ----- | --- | ------ | -------- | -------- |
| **claude-code** | `CLAUDE.md` | `.claude/skills/` | `.claude/rules/` | `.mcp.json` (project); `~/.claude.json` (user); local `projects[]` inventory-only | `.claude/agents/` | `.claude/commands/` | `.claude/settings.json` |
| **codex** | `AGENTS.md` | `.agents/skills/` |: | `.codex/config.toml` | `.codex/agents/` | `.codex/prompts/` | `.codex/config.toml` |
| **cursor** | `AGENTS.md` (+ legacy `.cursorrules`) | `.agents/skills/` | `.cursor/rules/` | `.cursor/mcp.json` | `.cursor/agents/` |: |: |
| **opencode** | `AGENTS.md` | `.opencode/skills/` (also reads `.agents/skills/`, `.claude/skills/`) |: | `opencode.json` | `.opencode/agents/` (also `.opencode/agent/`) | `.opencode/commands/` (also `.opencode/command/`) |: |
| **github-copilot** | `.github/copilot-instructions.md` | `.agents/skills/` |: | (global `~/.copilot/mcp-config.json`) | `.github/agents/` |: |: |
| **copilot-cli** | `AGENTS.md` | `.agents/skills/` |: | `.copilot/mcp-config.json` | `.github/agents/` |: |: |
| **gemini-cli** | `AGENTS.md` | `.agents/skills/` |: |: |: | `commands/` | `gemini-extension.json` |
| **antigravity** | `AGENTS.md` (+ `GEMINI.md`) | `.agents/skills/` | `.agents/rules/` (with `trigger` frontmatter) | `.agents/mcp_config.json` |: | `.agents/skills/` (written as skills) |: |
| **amazon-q** | `AmazonQ.md` (+ `AGENTS.md`) |: | `.amazonq/rules/` | `.amazonq/mcp.json` |: |: |: |
| **windsurf** | `.windsurfrules` | `.agents/skills/` | `.windsurf/rules/` | (global MCP config) |: |: |: |
| **roo** | `AGENTS.md` | `.roo/skills/` | `.roo/rules/` | `.roo/mcp.json` |: |: |: |
| **goose** | `AGENTS.md`, `.goosehints` | `.agents/skills/` (+ `.goose/skills/`) |: | `.config/goose/config.yaml` (project), `~/.config/goose/config.yaml` (global) |: | `recipes/*.yaml` | `~/.config/goose/config.yaml` |
| **aider** | `CONVENTIONS.md` (+ `AGENTS.md`) |: |: |: |: |: | `.aider.conf.yml` |
| **zed** | `AGENTS.md` (+ `.rules`) | `.agents/skills/` |: |: |: |: |: |
| **devin** | `AGENTS.md` (+ `AGENTS.local.md`) | `.agents/skills/` |: |: |: |: | `.devin/config.json` |
| **grok-build** | `AGENTS.md` (+ `AGENT.md`) | `.grok/skills/` (also reads `.agents/skills/`, `.claude/skills/`) |: | `.grok/config.toml` | `.grok/agents/` | `.agents/commands/` | `.grok/config.toml` |
| **deepseek-harness** | `AGENTS.md` (+ `CLAUDE.md`) | `.dsh/skills/` |: | `~/.dsh/cordis.patch.yml` (global) | `~/.dsh/.agent-presets/` |: | `~/.dsh/settings.yaml` |
| **muse-code** | `AGENTS.md` (also reads `CLAUDE.md`, `.agents/AGENTS.md`, `.claude/CLAUDE.md`) | `.agents/skills/` |: | `~/.config/muse/settings.json` (`mcp_servers`, global only) |: |: | `~/.config/muse/settings.json` |
| **minimax-code** | `AGENTS.md` (also reads `CLAUDE.md`, `.agents/AGENTS.md`) | `.minimax/skills/` (also reads `.agents/skills/`, `.claude/skills/`) |: | project `.mcp.json`; user `~/.minimax/mcp.json` |: |: | `~/.minimax/config.yaml` (not rewritten) |
| **hermes-agent** | `AGENTS.md` (also reads `.hermes.md`, `HERMES.md`, `AGENTS.override.md`, `CLAUDE.md`) | `.hermes/skills/` (also reads `.agents/skills/`) |: | `~/.hermes/config.yaml` (`mcp_servers`, global only) |: |: | `~/.hermes/config.yaml` |
| **cody** | `AGENTS.md` |: |: | (global `~/.config/sourcegraph/cody.json`) |: |: | `cody.json` |

Claude Code **user** MCP lives in `~/.claude.json` (`mcpServers` at the top level). Global apply merge-overlays that key and leaves OAuth session and `projects` (local-scope MCP, trust) untouched. **Project** MCP remains `.mcp.json`. **Local** MCP (`projects[<absPath>].mcpServers`) is scanned for inventory with source `~/.claude.json#local:<absPath>` and is never applied. See [Portability limits: Claude Code MCP scopes](portability-limits.md#claude-code-mcp-scopes).

Cursor global user skills live under `~/.cursor/skills/`. Cursor also maintains app-managed built-ins under `~/.cursor/skills-cursor/`: HarnessTap inventories those on `profile status` / apply-preview (`host_managed.cursor`) and on Desktop **Harnesses** (app-managed panel) but never imports, applies, discards, or removes them from disk. Cursor plugin installs live under `~/.cursor/plugins/` and are listed only when Cursor's own install records say they are installed. When third-party Plugins/Skills/configs are enabled, Desktop Harnesses also lists related trees Cursor can read: Claude `~/.claude/plugins/` and `~/.claude/skills/`, plus the shared `~/.agents/skills/` hub. When that setting is off, those foreign trees are omitted from the Cursor harness.

Copilot CLI home state lives under `~/.copilot/`. Detection uses `~/.copilot/settings.json` and `~/.copilot/installed-plugins/` in addition to `~/.copilot/skills/` and `~/.copilot/mcp-config.json`. Installed plugins are imported as pins from `~/.copilot/installed-plugins/<marketplace>/<plugin>/`.

Generic harnesses in the skills-only tier use harness-specific skill roots such as `.kilocode/skills/`, `.crush/skills/`, or `.factory/skills/` with `AGENTS.md` instructions: see the registry for the full list.

Cursor plugin directories under `~/.cursor/plugins/cache`, `marketplaces/`, and `local/` count as installed, including when Cursor has the plugin turned off. `plugin-*` MCP folders count as installed too. A folder is matched to the plugin named in its manifest or under `~/.cursor/plugins/cache/<marketplace>/<plugin>/<version>`, and that plugin is not listed a second time. Status does not read `state.vscdb` or the Cursor logs folder. A HarnessTap database write that changes a profile is included in the next status. Adding a library resource that no profile uses does not refresh status. Whether Cursor loads other harness trees is read from `settings.json` only, and defaults to on.

Kilo Code skills go to `.kilo/skills/` and `~/.kilo/skills/`, Kilo's current skill folders. `.kilocode/skills/` and `~/.kilocode/skills/`, mentioned above, are its earlier locations: HarnessTap still scans them, and a skill already applied there stays in place instead of being copied.

### Goose context engineering

HarnessTap maps [Goose context engineering](https://goose-docs.ai/docs/guides/context-engineering/) surfaces as follows:

| Goose feature | HarnessTap support |
| ------------- | ------------------- |
| **goosehints** (`.goosehints`, nested, global `~/.config/goose/.goosehints`) | Scanned and emitted as `instruction` resources |
| **Agent skills** (`.agents/skills/`, legacy `.goose/skills/`) | Native `skill` resources |
| **Open Plugins** (`plugin.json`, `.goose-plugin/`, `.agents/plugins/`) | Plugin-source import + `goose plugin install` sync |
| **Hooks** (plugin `hooks/hooks.json`) | `hook` resources; apply emits `.agents/plugins/harnesstap-plugin/` |
| **MCP extensions** (`config.yaml` `extensions:`) | `mcp_server` resources via native serializer |
| **Recipes** (`recipes/*.yaml`) | `command` resources |
| **Subagents, plan mode, prompt templates, MOIM, memory extension** | Runtime-only: not plugin resources (see [portability limits](portability-limits.md)) |

### Antigravity notes

Antigravity IDE, Antigravity CLI (`agy`), and AGY share the same workspace layout under `.agents/`. Antigravity no longer reads workflows, so HarnessTap writes **commands** as skills (`.agents/skills/<name>/SKILL.md`, global `~/.gemini/skills/`); a skill with the same name wins. Existing `.agents/workflows/` and `~/.gemini/config/global_workflows/` files are still scanned as commands. On apply, workflow files HarnessTap wrote are backed up and removed, and files it did not write are kept with a warning (Antigravity's `/migrate-workflows` converts them). Rules in `.agents/rules/` carry the required `trigger` frontmatter: `glob` with `globs` when the rule has globs, `always_on` for always-apply rules, `model_decision` for rules with a description, and `manual` otherwise. Global config lives under `~/.gemini/` (`GEMINI.md`, `config/mcp_config.json`, `skills/`). This is distinct from the thinner `gemini-cli` entry.

Roo rules are plain files in `.roo/rules/`, one per rule. HarnessTap no longer writes rules into `.roomodes`. On apply, a `.roomodes` HarnessTap wrote is backed up and removed. In a `.roomodes` you also edited, only the `## <rule>` sections that still match what HarnessTap wrote are removed; everything else, including text you added under one of those sections, is kept with a warning.

### Windsurf (Devin Local) and Devin notes

Windsurf is now Devin Desktop, and its Devin Local agent uses the Devin CLI layout. For both `windsurf` and `devin` (this replaces their rows in the table above):

| Surface | Project | Global |
|---|---|---|
| Rules | `.devin/rules/<name>.md` with `trigger` frontmatter (`always_on`, `manual`, `model_decision`, `glob`) | `~/.devin/rules/` |
| Skills | `.agents/skills/<name>/SKILL.md` | `~/.agents/skills/` |
| MCP | `.devin/mcp_config.json` (`mcpServers`) | `~/.config/devin/mcp_config.json` |

Windsurf instructions stay in `.windsurfrules`, which Devin Local still imports, and Windsurf skills are written as skill folders instead of rules. MCP files are shared with Devin: HarnessTap merges only the servers it manages and keeps every other key. Entries use `command`, `args`, and `env`, or `url` and `headers`; SSE servers add `transport: "sse"`, and `disabled_tools` becomes `disabledTools`. Scans also read `.windsurf/rules/`, `.devin/skills/`, `~/.config/devin/skills/`, `~/.codeium/windsurf/skills/`, `~/.codeium/windsurf/mcp_config.json`, and servers still listed in Devin `config.json`; servers from those older MCP files are written to the current one on the next apply. Files earlier applies wrote to `.windsurf/rules/` are removed only when unchanged, with a backup.

### OpenCode notes

OpenCode discovers skills from its native trees plus Claude- and Agents-compatible directories. HarnessTap inventories those compatibility paths and scans them, but apply still writes only the native OpenCode locations.

| OpenCode surface | HarnessTap support |
| ---------------- | ------------------ |
| **AGENTS.md** | `instruction` resources |
| **Skills** (`.opencode/skills/`, also `.agents/skills/`, `.claude/skills/`; global `~/.config/opencode/skills/`, `~/.agents/skills/`, `~/.claude/skills/`) | Native `skill` resources; apply writes `.opencode/skills/` / `~/.config/opencode/skills/` only |
| **Agents** (`.opencode/agents/`, `.opencode/agent/`; global `~/.config/opencode/agents/`, `~/.config/opencode/agent/`) | `agent` resources |
| **Commands** (`.opencode/commands/`, `.opencode/command/`; global `~/.config/opencode/commands/`, `~/.config/opencode/command/`) | `command` resources |
| **Shared home instructions** (`~/.agents/AGENTS.md`) | `instruction` resources (home scan) |
| **MCP** (`opencode.json`) | `mcp_server` resources |
| **Server plugins** (`.opencode/plugins/*.js`) | Not mirrored: see [Portability limits](portability-limits.md) |

### Grok Build notes

Grok Build’s native layout under `.grok/` maps as follows:

| Grok surface | HarnessTap support |
| ------------ | ------------------- |
| **AGENTS.md** (`AGENT.md`, `Agents.md`) | `instruction` resources |
| **Skills** (`.grok/skills/`, `~/.grok/skills/`, also `.agents/skills/`, `.claude/skills/`, `~/.agents/skills/`, `~/.claude/skills/`) | Native `skill` resources; apply writes `.grok/skills/` / `~/.grok/skills/` only |
| **Agents** (`.grok/agents/*.md`) | `agent` resources |
| **Hooks** (`.grok/hooks/*.json`) | `hook` resources; apply emits `.grok/hooks/harnesstap.json` |
| **MCP** (`[mcp_servers]` in `.grok/config.toml`) | `mcp_server` resources |
| **Permissions** (`[permission]` allow/deny/ask or `rules`) | `permission` resources |
| **Commands** (`.agents/commands/`, `~/.agents/commands/`) | `command` resources (skills also appear as slash commands at runtime) |
| **Default model** (`[models] default` in `~/.grok/config.toml`) | `model_config` on **global** apply only: project `.grok/config.toml` cannot carry `[models]` |
| **Personas / roles / plugins / sandbox.toml** | Runtime/config-only: not plugin resources today |

### DeepSeek Harness notes

DeepSeek Harness is a developer preview; the Cordis patch schema can change. Home files live under `$DSH_HOME` if set, otherwise `~/.dsh`. Detection uses distinctive `.dsh/skills/` or `.dsh/hooks/`: not `AGENTS.md` alone.

| DeepSeek surface | HarnessTap support |
| ---------------- | ------------------- |
| **AGENTS.md** (`CLAUDE.md`) | `instruction` resources |
| **Skills** (`.dsh/skills/`) | Native `skill` resources |
| **MCP** (`$DSH_HOME/cordis.patch.yml` home patch) | Live MCP is global only: not project |
| **Hooks** (`$DSH_HOME/cordis.patch.yml` `configPath`) | Live hooks are `$DSH_HOME/hooks/harnesstap.json` (Claude command subset via `@deepseek-ai/dsh-hooks-claude-code`); project `.dsh/hooks/` is scanned and written but not wired into Cordis |
| **Agent presets** (`$DSH_HOME/.agent-presets/`) | Persona-only user presets: not a copy of shipped `standard` |
| **Permissions** | Named presets `workspace-write` and `danger-full-access` only |
| **Plugin install** | `dsh plugin --profile web add` (`$DSH_HOME/profiles/web/`): web profile only |

### Muse Code notes

Muse Code (Meta) user settings live at `~/.config/muse/settings.json`. The file **must** include `"schema_version": 1` whenever it exists. HarnessTap merges `mcp_servers` and user `hooks` into that file and leaves model defaults, TUI, `runtime_capabilities`, telemetry, and `managed_hooks_path` alone. MCP is user-settings only: there is no documented project MCP path.

Detection uses distinctive `.muse/hooks.json` and/or `~/.config/muse/` (`settings.json` or the config directory). Shared `AGENTS.md` / `.agents/skills/` alone do not count as Muse. `muse init` only writes `AGENTS.md`; a Muse-only machine is still detected from the home config directory.

| Muse surface | HarnessTap support |
| ------------ | ------------------- |
| **AGENTS.md** (load walk: `AGENTS.md`, `CLAUDE.md`, `.agents/AGENTS.md`, `.claude/CLAUDE.md`) | `instruction` resources; apply emits `AGENTS.md` |
| **Skills** (`<repo>/.agents/skills/`, also discovers `.claude/skills` and `.codex/skills`) | Native `skill` resources; apply writes `.agents/skills/` only (no double-emit to Claude/Codex trees) |
| **Project hooks** (`<project>/.muse/hooks.json`) | `hook` resources |
| **User hooks** (`hooks` in `~/.config/muse/settings.json`) | Merged into user settings |
| **MCP** (`mcp_servers` in user settings; `stdio` / `streamable_http`) | `mcp_server` resources on **global** apply only |
| **Memory** (`.agents/memory/`) | Skipped: not emitted day one |
| **Workflows / observer agents** | Runtime-only: out of scope |

### MiniMax Code notes

MiniMax Code (`mcode`, npm `@minimax-ai/code`) stores user data under `~/.minimax` (profile: `~/.minimax-<name>`; override `MINIMAX_DATA_DIR` / `MAVIS_DATA_DIR`). The installer directory `~/.minimax-code` is not user data and is not used for detection. Runtime settings live in `config.yaml`; HarnessTap does not rewrite that file. MCP lives in `mcp.json` (`mcpServers`).

Detection uses distinctive `.minimax/skills/`, `.minimax-plugin/`, and/or `~/.minimax/` (or legacy `~/.mavis/`). Shared `AGENTS.md` / `.agents/skills/` alone do not count as MiniMax. `mcode init .` only writes `AGENTS.md`; a MiniMax-only machine is still detected from the home data directory.

| MiniMax surface | HarnessTap support |
| --------------- | ------------------- |
| **AGENTS.md** (also reads `CLAUDE.md`, `.agents/AGENTS.md`) | `instruction` resources; apply emits `AGENTS.md` |
| **Skills** (`.minimax/skills/`; also discovers `.agents/skills` and `.claude/skills`) | Native `skill` resources; apply writes `.minimax/skills/` only |
| **Project MCP** (workspace `.mcp.json`) | `mcp_server` resources; merge-safe `mcpServers` |
| **User MCP** (`~/.minimax/mcp.json`, also reads `~/.minimax/mcp/mcp.json`) | Merged into `mcp.json` on **global** apply |
| **Plugins** (`mcode plugin` / `/plugins`; local dir `~/.minimax/plugins/`) | Detection via `.minimax-plugin/` and the home plugins path; no install provider yet |
| **config.yaml** (model, providers, credentials) | Left alone |
| **Install dir** (`~/.minimax-code`) | Ignored |

### Hermes Agent notes

Hermes Agent (Nous Research) keeps user data in `$HERMES_HOME` when set, otherwise `~/.hermes` on macOS and Linux and `%LOCALAPPDATA%\hermes` on native Windows. MCP servers live in `config.yaml` under `mcp_servers`. There is no documented project MCP file. HarnessTap merges `mcp_servers` key by key and leaves every other `config.yaml` key alone.

Detection uses distinctive `.hermes/`, `.hermes.md`, `HERMES.md`, `~/.hermes/`, and the Windows data directory. Shared `AGENTS.md` / `.agents/skills/` alone do not count as Hermes.

| Hermes surface | HarnessTap support |
| -------------- | ------------------- |
| **Project context** (`.hermes.md`, `HERMES.md`, `AGENTS.override.md`, `AGENTS.md`, `CLAUDE.md`) | `instruction` resources; apply emits `AGENTS.md` |
| **Skills** (`~/.hermes/skills/`, project `.hermes/skills/` and `.agents/skills/`; nested category folders with `SKILL.md`) | Native `skill` resources; apply writes `.hermes/skills/` / `~/.hermes/skills/` |
| **MCP** (`mcp_servers` in `config.yaml`; `command`/`args`/`env` or `url`/`headers`) | `mcp_server` resources on **global** apply only |
| **SOUL.md**, memory, hooks, plugins, cron | Left alone |
| **`.cursorrules` / `.cursor/rules`** | Compatibility reads in Hermes; not modeled as Hermes rules |

### MCP, rules, and hooks for Gemini CLI, Kiro, Zed, Droid, and GitHub Copilot

| Harness | MCP file (project / global) | Key | Other |
|---|---|---|---|
| **gemini-cli** | `.gemini/settings.json` / `~/.gemini/settings.json` | `mcpServers` | Tool filters become `includeTools` and `excludeTools` |
| **kiro** | `.kiro/settings/mcp.json` / `~/.kiro/settings/mcp.json` | `mcpServers` | Skills in `.kiro/skills/` (`.agents/skills/` is still scanned); hooks as one file each in `.kiro/hooks/` |
| **zed** | `.zed/settings.json` / `~/.config/zed/settings.json` | `context_servers` | Zed runs project servers only in a trusted worktree |
| **droid** | `.factory/mcp.json` / `~/.factory/mcp.json` | `mcpServers` | Entries carry `type` (`stdio` or `http`) |
| **github-copilot** | (unchanged) | | Rules become `.github/instructions/<name>.instructions.md` with `applyTo` globs |

These files are shared with the harness. HarnessTap merges only the servers it manages, keeps every other key, and on removal takes out only its own entries. MCP servers can set `enabled_tools` (allow list) and `disabled_tools` (deny list); Codex writes both, Gemini CLI writes `includeTools` and `excludeTools`, Kiro and Droid write `disabledTools`, and Copilot uses `enabled_tools` as its `tools` list.

Kiro hooks: `Stop`, `SessionStart`, `SessionEnd`, and `PreToolUse` or `PostToolUse` hooks that match every tool are written. Hooks for other events, or tool hooks with a specific matcher, are not written for Kiro, because Kiro tool IDs differ from other harnesses' tool names.

GitHub Copilot and Copilot CLI read workspace MCP servers from `.mcp.json` at the project root, so HarnessTap writes project MCP servers for both there (this replaces the `.copilot/mcp-config.json` and "unchanged" entries in the tables above). Each entry carries `type` (`stdio`, `http`, or `sse`); `tools` is written only for an `enabled_tools` allow list, because Copilot enables every tool when it is missing. `.mcp.json` is shared with Claude Code: HarnessTap merges only its own servers and keeps the rest. Scans also read `.github/mcp.json` and the project `.copilot/mcp-config.json` that earlier applies wrote; the next apply moves those servers into `.mcp.json` and removes the old file only when it is unchanged, with a backup. The user file `~/.copilot/mcp-config.json` is unchanged.

## Related commands

```bash
ht harness list                          # all registered harnesses
ht harness list --supported              # native serializers only
ht harness status                        # global main + alias selection
ht harness project status --project .    # per-project harness prefs + cursor_skill_mode
ht scan . --dry-run              # detect harnesses and resources in a repo
ht environment list                      # named environments (env vars, models, permissions)
```

## See also

- [Portability limits](portability-limits.md): fidelity matrix and workarounds
- [CLI command reference](cli/command-reference.md): full command surface
