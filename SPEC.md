# HarnessTap CLI specification

This document is the authoritative specification for `harnesstap` / `ht`.

## Product summary

`harnesstap` is an Agent harness configuration toolkit for Claude Code, Codex, Cursor, and other coding CLIs. It collects agent configuration into canonical local **resources**, composes **what** into versioned **plugins** (with optional default **environments**) in a single local **workspace**, and syncs the resolved setup into project directories across supported agent harnesses. Teams publish plugins to HarnessTap Cloud **catalogs** under an **organization** for multiplayer discovery, install, and governance.

An **agent harness** is the complete infrastructure that wraps around an LLM and makes it a functional agent. In practice, that includes skills, MCP servers, hooks, plugins, rules, agent manifests, commands, and harness-specific configuration files.

The product currently supports these main workflows:

- Initialize local state, discover supported home-directory defaults, and choose global harness preferences.
- Scan an existing repository (or plugin source) and import agent configuration into a local database.
- Add skills from a remote or local skill package (`add`), optionally attaching them to a new or existing plugin.
- Group imported resources into versioned **local plugins** (`name` + semver); edit the working head, **cut** immutable versions, and open definitions in `$EDITOR`.
- Diff, doctor, export, import, publish, search, install, or derive plugins from a scan or skill package (`plugin create --from`).
- Compose plugins by attaching context-side material resources, **`plugin_pin`** references (host marketplace/local plugins), and nested **`plugin`** references through one attachment model.
- Register plugin **marketplaces**, search catalogs, and attach pins with `marketplace` / `plugin`.
- Apply one or more plugins, a local bundle file, or a plugin export URL to a project.
- Declare repo **project profiles** in `apm.yml` and switch with `ht use`.
- Sync plugin composition resources from marketplace or local install roots via `resource sync`.
- Union on-disk resources across the registered harness set with `harness sync` (Desktop **Sync harnesses**), including Cursor/Claude host plugin trees plus portable `.agents` materialization for OpenCode and similar harnesses. Same-identity conflicts use **last-write** (newest on-disk copy; later registered harness on ties).
- Rematerialize one harness from another on-disk tree with `mirror`, inspect drift from the latest snapshot, and revert a tracked project to an earlier snapshot.
- Export or import a machine-transfer archive of local plugins, harness preferences, and config (`migrate`).
- Authenticate with HarnessTap Cloud (`auth`); search, install, and publish plugins into org **catalogs**.
- Create **environments** (blank, from a project, or from configured plugin requirements); edit values; bind default environments to plugins; switch home or session-local active environment; cascade on `apply` / `profile use`.
- Manage **profiles** (plugins tagged `profile`) for global machine presets; switch with `profile use` / `profile switch`; stash untracked home resources with `profile stash`.
- Authenticate HarnessTap Cloud with named **accounts** (`cloud-accounts.json`, `--account` on catalog commands).
- Authenticate GitHub with a GitHub App device-flow session (`github-session.json`) so private marketplace git reads work without `gh`.
- Optional **desktop** control plane (`apps/desktop`) talks to a local `ht-agent` sidecar (`agent serve` / `ui --serve` for engineering debug). If the agent cannot start, the connect splash names the cause (newer data, port in use, or an unwritable data folder) and offers Open logs. Web mode uses `Can't reach the HarnessTap agent` instead of a raw fetch error.


## Core concepts

```mermaid
flowchart TB
  subgraph Cloud["HarnessTap Cloud (multiplayer)"]
    Org[organization]
    Cat[catalog]
    PubL[published plugin versions]
    PubP["published plugins tagged profile"]
    Org --> Cat --> PubL
    PubL --> PubP
  end

  subgraph Workspace["local workspace (~/.harnesstap)"]
    LL[local plugin]
    Res[context-side resources]
    PL["profile plugins (tag profile)"]
    AP[active-profile.json]
    LL --> Res
    PL --> AP
  end

  subgraph Project["project (apm.yml)"]
    PC[named profiles + envs]
  end

  PubL -->|plugin pull| Workspace
  Workspace --> Cascade["home env ◂ plugin default env"]
  AP -->|profile use| Global["global harness files ~/.claude …"]
  PC -->|ht use| Global
  Cascade --> Out[Harness outputs in the project]
```

The CLI uses a small set of concepts consistently across commands.

- `resource`: a single canonical item on the **context-side** (what the model sees) or **environment-side** (how it runs).
   - Context-side material types: instruction, skill, rule, MCP server, hook, agent, command.
   - Environment-side types: env var, model config, permission, secret references.
- `plugin`: a versioned **context package** — material resources plus optional **`plugin_pin`** and **`plugin`** composition refs, optional Claude host-plugin config, a `needs` contract satisfied by environment resources, and an optional default **environment**. Plugins are what `apply` targets. See [Plugin identity & scope](#plugin-identity--scope).
- `host plugin`: an installable bundle in the host harness world (Claude/Cursor/Codex marketplace plugin): manifest + tree. Not a HarnessTap storage row; materialized as namespaced resources after `resource sync` on a **plugin pin**.
- `plugin_pin`: a plugin dependency on a host plugin (`plugin_pin:ref@marketplace`), with version constraint and sync metadata. Stored as `type=plugin_pin` in SQLite.
- `environment`: a named, swappable bundle of environment-side resources. Non-secret values can travel in migrate archives and plugin exports; secrets are referenced, not embedded.
- `organization`: a Cloud tenant boundary (members, roles, billing). Required to publish plugins for multiplayer use.
- `catalog`: a named collection of plugins within an organization — the browse, search, and install scope in Cloud and the CLI. Required alongside an organization when publishing; omitted for purely local plugins.
- `profile`: a plugin whose `tags` include the reserved string `profile`; switchable global preset. `profile use` merges the profile stack (including transitive `plugin` refs) and applies to machine home harness paths. Stored as a normal plugin row — not a separate entity type.
- `workspace`: the single implicit local library in `~/.harnesstap/harnesstap.db` — all plugins, resources, and environments. Share offline with `migrate export` / `import` (`--workspace`, `--plugin`, or `--resource`).
- `account`: a named HarnessTap Cloud login identity in `~/.harnesstap/cloud-accounts.json` (access tokens, refresh tokens, active org). Use `--account <name>` on catalog commands; distinct from a profile plugin.
- `project config`: optional `{project}/apm.yml` declaring named profiles (local / catalog / inline), environments, and plugin composition for `ht use` / `ht install` / `ht apply`. HarnessTap-only fields are first-class top-level keys (`default_profile`, `environments`, `profiles`, `plugins`). `environments` is a mapping: `default` names the active environment; other keys are named environments with `values` and optional `secret_refs`.
- `agent harness`: a supported target environment such as Claude Code, Codex, Cursor, or another tool-specific agent wrapper.
- Codync is a bot app, not a harness. HarnessTap detects skills in `$CODYNC_HOME/skills/<id>/SKILL.md`, or `~/.codync/skills/<id>/SKILL.md` when `CODYNC_HOME` is unset, and lists them in the Desktop Library labelled Codync. Import copies a skill into the library and can attach it to a profile. HarnessTap never writes Codync's folder, never registers Codync as a harness, and never treats it as a sync or apply target. A missing folder is empty. A `SKILL.md` that does not parse is skipped.
- `registered harnesses`: the ordered set of harnesses HarnessTap keeps in sync. Every registered harness is equal: apply writes the profile into each, and `harness sync` unions their on-disk resources. Order is display/tie-break only, not a privileged “main”.
- `display default`: optional first registered slug for UI/CLI listing. Not a source of truth for apply or conflict resolution.
- `project`: a git-backed directory tracked by HarnessTap, keyed by normalized `origin` when available.
- `snapshot`: a saved copy of files generated during plugin application or mirror.

### Plugin identity & scope

Every plugin has a **name** and **version** (semver). Identity is either **local** or **published**.

| Scope | Identity | Collision key | Cloud required? |
| --- | --- | --- | --- |
| **Local** | `name@version` | Unique in the local SQLite database | No — default for solo work |
| **Published** | `org/catalog/name@version` | Unique per org + catalog + name + version | Yes — required for `plugin publish` and catalog browse |

**Selector grammar (target):**

```
layer_selector ::= [ org "/" catalog "/" ] name [ "@" version ]
```

Examples:

- `backend-oncall` — local plugin; highest matching version when omitted.
- `backend-oncall@1.2.0` — local plugin; exact version.
- `acme/platform-personas/frontend-engineer@2.1.0` — published plugin in org `acme`, catalog `platform-personas`.

**Publishing rules:**

1. Local plugins may be created, composed, exported, and applied with **no** organization or catalog.
2. `plugin publish` requires an active Cloud account and at least one **registered** publish catalog (`plugin catalog register`). By default it fans out to all registered catalogs; per-plugin allow lists are configured with `plugin catalog` / `plugin catalog bindings`.
3. `plugin list --search --remote` and `plugin pull` resolve against the CLI [catalog scope](#harnesstap-cloud) (default public org + connected catalogs + authenticated private plugins).

Published plugins address as `org/catalog/name[@version]` on Cloud `/api/plugins` and the catalog package download routes.

### Audience

- **Primary (phase 1):** a solo developer or small team who already uses two or more coding agents and wants one canonical configuration materialized across repos and harnesses.
- **Enterprise (phase 2):** a platform or DX team that publishes governed baselines to an organization catalog. Delivered via HarnessTap Cloud.

### Naming map (homonyms)

Use this table to disambiguate overlapping words.

| Term | Meaning | CLI / storage |
| --- | --- | --- |
| **Plugin** | Versioned context package (material resources + deps + optional default environment) | `ht plugin …`, `apply <plugin>` · `plugins` + `plugin_resources` |
| **Host plugin** | Claude/Cursor/Codex/Copilot installable bundle (manifest + tree) | Host commands (`claude plugin install`, `copilot plugin install`, …) — not a HarnessTap row |
| **`plugin_pin`** | Dependency on a host plugin attached to a plugin | `plugin edit --add plugin_pin:ref@mp`, `resource sync plugin_pin:…` · `resources.type=plugin_pin` |
| **`plugin` ref** | Dependency on another HarnessTap plugin (catalog/local) | `plugin edit --add plugin:name@^1.0` · `resources.type=plugin` |
| **Profile** | Plugin tagged `profile`; global switch preset | `ht profile use <name>` · `plugins.tags` includes `profile` |
| **Workspace** | Single local SQLite library; offline share via `migrate` | `~/.harnesstap/harnesstap.db` |
| **Catalog** | Org-scoped published plugin collection (multiplayer) | `plugin list --search --remote`, `plugin pull` · Cloud APIs |
| **Account** | Cloud auth identity (tokens, org context) | `auth login`, `--account` · `cloud-accounts.json` |
| **GitHub session** | GitHub App user-to-server token for private repo reads | `github login` · `github-session.json` |
| **Project config** | Repo-declared profiles, environments, and plugin graph for `ht use` / `ht install` / `ht apply` | `apm.yml` · `config show|init`, `use`, `install`, `apply` |
| **Context-side** | What the model sees: instructions, skills, rules, MCP, hooks, agents, commands, and composition refs | Plugin material attachments |
| **Environment-side** | Runtime how: env vars, models, permissions, secret refs | Environment values; satisfies `needs[]` |
| **Dependency** | A required plugin from marketplace, path, git, or catalog | `plugin` / `plugin_pin` resources — not the material rows inside a plugin |
| **Marketplace** | Third-party source of host plugins (Claude marketplace, Cursor packs, etc.) | `marketplace` commands; `plugin_pin` provenance |
| **Mod** | Claude Code in-process plugin handlers (`hooks.json` loading JS/TS) inside a **host plugin** tree | Not a library type. Pin emit gated by registry `hostPluginRuntimeModules` |

| Term | Use for | Do not use for |
| --- | --- | --- |
| **plugin** | HarnessTap versioned package of resources + deps; catalog publish unit | Global preset alone (that's a **profile**) |
| **dependency** | A required plugin from marketplace, path, git, or catalog | The resources inside a plugin |
| **profile** | Tagged plugin (`tags` includes `profile`); global switch UX | Cloud login identity (that's an **account**) |
| **workspace** | Single local SQLite library (`~/.harnesstap`); offline share via `migrate` | Org-published multiplayer baseline (that's **catalog**) |
| **catalog** | Org-scoped published plugins; browse/search/pull | Personal plugin collection (that's the **workspace**) |
| **account** | HarnessTap Cloud auth identity (`cloud-accounts.json`, `--account`) | Profile plugin or `active-profile.json` pointer |
| **context-side** | The *what* axis (skills, rules, …) | Runtime secrets/env (that's **environment-side**) |

`layer` is a hidden CLI alias of `plugin` for one release. Do not use `layer` in new docs or APIs.

**Package.json analogy:** a **plugin** is the package; **context-side resources** are source files; **`plugin_pin`** / **`plugin` ref** are dependencies; **`environment`** is runtime config (.env).

Plugin freshness uses `plugin check` / `plugin update` against marketplace, git, and catalog origins. `resource sync` still refreshes install trees; `plugin doctor` and `apply` plugin-version flags cover composition diagnostics.

### Resource classification

| Context-side (*what*) | Environment-side (*how*) | Composition |
| --- | --- | --- |
| `instruction`, `skill`, `rule`, `mcp_server`, `hook`, `agent`, `command` | `env_var`, `model_config`, `permission` | `plugin_pin`, `plugin` |

An `mcp_server` **definition** lives on the plugin; tokens and URLs are contract keys (`needs`) filled by an environment.

`plugin` composition resources are hidden from default `resource list`; `plugin_pin` resources are listed.

### Environment values

An **environment** is a named bundle of **environment values** — the runtime *how* configuration that plugins may depend on:

| Kind | Storage |
| --- | --- |
| `env_var` | Non-secret key/value pairs |
| `model_config` | Model and provider selection |
| `permission` | Allow/deny/ask patterns |
| Secret reference | `environment_secret_refs` (`keychain`, `env`, `file`) — never the secret value |

Plugins declare requirements via `needs[]`; MCP server definitions declare env keys in `mcp_server.env`. Environments satisfy those requirements.

**Toolkit configuration** (`harness_preferences`, `project_harnesses`, `~/.harnesstap/config.jsonc`) controls HarnessTap behavior and harness selection. It is not an environment.

See [Environment from project](#environment-from-project) for creating or updating environments from project state.

### Resource identity and selectors

Resources are uniquely keyed by `(type, name, namespace)` where `namespace=''` means unnamespaced.

Selector grammar:

```
selector ::= [ type ":" ] name [ "@" namespace ]
```

Examples: `brainstorming`, `skill:brainstorming@cursor-team-kit`, `plugin_pin:posthog@cursor-team-kit`, `plugin:backend-oncall`, `01J…` (ULID id).

- **Display** commands (`resource show`, `resource delete`): bare names prefer the unnamespaced row when present; otherwise list ambiguous matches.
- **Compose** commands (`plugin edit`, merge, apply): require `@namespace` (or a ULID) when more than one namespace exists for the same `type:name`.

Imported bodies are content-addressed under `~/.harnesstap/blobs/sha256/…` with `content_hash` stored on the row.

### Unified composition model

A plugin is an ordered list of attachments:

| Attachment | `resource list` | Attach example | Refresh |
| --- | --- | --- | --- |
| Material (`skill`, …) | yes | `plugin edit L --add skill:foo@ns` | via `resource sync` when `origin_kind=marketplace_link` |
| `plugin_pin` | yes | `plugin edit L --add plugin_pin:posthog@cursor-team-kit` | `resource sync plugin_pin:posthog@cursor-team-kit` |
| `plugin` | no | `plugin edit L --add plugin:backend-oncall@^1.0` | resolves to another local or published plugin version |

Nested `plugin` refs expand depth-first with cycle detection at apply time. Equal-depth singleton conflicts (`instruction`, and other singleton types) fail closed unless fingerprints match: identical content collapses to one winner; distinct copies become one recovery action each, labeled by source path and a short content hash (not only `plugin@version`). When one plugin contributes multiple copies, `overrides.resources` may store a resource id. Desktop shows a truncated preview of each copy before **Use this**.

**Lazy plugin pin attach:** `plugin edit --add plugin_pin:…` links only. Sync is explicit via `resource sync`, `plugin edit --sync`, or `apply --sync-plugins`. A missing or mismatched pin names `ht resource sync plugin_pin:<ref>`.

**Plugin pin metadata** (harness-agnostic):

```ts
interface PluginPinMetadata {
  source_kind: "marketplace" | "local" | "git";
  marketplace_name?: string;
  version_constraint?: string;   // absent = floating latest
  resolved_version?: string;     // set by last successful sync
  sync_status?: "synced" | "stale" | "pinned" | "never_synced";
  portable?: "reference" | "embed";
  manifests?: { claude?: Record<string, unknown>; cursor?: Record<string, unknown> };
}
```

### Environment cascade

Composition resolves by ordered override (last wins):

```
home environment  ◂  plugin default environment
```

On `apply`, HarnessTap merges environment fragments into plugin serialization so env vars and model config override matching `type:name` resources. Home environments may be stored under `~/.harnesstap/environments/<name>.json` (JSONC).

Switching the home active environment re-materializes how-values without reloading plugin content — for example, moving from staging to prod while keeping the same plugin stack.

### Offline workspace sharing

Share the full local workspace between machines with `migrate export` / `migrate import`. Archives include plugin bundles, named environments (secret refs only), harness preferences, config, and `active-profile.json` when present. For surgical sharing, use `migrate export --plugin` or `migrate export --resource`. For multiplayer distribution, use `plugin publish` / `plugin pull` via HarnessTap Cloud catalogs.

### Progressive enhancement

| Consumer | What they get |
| --- | --- |
| Without HarnessTap | `claude plugin install` and direct reads of `AGENTS.md` / `.cursor/rules/` |
| With HarnessTap | Environment swap, cascade, cross-harness materialization, drift detection |

## Invocation and global options

The package publishes two binaries (`harnesstap` and `ht`) pointing at the same entrypoint. Help text and usage lines use whichever name launched the process. Follow-up hints always say `ht`.

Global options:

| Flag | Behavior |
| --- | --- |
| `-V, --version` | Print CLI version (`--harnesstap-version` remains a hidden alias). Non-release builds append `-dev+<gitsha>` via `formatDevBuildVersion`; published releases print the package version. |
| `-v, --verbose` | Show stack traces on errors |
| `--no-color` | Disable ANSI colors (also respects `NO_COLOR`) |
| `--no-interactive` | Disable interactive prompts |
| `-h, --help` | Show help (`--help --all` includes hidden aliases) |

After a successful command, the CLI may print a one-time notice when a newer published version exists (`current → newer`, plus an install path). npm installs compare against the `harnesstap` package on the npm registry; GitHub/binary installs compare against the latest GitHub release. Lookups are cached in `~/.harnesstap/update-check.json` (at most once per day). The same discovered version is announced only once. Lookup failures and timeouts are silent and never fail `ht`. JSON output (`--json`, `--format json`) skips the notice.

Desktop always uses GitHub release assets. When a newer Desktop version exists, the header shows an **Update available** icon (red badge). The dialog lists what’s new and links to the GitHub release. On macOS, Windows and the Linux AppImage, **Update and restart** downloads the update named by the release’s `latest.json`, installs it in place and restarts the app. The app installs it only when its minisign signature matches the public key built into the app and names the announced version. Debian and RPM packages and development builds cannot replace themselves; their dialog offers **Open release**. The Homebrew cask is marked `auto_updates`, and the `ht` CLI installed by Homebrew or npm upgrades on its own.

### Noun shorthand aliases

| Full noun | Alias |
| --- | --- |
| `plugin` | `l` |
| `resource` | `r` |
| `harness` | `h` |
| `environment` | `e` |
| `profile` | `p` |
| `auth` | `a` |
| `migrate` | `m` |
| `marketplace` | `mkt` |

## Command surface

Commands are grouped by noun. For flag-level detail see [docs/cli/command-reference.md](docs/cli/command-reference.md).

### Top-level commands

| Command | Current behavior |
| --- | --- |
| `harnesstap init` | Creates `~/.harnesstap/harnesstap.db`, initializes the schema, seeds a `global default` profile plugin (unless `--no-default-profile`), scans supported home-directory defaults, and optionally records the global registered harness set (`--harnesses`; deprecated `--main` / `--aliases` still prepend/append). |
| `harnesstap add <source>` | Discovers and installs skills from a GitHub repo, Git URL, or local skill package; optionally creates or attaches a plugin. |
| `harnesstap plugin ...` | Plugin CRUD, **cut**, **editor**, composition attach/detach, cloud catalog workflows, diff, doctor, and origin **check** / **update**. |
| `harnesstap apply` | Resolves a plugin dependency graph and materializes it into a project, or into machine home with `--global`. With no plugin selector, same loop as `ht install`: resolves the graph from `apm.yml`, including git `dependencies.apm` entries (shorthand `owner/repo`, https/ssh/`git@` URLs, optional `path` and `ref` / `#version`). Each git dep resolves to an exact commit SHA (fail closed), is fetched, and is recorded in `apm.lock.yaml` (`repo_url`, `resolved_commit`, ref/constraint, `path` if any, plus content hashes of deployed files). After a git, path, or catalog APM package is fetched, apply walks that package’s own `dependencies.apm` (not nested `devDependencies`) and keeps installing until the graph is complete; each walked package is pinned in `apm.lock.yaml` and deployed through the same overlay / harness writers. Cycles, missing packages, and lock hash mismatches fail closed. When two packages share a name, the root manifest wins. A later apply without `--update` replays the lock. Local `.apm/` primitives (`agents`, `skills`, `commands`, `hooks`, plus `instructions` / `prompts`) are compiled into the resolved target harness directories via the existing writers; `.apm/` wins over root primitive dirs (same skip warning as `ht pack`). Target resolution is `--target` / `--all` / `--harness`, then `targets` / `target` / `compilation.target` in `apm.yml`, then project/global harness preference, then filesystem auto-detect. Declared `targets:` wins over preference and folder detection. Apply-from-manifest, `ht install`, and `ht compile` fail closed when no target resolves after that chain. Also applies a local Agent Plugins bundle directory or `.zip` (rehashing `pack.bundle_files` and failing closed on mismatch, extra, missing, or symlink). Generated files are scanned for hidden Unicode before write; critical findings block apply unless `--force` is passed. When `apm.lock.yaml` already records `local_deployed_file_hashes`, apply verifies SHA-256 and fails closed on mismatch, extra, or missing unless `--update` is passed. `apm-policy.yml` (and a pinned `policy.hash` on `apm.yml`) is evaluated against the install plan before any harness byte is written. When the project declares `executables:` or the policy has a non-empty `executables:` block, unapproved executable primitives from dependency packages (hooks, `bin/`, self-defined MCP) are parked and the lock records `exec_status`; apply still succeeds and prints `ht approve <ref>`. Local `.apm/` and the apply root stay trusted. Text primitives are never gated. |
| `harnesstap install` | Project onboarding alias of `apply` with no plugin selector. Reads repo-root `apm.yml`, resolves `dependencies.apm` (including transitive `dependencies.apm` on fetched git / catalog / path packages) / `dependencies.mcp` (including MCP Registry v0.1 identities such as `io.github…`), compiles local `.apm/`, writes `apm.lock.yaml`, and materializes the resolved target harness directories. Registry identities fetch `GET /v0.1/servers/{id}/versions/latest` from `registry.modelcontextprotocol.io` and emit the same native MCP files HT already serializes. Self-defined `registry: false` stays inline. `--mcp <id>` appends the identity to `apm.yml` then runs install; a failed install rolls the manifest write back. Same target resolution as `ht compile`. Fails closed when no target can be resolved (declared `targets:` wins over harness preference and machine-local folder detection). Same project-scope flags as apply (`--project`, `--dry-run`, `--update`, `--force`, `--target`, `--all`, `--harness`). Does not take a plugin selector or `--global`. |
| `harnesstap compile` | Named entry over apply-from-manifest: same overlay writers, same `local_deployed_file_hashes`, same resolution chain as `ht install`. Does not take a plugin selector or `--global`. Fails closed when no target resolves. |
| `harnesstap targets` | Prints the canonical APM target table (or `--json`) for the current project: active/inactive, resolution source, deploy directory. Same resolution order as `ht compile` / apply-from-manifest. Not `ht harness list`. |
| `harnesstap mcp …` | Official MCP Registry v0.1 discovery and install. `mcp search` / `mcp list` / `mcp show` call `registry.modelcontextprotocol.io`. `mcp install <id>` is an alias of `ht install --mcp <id>`: append to `apm.yml` `dependencies.mcp`, then the existing apply-from-manifest install (including transitive `dependencies.apm`). Failed install rolls back the manifest write. Does not inject GitHub PATs, and does not add harness adapters HT does not already serialize. |
| `harnesstap lock export` | Inventory export from the existing `apm.lock.yaml` into CycloneDX 1.5 (default) or SPDX 2.3. Reads the lockfile only — never re-resolves, re-hashes, or touches the network. `--output` writes a file; default is stdout (diagnostics on stderr). `--timestamp` pins ISO 8601; otherwise `SOURCE_DATE_EPOCH`, then lockfile `generated_at`. `--project` selects the project directory; `--global` reads `~/.harnesstap/apm.lock.yaml` when that file already exists. Not a security attestation: unsigned, no SLSA claim. |
| `harnesstap pack` | Packs a project that has `apm.yml` into an Agent Plugins 1.0 bundle (`plugin.json`, primitive dirs, embedded `apm.lock.yaml` with `pack.bundle_files` SHA-256). Default output `build/<name>/`; `--archive` writes a `.zip`. |
| `harnesstap audit` | Scans a project (or `--file`) for hidden Unicode and, with `--ci`, verifies lockfile SHA-256 hashes and evaluates `apm-policy.yml`. `--strip` removes critical and warning characters. `--require-policy` with `--ci` fails if no policy file exists. A pinned `policy.hash` on `apm.yml` fails closed when the policy file is missing or the digest does not match. Required-but-untrusted executables fail `--ci` with `required-executable-untrusted`. |
| `harnesstap migrate ...` | Exports or imports workspace archives and Agent Plugins packages (offline sharing). |
| `harnesstap resource ...` | Lists, shows, deletes, and syncs canonical resources. |
| `harnesstap marketplace ...` | Registers and browses plugin marketplace sources. |
| `harnesstap scan`, `mirror`, `status`, `history`, `revert` | Scans, mirrors, reports status/drift, and manages snapshots for git-backed projects. |
| `harnesstap use` | Switches to a profile/environment declared in `apm.yml`. |
| `harnesstap config ...` | Shows, validates, or initializes project profile config (`apm.yml`). |
| `harnesstap harness ...` | Lists harness targets and manages the global/project registered harness set. |
| `harnesstap environment ...` | Creates and manages environments; edits values and secret refs; sets global or session-local active environment; status/drift against terminal env. |
| `harnesstap profile ...` | Lists, shows, creates, tags, switches, and stashes profile plugins; global apply via `profile use`. |
| `harnesstap auth ...` | Authenticates with HarnessTap Cloud and manages local cloud accounts. |
| `harnesstap github ...` | Authenticates with GitHub (App device flow) so private marketplace and GitHub git reads can use a stored user-to-server token. |
| `harnesstap approve` | Writes project `apm.yml` `executables.allow` (or `~/.harnesstap/config.jsonc` with `--user`). `--pending`, `--all`, `--recommended`, `--list`. |
| `harnesstap deny` | Writes project `apm.yml` `executables.deny` (or user config with `--user`). User grants can only narrow. |
| `harnesstap policy explain` | Prints the effective executable-trust decision, deciding layer, and shadowed layers for a package. |
| `harnesstap help` / `help scenario` | Core concepts and numbered scenario playbooks. |
| `harnesstap completion <shell>` | Prints bash/zsh/fish completion scripts (dynamic plugin/resource/harness completion). |
| `harnesstap agent` / `ui` | Engineering debug: loopback agent HTTP server and desktop UI entry (not primary end-user workflows). |

### `plugin` subcommands

| Command | Current behavior |
| --- | --- |
| `plugin create` | Creates a local plugin with optional description, tags, and version; or imports a skill package with `--from` (attach selected skills, optional `--install` to hub paths). |
| `plugin list` | Lists local plugins by default (`NAME`, `VERSION`, `DESCRIPTION` columns; `--show-id` optional). Dirty heads show a trailing `*` on the version. `--remote` also streams catalog plugins from catalog scope ∪ registered publish catalogs; `--remote-only` skips the local section. `--search` filters the listed sources. Interactive TTY browse can install a selected remote plugin when `--remote` is set. |
| `plugin show` | Shows plugin metadata, resources, dependencies, composition attachments, dirty/frozen state, and default environment when set. Accepts the name or ID, catalog slug, catalog ref `org/catalog/slug[@version]`, or package display name. |
| `plugin edit` | Edit composition attachments and default environment (interactive checkbox UI, or `--add` / `--remove` / `--apply` / `--environment` / `--clear-environment` scripting). Marks the working head **dirty** after a cut. Selectors may use `type:` prefixes (`skill:foo`, `plugin_pin:posthog@mp`, `plugin:baseline`) or `--type` when the prefix is omitted. Plugin pin attach is lazy by default; use `--sync` or `resource sync` to materialize install roots. |
| `plugin editor` | Opens the plugin definition in `$EDITOR` (or the system editor) for direct editing. |
| `plugin cut` | Freezes the current working head and advances to a new semver (`--version`). Previous version becomes immutable. |
| `plugin versions` | Lists local versions for a plugin name (working head + frozen cuts), newest first. JSON includes `frozen_at`, `dirty`, `is_head`. |
| `plugin rollback` | Copies a frozen `--to` version onto the working head (same semver, `dirty: true`). Authored only. TTY confirms; non-interactive requires `--yes`. Does not apply. |
| `plugin delete` | Deletes a plugin by selector. |
| `apply` | Applies plugin selectors, bundle paths (directory or `.zip`), or bundle URLs to a project; resolves environment cascade; serializes per platform; snapshots git-backed projects. With no selector, same loop as `ht install`: materializes `apm.yml` including git `dependencies.apm` (resolve → fetch exact SHA → lock; `--update` re-resolves) and compiles local `.apm/` (or root) primitives into resolved target harness dirs. Flags: `--strict-plugin-versions`, `--ignore-plugin-versions`, `--sync-plugins`, `--force` (override critical hidden Unicode), `--update` (refresh lock hashes and git refs), `--target` / `--all` / `--harness`. Packed bundles with `pack.bundle_files` are rehashed and fail closed on mismatch, extra, missing, or symlink. `plugin.json` is metadata and is never deployed as a harness file. Generated files are Unicode-scanned before write; lockfile `local_deployed_file_hashes` are verified on subsequent apply. `apm-policy.yml` is evaluated against the install plan before write. Opt-in `executables:` parks unapproved dependency hooks / bin / self-defined MCP and records lock `exec_status`. |
| `plugin pull` | Downloads a published plugin and imports it locally (`org/catalog/name[@version]`; `org/library[@version]` accepted during migration). Yanked pins fail with a yanked error (Cloud 410); plugins with no installable version are omitted from `plugin list --search`. |
| `plugin publish` | Publishes a local plugin to effective publish targets (all registered catalogs, or per-plugin allow list). Refuses dirty heads unless `--version` cuts first. One-off `org/catalog` override supported. |
| `plugin publish plan` | Dry-run publish: effective targets and planned versions per catalog. |
| `plugin catalog` | Interactive wizard for per-plugin publish bindings. |
| `plugin catalog bindings` | Show or set per-plugin publish allow list (`--add` replaces full list, `--remove`, `--clear`). |
| `plugin catalog register` | Register an `org/catalog` publish destination in `config.jsonc`. |
| `plugin catalog unregister` | Remove a registered publish destination. |
| `plugin catalog registered` | List registered publish catalogs. |
| `plugin catalog list` | Shows default catalog, connected orgs, connected plugins, registered publish catalogs, and effective cloud base URL. |
| `plugin catalog connect org <slug>` | Opt in to public plugins from another org in browse/search scope. |
| `plugin catalog disconnect org <slug>` | Remove a connected org from scope (cannot remove `harnesstap-cloud`). |
| `plugin catalog connect plugin <org>/<name>` | Opt in to one published plugin without subscribing to the whole org. |
| `plugin catalog disconnect plugin <org>/<name>` | Remove a connected plugin from scope. |
| `plugin diff` | Compares two plugins, or a plugin and a bundle file. |
| `plugin doctor` | Multi-check diagnostic (`--check`, `--list-checks`; exits `1` when invalid). Resolves its argument like `plugin show`. For an imported plugin, `skipped-files` re-reads the installed package and errors on each file the import skipped (path and reason); output and JSON `resource_counts` give imported of discovered resources per type. |
| `plugin check` | Compare syncable working heads (`upstream` / `catalog`) to origin fingerprints. Optional `[name]`; omit to check every eligible head. `--refresh` force-fetches. Table: Name, Origin, Status, Local, Origin ref. JSON is the same rows. Exit `1` only when a row is `error`; `outdated` is not a failure. |
| `plugin update` | Reapply origin content onto the working head. Requires `[name]` or `--all`. `--force` reapplies when fingerprints match. `--all` confirms on TTY unless `--yes`; off-TTY `--all` requires `--yes` (exit `1`, no writes). Exit `1` when any row is `failed`. |
| `plugin from-project` | Scans a project and creates a plugin from imported resources. |

### `environment` subcommands

| Command | Behavior |
| --- | --- |
| `environment create` | Creates a blank environment (default), from a project (`--from-project`), or from configured plugin requirements (`--from-plugin`). Interactive wizard on TTY when no mode flags are set. |
| `environment edit` | Edits environment values interactively or via scripting flags (`--var` / `--unset-var`, `--model`, `--permission`, `--secret` / `--unset-*`). `--format json` returns a read-only snapshot on non-TTY. |
| `environment list` | Lists environments with value counts and plugin bindings. |
| `environment show` | Shows environment values, secret refs, and reverse references; `--plugin` analyzes requirement gaps against a configured plugin. |
| `environment delete` | Deletes an environment when unreferenced (or with `--force`). |
| `environment use` | Sets the home active environment pointer; `--local` applies only to the current terminal session. |
| `environment status` | Shows active environment and whether terminal env vars match expected values; `--check` exits non-zero on drift. |

### `marketplace` / `plugin` subcommands

| Command | Current behavior |
| --- | --- |
| `marketplace add <url>` | Validates the source first (`git ls-remote` with `GIT_TERMINAL_PROMPT=0`, or a local path that contains a marketplace manifest), then registers a plugin marketplace git URL, `file://` URL, or local git path in toolkit config. Unreachable or non-marketplace sources exit 1 and save nothing. Optional `--platform` and `--branch` (repeatable) catalogs extra git branches; omitted `--branch` tracks only the default branch. Desktop Add marketplace infers type via `GET /v1/marketplaces/detect` on URL/path change (local filesystem, or GitHub contents through `gh` / the public API) and lists branches from `GET /v1/marketplaces/branches` (`git ls-remote` or local `git branch`) as a multi-select (empty still means default branch only). It can pick a local git folder through the native directory dialog. Plugins that appear on more than one tracked branch of the same git source are one catalog identity (`name@marketplace`), not one row per branch. Cursor-platform entries are pushed to the host with `agent plugin marketplace add` on apply / active `plugin add`. Every manifest in the checkout is read and each plugin is labeled with that manifest's flavor. When `--platform` is omitted, registry platforms are set from the manifests that were found (Codex stays a catalog flavor). A source path that leaves the repository is omitted, with a warning. Attaching that plugin is rejected and no pin is recorded. |
| `marketplace list` | Lists configured marketplace sources. |
| `marketplace remove <name>` | Removes a marketplace registration. |
| `marketplace show <name>` | Lists or interactively browses plugins from a marketplace catalog. Each row includes the manifest flavor. Invalid source paths are omitted and warned. |
| `plugin search [query]` | Searches configured marketplace catalogs for plugins. Matches plugin name, marketplace tags, `plugin.json` description/keywords, and nested skill/command names and descriptions. Nested `SKILL.md` frontmatter with unquoted colons in values still indexes (name and description as plain strings) instead of failing the marketplace plugin list. Desktop Discover uses the same haystack and lists the containing plugin, including plugins already in the library unless the Discover **Not in my library** filter is checked. Discover paints the last-good catalog immediately and skips refetching a marketplace fetched within `plugins.marketplaceRefreshMaxAgeMinutes` (default 60). When that catalog is older, the cached catalog is served and git refresh runs in the background. An explicit refresh (`marketplace show --refresh`, marketplace add, or plugin update) waits and reports the git error. Desktop Library and Discover paint a session peek (first 40 default-order rows) fetched after the agent connects. Remaining rows load after that destination is selected. Return visits reuse the snapshot; lists do not skeleton if rows exist. Library/Discover search hits `GET /v1/library/inventory` and `GET /v1/discover/search` after 250ms; it does not require the full catalog in the renderer. Discover search does not git-refresh catalogs. Marketplace list uses stored catalog JSON and does not drop plugins whose trees are missing (preview still fails closed). |
| `plugin add <ref>` | Without `--to`, GitHub refs (`https://github.com/owner/repo`, `owner/repo`, `gh:owner/repo`) shallow-fetch into the library as a git-origin plugin package when the repo root has `plugin.json`. The stored version is the plugin.json semver, or `0.0.0+git.<sha12>` when that field is missing or not semver. The stored description is the plugin.json description. Claude-format trees are also stored as a host-plugin pin (`name@local`) in the package cache so apply can write Claude and Cursor plugin roots. Standalone skills still fan out to harnesses that do not load those roots. A skill and a command with the same name are never both emitted. Missing `plugin.json` fails closed (no loose-resource scan). Desktop Discover **Add to Library** for a marketplace plugin calls `POST /v1/library/plugins/import-marketplace` and stores an `upstream` plugin with origin locator `name@marketplace` (read-only until `plugin fork`). It does not create an authored wrapper that pins the remote plugin. With `--to`, attaches a dependency pin (local name, `org/catalog/name`, `name@marketplace`, or git URL) to that plugin. |

Host install/ensure of pinned plugins still runs through providers when a profile is active or on apply/use — see [Known gaps](#known-gaps-and-non-goals).

### `config` / `use` (project profile config)

Repositories may declare named profiles, environments, and plugin composition in `apm.yml` at the repo root. Standard OpenAPM keys (`name`, `version`, `targets`, `dependencies.apm`, `dependencies.mcp`, `devDependencies`) parse as a vanilla APM manifest. Extra top-level keys are allowed and preserved (OpenAPM additionalProperties). HarnessTap-only fields are first-class top-level keys: `default_profile`, `environments`, `profiles`, and inline `plugins`. `environments` is a mapping whose `default` key names the active environment; other keys are named environments with `values` and optional secret **refs**. Vanilla APM readers ignore the extra keys. First-class `targets:` (list of canonical slugs: `copilot`, `claude`, `grok-build`, `cursor`, `opencode`, `codex`, `gemini`, `antigravity`, `windsurf`, `kiro`, `agent-skills`) pins portable compile/install ownership; `compilation.target` is used only when top-level `targets` / `target` are omitted. Optional `compilation` also accepts `exclude`, `strategy` (`distributed` is noted and ignored — output stays single-file root context), and `single_file`. Experimental APM targets that need a feature flag (`grok-cloud`, `hermes`, `intellij`, …) are not accepted. `ht config`, `ht use`, `ht install`, `ht apply`, `ht compile`, `ht targets`, and lock write/replay honor those fields. Git `dependencies.apm` entries (`owner/repo`, https/ssh/`git@`/`file://` URLs, optional `path` and `ref` / `#version`) resolve on `ht install` / `ht apply` to an exact commit; the lock records repo URL, SHA, constraint/ref, path, deployed-file hashes, and `declared_license` from the dependency manifest `license:` (never LICENSE file text). Fetched git / catalog / path packages are then walked for their own `dependencies.apm` (runtime deps only); each is pinned and deployed through the existing writers, with the same policy, Unicode, lock-hash, and executable-trust gates. Cycles, missing packages, and hash mismatches fail closed. The root manifest wins on package-name collisions. Subsequent apply without `--update` replays the locked SHA. `dependencies.mcp` registry strings (`io.github…` / MCP Registry v0.1) resolve on `ht install` / apply-from-manifest from `registry.modelcontextprotocol.io` into the same native MCP files HT already emits; self-defined `registry: false` stays inline. `ht lock export` serializes that lock into CycloneDX or SPDX. HarnessTap does not ship or invoke Microsoft's `apm` binary.

| Command | Current behavior |
| --- | --- |
| `config show` | Shows resolved project profile config. |
| `config validate` | Validates references (inline plugins, default profile/environment keys); exits `1` when invalid. |
| `config init` | Creates a starter `apm.yml` from local profile plugins (`--profile`, `--default`, `--force`). |
| `use` | Resolves a profile from project config and applies it to **home** harness paths (same materialization path as `profile use`), optionally switching the active environment. `--list` lists profiles without applying; `--profile` selects a key; interactive picker when multiple profiles exist. |

### `resource` subcommands

| Command | Current behavior |
| --- | --- |
| `resource list` | Lists canonical resources; NAME uses `{file} ({harness or scope})` for instructions (`AGENTS.md (shared)`, `AGENTS.md (Codex)`, `CLAUDE.md (Claude Code)`) while ids stay `agents-instructions` / `claude-instructions`. Shows `name@namespace` in search haystacks when namespace is non-empty; empty namespace lists as `global`. Plugin composition refs (`type=plugin`) display as the plugin name, and as `name@marketplace` (origin_ref) when two or more plugin refs share that name. Hides `type=plugin` composition refs by default; use `--all` to disable per-type caps. Desktop Library and Discover paint a session peek (first 40 default-order rows) fetched after the agent connects. Remaining rows load after that destination is selected. Return visits reuse the snapshot; lists do not skeleton if rows exist. Library/Discover search hits `GET /v1/library/inventory` and `GET /v1/discover/search` after 250ms; it does not require the full catalog in the renderer. `GET /v1/library/resources` still includes `filesystem_path` for other screens; the workspace list uses inventory rows without path stats. Library origin check on destination open does not pass `refresh=1`. |
| `resource show` | Prints the resource with display labels. Origin is `Local` / `Local (~/path)` when the ref is under the home directory, otherwise `Local (/path)` (or Marketplace). Path is the package directory for plugins and `SKILL.md` packages, with the same `~` shortening for a home path. Plugin and `SKILL.md` package content lists nested files under that directory. A live library ref (shared `AGENTS.md` and other rows stored with empty content) prints the on-disk file. Supports selector grammar. Desktop Library detail loads those files separately from metadata (`GET /v1/library/resources/:selector?include_contained=0`, then `GET /v1/library/resources/:selector/files?limit=&offset=`) so the page does not wait on the full tree. The Content tab reads that same on-disk file. The Content list shows the first 20 files, then **Show more** / **Show all**. |
| `resource sync` | Refreshes `plugin_pin` resources and `marketplace_link` children from install roots. Supports `--on-conflict`, `--prune`, `--force`, `--dry-run`. A second sync of the same marketplace tree is unchanged when only the import timestamp differs, and a resolved pin is materialized as an upstream plugin. A missing marketplace plugin tells you to run `ht resource sync plugin:<name>@<marketplace>`. |
| `resource delete` | Deletes a resource by selector or ID. Desktop/API modes: `library` (default; library row only, no disk changes) and `library_and_disk` (remove known global, tracked-project, and source locations first, then the library row). Preview via `GET /v1/library/resources/:selector/delete-plan`. Disk cleanup is surgical for shared aggregate files (for example MCP JSON entries) and blocks with `protected` / 409 when a shared section cannot be identified, a path escapes the managed root, or the path is missing/unreadable. Hash mismatch (edited outside the library) is confirmable, not a hard block: the plan lists it in `confirmations`, Desktop requires a “delete anyway?” checkbox, and `DELETE` with `mode=library_and_disk` requires `force: true` to remove the drifted on-disk copy. Desktop inspect shows a human-readable reason and the path (copy / reveal in Finder) for both hard blocks and confirmable drift. Host plugin pins (`type=plugin` scanned from Claude/Cursor/Copilot installs) also delete the resolved install tree and surgically unregister Claude `installed_plugins.json` / `enabledPlugins` entries; composition plugin refs are library-only. |

### Project-local commands (top-level)

| Command | Current behavior |
| --- | --- |
| `scan` | Detects harnesses, imports resources via hash-aware upsert, respects `.harnesstapignore`, canonicalizes shared `AGENTS.md` instruction imports, prompts on TTY when content differs. Accepts plugin directories and marketplace manifests as scan sources. `--global` installs imported plugin sources into global harness locations. |
| `use` | Applies a profile from `apm.yml` to home harness paths (see [config / use](#config--use-project-profile-config)). |
| `status --check` | Compares working tree against the latest apply/sync snapshot. |
| `mirror` | Rematerializes other registered harness outputs from one on-disk harness (`--from`, default first registered). Not apply. |
| `history` | Lists stored snapshots (requires git-backed project). |
| `revert` | Restores live-disk bytes from a snapshot and removes apply-added files that were still unmodified. User-edited files stay; `--force-remove` deletes them too. `--dry-run` prints `Would restore N, would remove M`. |
| `status` | Shows harnesses, applied plugins, snapshots, and harness preferences. |

### `harness` subcommands

| Command | Current behavior |
| --- | --- |
| `harness list` | Lists registered harness targets (`--supported` filters to natively serialized harnesses). |
| `harness set` | Sets the global registered harness set (`--harnesses`, or interactive multi-select; deprecated `--main` / `--aliases`). |
| `harness status` | Shows the global registered harness set. |
| `harness sync` | Unions on-disk resources from every registered harness, resolves same-identity conflicts with **last-write** (newest mtime; later registered harness on equal/missing mtimes), prefers shared skill emit paths, copies Claude Code and Cursor **host plugin install trees** through the same serializers, and materializes through existing apply writers. For harnesses that do not load those native plugin roots (OpenCode, Codex, and similar), skills/agents/commands inside Cursor/Claude plugins are also written to `.agents` (and equivalent native folders). Each such translated artifact carries a `.harnesstap` JSON sidecar (`schema: urn:harnesstap:plugin-translation:v1`) recording the source host plugin (`plugin`, `marketplace`, `origin_ref`, optional `version`, plus `type`/`name` entries). Home/project scans and the post-sync persist scan skip marked paths so inventory and library import do not treat them as standalone resources; they remain visible under the host plugin pin detail. Cursor/Claude do not also emit those bundled skills as top-level skill directories when the host plugin is present. Identical `CLAUDE.md` and `AGENTS.md` bodies share one file: **AGENTS.md is canonical**; `CLAUDE.md` is a symlink (default), copy-on-write clone, or independent copy. Configure with `harnessSync.pluginResources` in `config.jsonc` (`symlink` default, `copy`, or `clone`) or `harness sync --plugin-resources`. Default scope is home (`~`); `--project` uses the project tree. Not `mirror`. JSON includes `conflict_policy: "last-write"`. |
| `harness project set` | Sets the project-scoped registered harness set and materialization strategy. |
| `harness project status` | Shows project-scoped harness preferences. |

### `auth` subcommands

| Command | Current behavior |
| --- | --- |
| `auth login [account]` | Device authentication; saves a named local cloud account. |
| `auth status` | Shows authenticated user/account context. |
| `auth orgs` | Lists organizations; `--switch` updates the active org. |
| `auth logout` | Removes a local cloud account. |

### `github` subcommands

GitHub login is **not** HarnessTap Cloud `auth`. It stores a GitHub App user-to-server token for private GitHub content (marketplace detect, clone, `ls-remote`). Tokens are never written into clone URLs; git uses an `http.extraHeader` Authorization basic value (`x-access-token:<token>`). Device flow uses the public App client id (`Iv23liiaeCAUoGKe2uUx`, override `HARNESSTAP_GITHUB_APP_CLIENT_ID`). The App client secret is never committed; if GitHub requires it for token exchange or refresh, set `HARNESSTAP_GITHUB_APP_CLIENT_SECRET`. Private Contents also require the App to be installed on the target account or org.

Credential precedence for GitHub HTTPS reads: `HARNESSTAP_GITHUB_TOKEN` → `GH_TOKEN` → `GITHUB_TOKEN` → stored `github-session.json` → `gh auth token` → ambient Git.

| Command | Current behavior |
| --- | --- |
| `github login` | GitHub App device authentication; saves `~/.harnesstap/github-session.json` (`0600`). |
| `github status` | Shows the stored session (and whether an env/`gh` token is in use). |
| `github logout` | Deletes the stored GitHub session. |

### `profile` subcommands

A **profile** is a plugin whose `tags` include the reserved string `profile`. Profiles are not a separate storage type — they use the same `plugins` table and publish pipeline as any plugin.

| Command | Current behavior |
| --- | --- |
| `profile list` | Lists local profile plugins by default. `--remote` streams catalog plugins with `tag=profile` (same discovery model as `plugin list --remote`). Marks the active profile from `active-profile.json`. |
| `profile show <name>` | Same detail view as `plugin show`, plus active profile marker. |
| `profile status` | Shows the active profile and whether global harness files match it (drift, pending apply, stack changes). `--check` exits `1` when out of sync. Drift for files HarnessTap wrote is the recorded materialization hash vs disk; if that hash is a skipped rewrite, semantic equality against the merged view still counts as in sync. Unowned shared configs (MCP JSON, `config.toml`, and other mergeable host files) use key-level / semantic equality against the merged view, never a regenerated byte dump; an untouched shared config is not drift. Markdown and other text files that differ only by a trailing newline are not drift. Missing files HT never wrote are not drift. Extra live skill body is drift on the path that was edited, not a shared `.agents` pin of a sibling copy. Apply and preview still keep that extra body when the profile snapshot is a subset. |
| `profile preview <name>` | Dry-run apply delta (contents, files, install gaps). Harness files are not written. A plugin a harness already installed is added to the library when the profile lists it and the library does not hold it. Inherited host-plugin material already deployed is not listed as stack or file changes. Host-native plugin MCP (Cursor `plugin-<name>-<name>` folders and plugin `mcp.json`) counts as present rather than a missing HarnessTap install. MCP install-gap rows are `missing` when the server is not installed (Desktop **+**) and `mismatch` when a live server exists with a different value (Desktop **!**). Shared Claude `.claude/settings.json` is merged (profile permissions/env/hooks overlay live keys); preview never treats that file as a whole-file delete. Shared Claude `~/.claude.json` is merge-overlaid for user-scope `mcpServers` the same way and is never deleted as a whole file. Skill files keep extra live frontmatter and body when the profile snapshot is a subset of the live SKILL.md. `not_staged` includes on-disk adds and live resources that differ from the selected profile snapshot (`not_staged_kind`: `add` \| `update`). |
| `profile file-diff <name>` | Unified diff of a managed path: live on-disk content (`live/`) → after apply (`after-apply/`). Desktop View changes passes the selected inventory resource and only appears when that resource's scoped content actually changed (`+0 -0` hides the control; yellow is not used as a content-change signal for empty scoped diffs). Aggregate MCP configs scope to that `mcp_server` (`mcpServers` / `mcp_servers` / `mcp`). Shared host settings (`.claude/settings.json`) scope to that permission, hook, or env var. Subagent (and other 1:1) paths prefer the clicked harness file when it maps to that resource, otherwise resolve onto the resource’s managed file. Leftover extra-harness copies of a still-owned skill or subagent are omitted from File changes. `--format json` returns `expected` and `current` without a rendered patch. |
| `profile commit-resource <name>` | Snapshots live disk into the profile library (`--path` or `--selector`). Skill/agent/command/rule files map 1:1. Instruction files (`CLAUDE.md`, `AGENTS.md`, and other registry instruction paths) and plugin registries (`installed_plugins.json`) snapshot every live resource bound to that path. Aggregate harness configs (MCP JSON, `.claude/settings.json`, `.claude.json`, hooks JSON, Codex `config.toml`, and other registry settings/permissions files) snapshot every live resource bound to that path, including Claude `ask` permissions. |
| `profile use <name>` | Finds the profile by local name, catalog slug, full catalog ref (`org/catalog/slug[@version]`), or package display name; when none is installed locally, pulls it from the catalog first (not with `--no-pull` or `--dry-run`, which stop with the exact `ht profile pull` command, as does a failed catalog lookup or download). Resolves and merges the profile stack (transitive `plugin` refs), optionally auto-pulls missing published dependencies, installs missing pinned marketplace plugins into the package cache (non-interactive needs `--yes`), applies to **global** harness paths, writes `active-profile.json`, and records a global apply snapshot even when the apply is a no-op (zero writes). Files under `.harnesstap/cache/native-agent-plugins/` are still written, and they are not listed as changes when `profile use` is cancelled. If the profile plugin has `default_environment_id`, updates the home active environment pointer. |
| `profile switch <name>` | Like `profile use`, but restores the previous active profile if the switch fails. |
| `profile stash` | Stashes untracked on-disk resources for the active profile (git-stash-like). Subcommands: `stash list`, `stash pop`, `stash apply`. `profile use --changes stash` stashes the same modified managed files `--changes save` would commit, restores last-apply bytes when recorded, and never deletes the path. |
| `profile create <name>` | Creates an empty local plugin with `tags: ["profile"]`, promotes an existing plugin with the same name, or imports from `--from` (skill package). `--from-home` and `--from-project` add plugins a harness already installed. If one of those copies cannot be read, the profile is still created and the reason is printed. `--use` applies globally after create. |
| `profile delete <name>` | Demotes a profile plugin (removes `profile` tag, clears `active-profile.json` when deleting the active profile) and optionally deletes the underlying plugin. |
| `profile pull <selector>` | Alias for `plugin pull`; warns when the installed plugin is not profile-tagged. |
| `profile publish <name>` | Alias for `plugin publish` with profile validation warnings (empty stack, unpublished local deps). |

`profile use` flags:

| Flag | Purpose |
| --- | --- |
| `--dry-run` | Preview global diff without writing. A content conflict lists the planned writes and does not cancel. |
| `--harness <slugs>` | Override harness targets (default: global harness preference) |
| `--on-conflict <policy>` | `replace` \| `skip` \| `prompt` \| `cancel` (aliases for one release: `overwrite`→`replace`, `ignore`→`skip`, `fail`→`cancel`). A cancel names every conflicting file. One file hints `replace it`; more than one hints `replace them`. |
| `--account <name>` | Cloud account for catalog resolution during dependency pull |
| `--base-url <url>` | Cloud base URL for dependency pull |
| `--no-pull` | Fail when composition refs are missing locally instead of auto-pull |
| `--yes` | Install pinned marketplace plugins without a prompt |

**Scope:** `profile use` applies to machine **home** harness paths only. Project apply is `apply` (or `install` for the no-selector / `apm.yml` onboarding path).

**Root shorthand:** when the first non-option argument is not a registered top-level command or alias and matches a local profile plugin name, the CLI rewrites to `profile use <name>`, leaving any leading global flags in place. Reserved names always win — e.g. `ht init` stays `init`, `ht work` becomes `profile use work` when `work` is a profile-tagged plugin.

Remote catalog workflows live on **`plugin`**, not `cloud`:

- `plugin list` — discover local plugins
- `plugin list --remote` / `plugin list --search --remote` — include catalog plugins (catalog scope ∪ registered publish catalogs)
- `plugin pull` — fetch a published plugin + local import (distinct from `migrate import` on a local file)
- `plugin publish` — export bundle + upload a versioned plugin to an org catalog

`apply` resolves local plugin names, bundle paths (directory or `.zip`), and URLs. With no selector — the same path as `ht install` / `ht compile` — it compiles local `.apm/` primitives into harness directories (existing writers; `--target` / `--all` / `--harness`, then `targets` / `target` / `compilation.target`, then project/global harness preference, then filesystem signals). Install, compile, and apply-from-manifest fail closed when no target resolves. Packed bundles with `pack.bundle_files` are rehashed and fail closed on mismatch, extra, missing, or symlink. Subsequent apply of a project verifies `local_deployed_file_hashes` the same way unless `--update` is passed. Critical hidden Unicode in generated files blocks apply unless `--force` is passed. Published selectors (`org/catalog/name@version` or `org/name@version`) that are not installed locally are fetched from the catalog at apply time (same import path as `plugin pull`). After a catalog package is fetched, apply walks its plugin dependencies — including edges declared `source: "local"` in the downloaded package — and fetches any version that is not already in the local library from the same catalog, at the pinned version, recursively. A marketplace dependency whose source is the marketplace root (`./`) installs from that checkout when it declares the pinned version. When the marketplace head declares another version, apply tries a matching git tag, then the marketplace git history, and keeps a tree only when its plugin.json declares the requested version. Apply makes `~/.harnesstap/plugin-data/<plugin>` for an MCP server of an installed plugin before writing harness files. If that version is absent from the catalog, apply fails naming the dependency, requested version, catalog, and known available versions. If the parent is local-only and the dependency is not installed, apply fails as missing local inventory. Publish and authoring validation stay strict. `ht targets` previews the resolved apply set.

### `migrate` subcommands

| Command | Current behavior |
| --- | --- |
| `migrate export [file]` | Exports workspace archive, plugin TOML, resource TOML, or environment TOML (`--workspace`, `--plugin`, `--resource`, `--environment`). Interactive when `[file]` omitted on a TTY. Optional `--include-plugins` / `--embed-plugins`. |
| `migrate import [file]` | Imports a machine-transfer archive or TOML into the local workspace (auto-detects scope; force with `--workspace` / `--plugin` / `--resource` / `--environment`). A plugin import warns for each skipped file (missing or invalid `SKILL.md` frontmatter with the YAML line, invalid `mcp.json` servers, root `rules/` / `instructions/` / `mcp-servers/` with the supported location) and prints imported of discovered counts per type. `--strict` (default when not interactive) refuses the package and exits `1`; `--no-strict` imports the rest. |

### `add`, `help`, `completion`

| Command | Current behavior |
| --- | --- |
| `add <source>` | Installs skills from GitHub `owner/repo`, a Git URL, or a local skill-package directory. Discovers skills recursively, imports under a source namespace, installs a subset to the hub (`~/.agents/skills/` or `{project}/.agents/skills/`) with fan-out to harnesses, and optionally creates/attaches a plugin. `--list`, `--dry-run`, `--create-plugin` / `--plugin`. |
| `help` | Prints core concepts; `help scenario <id>` shows a numbered playbook from `docs/scenarios/`. |
| `completion <shell>` | Emits bash, zsh, or fish completion (commands, flags, and dynamic names). |

## CLI UX contract

Human-readable output is the default. Automation uses explicit flags — output shape never changes based on TTY detection alone.

### Output modes

Structured read/report commands support:

- `--format human` (default)
- `--format json`

JSON coverage includes (non-exhaustive): `resource list|show`, `plugin list|show|cut|apply --dry-run|doctor`, `profile list|show|status|use|switch|stash`, `environment list|show|edit|status|create --dry-run`, `status|history`, `harness list|status`, `init`, `auth status|orgs`, `github status`, `migrate export|import`, `config show|validate|init`, `use --dry-run`, `add --dry-run|--list`, `marketplace list|show`, `plugin search`, `pack`, `audit`.

Mutation commands return concise human verdict lines unless they already expose structured summaries useful to scripts.

### Selector rules

- **Environments:** name or ULID.
- **Local plugins:** `name`, `name@version`, or ULID.
- **Published plugins:** `org/catalog/name`, `org/catalog/name@version`, or ULID when stored locally after `plugin pull`.
- During migration, `org/library[@version]` resolves as `org/<default-catalog>/library`.
- **Resources:** `name`, `type:name`, `type:name@namespace`, or ULID.
- **Snapshots:** full snapshot IDs in `history`; `revert` accepts the same ID.

Ambiguous selectors are errors. Human mode lists candidates; JSON mode returns a structured ambiguity payload. The CLI never silently picks the first match.

### Reusable identifiers

When human output supports follow-up commands, it includes canonical identifiers:

- `resource list --show-id` prints full resource IDs (hidden by default in list tables).
- `plugin show` prints resource IDs in the resources sub-table when `--show-id` is set.
- `history` prints full snapshot IDs.

### Error handling

Errors print one `Error:` line on stderr and at most one hint line (`Run ht <cmd> --help to see the options.` or a single working command). They never dump full command help. Every `Error:` line exits non-zero. User-provided names are quoted. Hints always use `ht`. SQLite, raw git, and `ENOENT` text are mapped to user words. `fail()` in `src/cli/shared.ts` is the command-handler helper; `ui.danger` is banned in `src/cli/commands`.

| Situation | Behavior |
| --- | --- |
| Not found | `Error:` line, non-zero exit |
| Ambiguous selector | Non-zero exit; candidates in human or JSON mode |
| Invalid option | Explicit validation error, non-zero exit, one `--help` hint |
| Duplicate create | Named "already exists" message; hint `--on-conflict replace` |
| Unauthenticated `auth orgs` | Non-zero exit |
| Stale `resource sync` | Exit 0 with warnings; `--check` exits 1 |
| Plugin version mismatch on apply (default) | Warning; apply continues |
| Plugin version mismatch with `--strict-plugin-versions` | Exit `2` |
| `--strict-plugin-versions` and `--ignore-plugin-versions` together | Error |

## Wizard mode

Several commands support wizard mode for interactive use: `plugin pull`, `plugin show`, `plugin delete`, `plugin edit`, `plugin editor`, `plugin from-project`, `apply`, `resource delete`, `environment create`, `environment edit`, `environment delete`, `environment use`, `init`, `harness set`, `harness project set`, `use`, `config init`, `add`, `plugin add`, and `marketplace show`.

Wizard mode triggers when all of these are true:

1. stdin and stdout are TTYs.
2. `CI` is not `"true"`.
3. `HARNESSTAP_NO_INTERACTIVE` is not `"1"`.
4. `--no-interactive` is not present.
5. `--format json` is not requested.
6. The command was invoked with `--interactive`, or required positional input is missing.

When those conditions are not met, the CLI stays in explicit flag-and-argument mode.

## Human output

The CLI renders human mode through `rust/ui-rs` primitives (`table`, `panel`, `diff`, `status`, `progress`). Design goals:

- One visual language across commands (semantic colors, `✓` / `⚠` / `✗` verdicts, boxed tables).
- List tables use uppercase muted headers and optional summary footers.
- Diff and drift output color rows by change kind (`+` / `−` / `~`).
- Spinners for long operations (`scan`, `apply`, `mirror`, `resource sync`) resolve to verdict lines in TTY mode; JSON mode and non-TTY runs skip spinners.
- `--no-color` and `NO_COLOR` disable styling; box-drawing degrades to ASCII when not a TTY.

JSON output is unchanged by the visual plugin.

## Initialization and harness selection

`harnesstap init` is the explicit first-run flow. It:

1. Initializes the local database.
2. Discovers supported harness configuration in the user's home directory and imports findings.
3. Seeds a local **`global default` profile plugin** (tagged `profile`) from non-plugin library resources only when no profile plugins exist yet (first start / empty store). If `global default` is already present and has no material resources, attach library resources. Do **not** recreate `global default` after it was renamed or when any other profile already exists. Writes `active-profile.json` → `{ "name": "global default" }` only when that profile was just created or the home active pointer is unset. A leftover `default` profile from older installs is renamed. Does **not** run global apply — switch explicitly with `ht profile use "global default"` (or `ht default`). Pass `--no-default-profile` to skip.
4. Seeds a local **`default` environment** when none exists and writes `active-environment.json` → `{ "name": "default" }` if the home active pointer is unset. Desktop `ht-agent` boot runs the same home scan and profile seed so a fresh install has a default home entry in tracked directories and a populated global default profile. Opening a project in the desktop app writes `apm.yml` if needed and seeds a **`project default`** profile from that repository’s on-disk resources. Desktop Project **Install** is `POST /v1/apply` with `plugins: []` (same as `ht install`). `POST /v1/apply` and successful project `/v1/switch` include `optedIn`, `parked`, `execStatuses`, and `warnings` from the executable trust gate so Desktop can show a pending-approvals strip. Settings → Project edits raw `apm.yml` (`GET`/`PUT /v1/config/raw`); save runs `validateProjectConfig` and refuses to write on errors, and hosts the per-project harness override (`GET`/`PUT /v1/harness` with the current global block echoed back). Desktop **Harnesses** reads `GET /v1/harness/inventory` (ordered registered set, disk presence `detected` / `shared-only` / `absent`, and per-location home resources including native global paths, host-managed paths, shared `~/.agents/` hubs, and related trees such as Cursor’s Claude plugin/skill directories) and writes membership through `PUT /v1/harness { global }`; it never runs global apply. Desktop header **Refresh** runs `POST /v1/library/resource-directories/rescan`, reconciles home-scanned `local_snapshot` rows that no longer exist on disk (including MCP servers removed from host config files), and refetches Harnesses inventory. **Sync harnesses** calls `POST /v1/harness/sync` (same as `ht harness sync`): union scan of every registered harness, last-write conflicts, shared skill path preference, existing serialize/materialize. The Desktop confirm dry-runs (`dry_run: true`) and lists `harness_changes` per registered harness (`added` / `removed` / `modified` plus total `changes`, each a `type:name:namespace` identity; including extracted plugin skills/resources for portable harnesses; a host plugin pin is one resource, not its install-tree files). The confirm shows compact +/−/~ badges per harness (hide a kind at 0) with a loader until that preview returns.
5. Prints the tracked directory list (home defaults as `~`, plus any custom roots).
6. Chooses the **registered harness set** (interactive multi-select or via `--harnesses`; deprecated `--main` / `--aliases` still prepend/append).
7. Prints next steps, including `Pick your harnesses: ht harness set` when flags did not set them, and a tab-completion hint for `$SHELL` (bash, zsh, or fish).

Catalog baselines are not auto-applied at init. Apply them to projects with `apply <name>` (bare names resolve against the public catalog) or cache them with `plugin pull`.

Home detection does not treat a shared `~/.agents` hub as Warp or Jules. Those harnesses are detected from their own markers (`~/.warp`, `~/.jules` / `~/JULES.md`). Global apply and `profile use` target the registered harness set (or explicit `--harness`). They do not fall back to default or detected home harnesses when none are registered.

Where a resource applies is **resource scope ∩ registered harnesses**, computed by `whereResourceApplies` (CLI, sidecar inventory, and Desktop). With no harness registered the selector is empty (`Not set up for any harness yet`).

Registered order may differ from discovery order on disk. `mirror` copies from `--from` (default: first registered) onto the rest of the set.

After init, update preferences with `harness set` or `harness project set` (flags or interactive prompts).

## Storage and state

Persistent operational state lives in SQLite at `~/.harnesstap/harnesstap.db` (override with `HARNESSTAP_HOME`). The CLI creates the directory on demand and opens the database with WAL mode and foreign keys enabled.

### Configuration files

| Path | Purpose |
| --- | --- |
| `~/.harnesstap/config.jsonc` | Toolkit configuration (JSONC comments allowed) |
| `~/.harnesstap/telemetry-state.json` | Anonymous telemetry distinct id and first-run stamps |
| `~/.harnesstap/cloud-accounts.json` | HarnessTap Cloud accounts and tokens |
| `~/.harnesstap/github-session.json` | GitHub App user-to-server session (`0600`) |
| `~/.harnesstap/active-profile.json` | Active profile pointer (`{ "name": "<plugin-name>" }`) |
| `~/.harnesstap/plugin-refresh-cache.json` | Internal refresh timestamps used during `resource sync` |
| `~/.harnesstap/environments/<name>.json` | Named environment fragments (JSONC) |
| `~/.harnesstap/blobs/sha256/…` | Content-addressed resource bodies |
| `{project}/apm.yml` | Project manifest (OpenAPM keys plus first-class HarnessTap fields) for `ht use` / `ht install` / `ht apply` |
| `{project}/apm.lock.yaml` | Apply lockfile (APM lock shape plus first-class HT replay metadata) |
| `{project}/.harnesstap/local.toml` | Uncommitted local overrides for `default_profile` / `default_environment` |

Example `config.jsonc`:

```jsonc
{
  "plugins": {
    "refreshMaxAgeHours": 24,
    "marketplaceRefreshMaxAgeMinutes": 60,
    "marketplaces": []
  },
  "layerVersionHistoryLimit": 10,
  "harnessSync": {
    "pluginResources": "symlink"
  },
  "telemetry": { "enabled": true }
}
```

Edit `config.jsonc` directly to tune toolkit options such as plugin refresh age, marketplace catalog refresh age (`plugins.marketplaceRefreshMaxAgeMinutes`, default `60`), registered marketplaces, how `harness sync` materializes Cursor/Claude plugin files into `.agents` (`harnessSync.pluginResources`: `symlink`, `copy`, or `clone`), and how many frozen plugin versions to retain per name. Telemetry is **off until opt-in**. Desktop asks on first start; CLI prints a one-time warning with enable/disable instructions. Set `telemetry.enabled` to `false` or export `HARNESSTAP_TELEMETRY=0` to disable; set `telemetry.enabled` to `true` or `HARNESSTAP_TELEMETRY=1` to enable. Event names are documented in `docs/telemetry.md` (user-facing copy lives in `README.md` and `docs/`).

### Schema (logical tables)

**Target model** (single plugin table with optional `org_slug`, `catalog_slug`, composition attachments, dirty/frozen versioning, and `default_environment_id`):

- `plugins` — versioned capabilities (local or published identity); `dirty` and `frozen_at` track working-head edits and immutable cuts.
- `layer_working_snapshots` — payload captured when a dirty head diverges from its cut base (schema v23).
- `layer_resources` — ordered attachments on a plugin.
- `layer_publish_targets` — per-plugin publish allow list.
- `environments`, `environment_resources`, `environment_secret_refs` — named how-value bundles.
- `projects`, `project_layers` — tracked directories and applied plugins.
- `resources` — canonical configuration items (including `plugin_pin` and `plugin` composition resource types).
- `plugin_resources.harness_scope` — TEXT NOT NULL DEFAULT `all` (schema v33). Missing or `all` means every registered harness.
- `imported_snapshots`, `imported_snapshot_installs` — plugin/skill-package import install records.
- `harness_preferences`, `project_harnesses`, `snapshots`, `global_apply_snapshots`, `global_apply_snapshot_installs`, `schema_version`.
- `global_apply_snapshots.state` — JSON blob of live `disk_files` / `absent_paths` (schema v36). v35 remains `migrateNonSemverPluginVersions`.

**Current schema version:** **38**. v37 adds `plugin_data_dirs` (ownership for `~/.harnesstap/plugin-data/<plugin>`). v38 adds `author_json`, `homepage`, `repository`, `license`, and `opaque_extensions` on `plugins`, plus `plugin_opaque_files` for vendor namespace trees. Fresh databases bootstrap at v22 DDL then apply later migrations. Databases older than v22 cannot upgrade in place — export with `ht migrate export`, remove the old DB, then `ht migrate import`.

**Global apply snapshots:** each `profile use` / `profile switch` / successful `ht use` records a `global_apply_snapshots` row plus per-harness file maps in `global_apply_snapshot_installs`. `state` holds on-disk bytes for undo; generated `platform_files` stay available for drift. Project-bound `snapshots` remain separate.

### Project tracking

Project identity uses a normalized git `origin` remote. `history`, `status --check`, `harness project set`, and `harness project status` require a git-backed project.

During `scan`, `apply`, and `mirror`, HarnessTap reads `origin`, normalizes it, and uses it as the durable key. The last known local path is stored for convenience.

### Snapshot behavior

Snapshots are created during `apply` and `mirror` when the target has a git origin. A snapshot stores live on-disk bytes and absent managed paths for undo, plus generated platform files for drift. `revert` restores those live bytes and removes unmodified apply-added files. `status --check` compares generated files from the latest snapshot to the working tree.

## Canonical model

### Resource types

`instruction`, `skill`, `rule`, `mcp_server`, `permission`, `hook`, `agent`, `command`, `env_var`, `model_config`, `plugin_pin`, `plugin`.

Metadata varies by type. See [Unified composition model](#unified-composition-model).

### Environment model

An environment has a unique `name`, description, ordered **environment values** (`env_var`, `model_config`, `permission` resources linked via `environment_resources`), and optional `environment_secret_refs` (`keychain`, `env`, or `file`). Secret values are not stored in migrate archives or plugin exports.

### Environment from project

**Environment from project** creates or updates an environment from the current state of a project. It is distinct from **apply snapshots** stored during `apply` / `mirror`.

Use `environment create <name> --from-project <path>` to create from a project, or add `--refresh` to update an existing environment.

Project import stores only environment values **required by the plugin stack in scope** — not the full machine environment:

1. Resolve scope: `--from-project <path>` (required), `--plugins` (default: project's last-applied configured plugins).
2. Compute requirements from plugin `needs[]`, MCP `env` keys, and (by default) agent model metadata in the merged stack.
3. Read values from project harness files first, then matching plugin/resource rows, then `process.env[key]` for missing keys only.
4. Store non-secrets as `env_var` / `model_config` environment values; store likely secrets as secret references (`provider: env`), never literal secret values.
5. Missing required keys: warn and continue by default; `--strict` exits non-zero.

Permissions are included only with `--include-permissions`.

`environment create --from-plugin` seeds an environment from configured plugin requirements without scanning a project; `--bind` sets the new environment as the configured plugin default.

### Plugin model

A **plugin** is the primary composable unit.

**Body:**

- Ordered context-side **resources** (instructions, skills, rules, MCP servers, hooks, agents, commands). Each `plugin_resources` row may store `harness_scope`: the sentinel `all` (default; missing on older profiles too) or a JSON list of harness slugs. Apply writes that resource only to scoped harnesses. Checking every registered harness normalizes back to `all`. Nested `plugin` refs AND the parent ref's scope with the child's own memberships. Resources captured from disk at `ht init` (and other home scans) are attached with origin-harness scope so the first apply does not copy them onto other harnesses. Resources added later from Library or a catalog keep `all` unless the user sets a subset.
- Composition attachments: **`plugin_pin`** refs (host marketplace/local) and **`plugin`** refs (other plugins, local or published).
- Optional Claude marketplace/plugin config and `needs[]` contract keys.
- Optional `default_environment_id` for environment cascade on apply.

**Identity:**

| Field | Local plugin | Published plugin |
| --- | --- | --- |
| `name` | required | required |
| `version` | required (semver) | required (immutable per publish) |
| `org_slug` | null | required |
| `catalog_slug` | null | required |
| `description`, `tags` | optional | optional |

**Behavior:**

- `apply` resolves and materializes one or more plugins (later plugins override earlier for matching `type:name` keys).
- Nested `plugin` refs expand depth-first; published refs resolve through catalog scope and semver constraints.
- Resource order is preserved during serialization.

**CLI selectors:** ULID; `name` (highest version / working head wins locally); `name@version`; `org/catalog/name@version` for published plugins.

**Version cuts and dirty heads:** Each plugin name has a **working head** — the latest editable version. Edits after a cut mark the head **dirty** without changing its semver (human lists show `1.2.0*`; JSON keeps `version` plus `dirty: true`). `plugin cut --version <semver>` freezes the current composition (copy-on-write) and advances a clean head. `plugin versions` lists retained cuts. `plugin rollback --to` restores a frozen snapshot onto the working head without changing semver. Frozen versions cannot be edited or cut again. At most `layerVersionHistoryLimit` versions are retained per name (default `10` in `config.jsonc`); oldest frozen rows prune on cut. `migrate export --plugin` and `plugin publish` refuse dirty heads; pass `--version` on `plugin publish` to cut and publish in one step.

**Implementation (SQLite v23):** composition and apply identity share one `plugins` row per capability version. `layer_resources` holds ordered attachments. Published identity uses `org_slug` / `catalog_slug` (empty strings for local plugins). Dirty/frozen metadata and `layer_working_snapshots` support cut history.

### Workspace model

The local workspace is the single SQLite library at `~/.harnesstap/harnesstap.db`. All plugins, resources, and environments live here. Share offline with `migrate export` / `import`.

## Agent harness model

Harness support splits between a registry and serializers. The registry declares capability flags and default project/global paths. Serializers implement scan, canonicalization, aliasing rules, and write behavior.

Not every host surface round-trips through apply or mirror. Static resources (skills, instructions, rules, MCP, commands, agents) bridge faithfully; hooks with install-time `${*_PLUGIN_ROOT}` paths, Claude Code **mods** (in-process `hooks.json` + JS/TS modules), OpenCode `.mjs` server plugins, pi extensions, runtime mode state, and host-specific statusline integrations do not. Registry metadata such as `skillEmission: instruction-only`, `hostPluginRuntimeModules`, and project `cursor_skill_mode` control how skills and host-plugin trees are re-emitted per harness. See [Portability limits](docs/portability-limits.md) for the full fidelity matrix, workarounds (`resource sync`, plugin pins, `mirror --reference`), and related scenarios 31–34.

### Host plugin runtime modules (Claude mods)

A Claude Code **mod** is a **host plugin** that registers in-process event handlers (typically `hooks/hooks.json` pointing at `hooks/register.js`), not a HarnessTap resource type. Settings-style hooks (command, HTTP, prompt) stay `hook` resources; the JS/TS module is extra pin payload.

`apply` / `harness sync` copy pin install trees through `emitHostPluginTrees`. Platforms with `hostPluginRuntimeModules: true` (Claude Code only) receive the full tree, including modules and Claude enablement files. Dual-write targets without the flag (Cursor today) still get portable files from the same pin — skills, commands, agents, MCP, manifests, and declarative hook entries — and omit runtime modules plus any `hooks.json` pointers that would dangle. Skipping a module emits a `surface_warnings` entry. Pins with no modules are unchanged.

Composition of mod modules into library resources is out of scope; pin fidelity is the supported path. When another harness documents the same `hooks.json` + module layout, turn `hostPluginRuntimeModules` on for that platform.

### Native serializers

Dedicated serializers exist for `claude-code`, `codex`, `cursor`, `goose`, `opencode`, `github-copilot`, `copilot-cli`, `gemini-cli`, `grok-build`, `deepseek-harness`, `muse-code`, `minimax-code`, and `hermes-agent`. Remaining registered harnesses use the generic serializer. Native OpenCode skill scan includes `.agents/skills/` and `.claude/skills/` (and the matching home trees) in addition to `.opencode/skills/`; apply still writes the native OpenCode skill directory only. `harness sync` writes Cursor/Claude **plugin** skills into `.agents/skills/` so OpenCode can load them without a native plugin root. Apply to Cursor and Claude Code does not also write those marketplace-plugin skills as standalone `skills/` directories when the host plugin is installed. Grok Build follows the same pattern for `.claude/skills/` alongside existing `.agents/skills/` discovery.

### Generic serializer

Other registered harnesses use the generic serializer with registry-declared paths.

### Registered harnesses

`harness list` is the executable source of truth (**45** harness IDs at time of writing). `harness list --supported` filters to the thirteen native serializers. `harness status` and `harness project status` report the registered harness set. See [docs/supported-harnesses.md](docs/supported-harnesses.md) for the full capability matrix.

## Scan, apply, import, and sync behavior

The CLI favors deterministic file I/O over merge-heavy workflows.

### Scan

`scan` detects harnesses by declared project paths, reads resources through serializers, and deduplicates within a run before upserting into SQLite (`origin_kind=local_snapshot`). Claude Code local-scope MCP (`projects[<absPath>].mcpServers` in `~/.claude.json`) is inventoried with source `~/.claude.json#local:<absPath>` and is never applied to project `.mcp.json` or user-scope `mcpServers`.

**Shared instruction canonicalization:** when multiple AGENTS-based platforms share one `AGENTS.md`, the scanner imports a single canonical instruction instead of per-platform `*-instructions` synthetic names. Rescans remove stale synthetic duplicates when content matches.

**`.harnesstapignore`:** gitignore-style patterns at the project root exclude paths from scan and `plugin from-project`. Applies to project-derived flows only (not home-default discovery during `init`).

**Plugin sources:** scanning a plugin root (`.cursor-plugin/plugin.json`, `.claude-plugin/plugin.json`, `.codex-plugin/plugin.json`, `.github/plugin/plugin.json`, Goose Open Plugins manifests) or marketplace manifest snapshots plugin content into canonical resources. Host cache version directories (`~/.claude/plugins/cache/<marketplace>/<plugin>/<version>` and the Cursor equivalent) are valid plugin roots even when they have no `plugin.json` — official Claude LSP plugins such as `gopls-lsp` store metadata in the marketplace catalog and copy only LICENSE/README into the cache. Name and version come from that path; a nested `plugins/<name>` tree is used when the cache dir is a marketplace checkout. `--global` installs into each configured harness's global paths; `--harness` limits targets.

**Dual-mode repos:** when a project has both harness files and a plugin manifest, `scan` automatically merges harness scan with plugin-source import. `plugin from-project` always uses the merged scan.

**Symlinked `AGENTS.md`:** platform detection ignores a **symlinked** `AGENTS.md` (for example a link to `CLAUDE.md`) so that layout does not register a spurious AGENTS-based harness.

**`CLAUDE.md` vs `AGENTS.md` on sync:** Claude Code 2.1.277+ reads `AGENTS.md` only when no `CLAUDE.md` / `.claude/CLAUDE.md` / `CLAUDE.local.md` exists in the working directory or above (default `claude-md-or-agents-md`). If both files exist, Claude reads `CLAUDE.md` and ignores `AGENTS.md`. OpenCode is the reverse: it reads `AGENTS.md` and ignores `CLAUDE.md` when `AGENTS.md` is present. `harness sync` therefore keeps **one canonical `AGENTS.md`** when both files would hold the same text, and makes `CLAUDE.md` a **symlink** to it (default). Claude still sees a `CLAUDE.md` path (so it does not also load `AGENTS.md`); OpenCode reads the real `AGENTS.md`. `copy` writes independent files. `clone` uses copy-on-write (`COPYFILE_FICLONE`) and falls back to copy. Different bodies stay as two files.

When one supported harness already exists in a project, it is the default registered set for that project.

### `add`

`ht add <source>` installs skills from a remote GitHub repo, Git URL, or local skill-package directory. It discovers skills recursively, imports the full package into the library under a source namespace, installs a selected subset to the hub (`~/.agents/skills/` globally or `{project}/.agents/skills/` for project scope) with fan-out symlinks to target harnesses, and optionally creates or attaches a plugin with namespaced skill refs (`skill:{name}@{namespace}`). Use `--list` to discover only, `--dry-run` to preview, and `--create-plugin` / `--plugin` to bridge into apply workflows.

### Apply

`apply` accepts plugin selectors, bundle files, or bundle URLs. Later plugins override earlier ones for matching `type:name` resources, Claude config entries, and plugin refs. Environment cascade merges home and per-plugin default fragments before serialization.

`plugin` composition resources expand depth-first with cycle detection.

Plugin resources with `never_synced` or `stale` status warn by default; pass `--sync-plugins` to refresh before materialize.

Agent Plugins MCP servers keep `${PLUGIN_ROOT}` and `${PLUGIN_DATA}` in the library. Import copies the package to `~/.harnesstap/cache/agent-plugins/<plugin>/<version>/` and records a hash for each file it writes. Apply expands those variables to the installed package directory for an import, a marketplace pin, a git import, and a local install tree. It resolves a `./` command against that directory as one token (a space in the path is not a second argument), and writes `cwd` for Claude Code, Codex, Copilot, and Grok. Host configs include the POSIX command server on Linux and macOS, and the Windows `.cmd` server on Windows. Cursor does not store `cwd`. The command path is absolute and apply warns. Unowned files in the install directory are left in place. Owned replacements and removals are backed up.

When generated files already exist, `apply` uses `--on-conflict replace|skip|prompt|cancel` (default: `prompt` when interactive). Non-interactive apply still falls back to `replace` today; the DS-6 default is `cancel`. Old values `overwrite`, `ignore`, and `fail` remain aliases for one release. Project apply settles every conflict across all harnesses before it writes a file, so a cancelled apply leaves files, `apm.lock.yaml` and ownership records untouched. Harnesses that read the same instructions file (`AGENTS.md`) get one combined file, each distinct slice once in harness order, and a repeated apply with no input change writes nothing, including `apm.lock.yaml`, which keeps its `generated_at`.

Compile and apply both run `generateFiles`, which omits a resource from a harness serializer when that resource's `harness_scope` is a subset that does not include the harness.

Desktop profile inventory (Active and Inactive rows) can set per-resource harness scope. Default is All. Toggles apply live and mark the profile dirty; the sidebar Apply writes the scoped files. Shared native folders (same emit path for a resource type) share one checkbox. Closing the picker with zero harnesses restores the previous selection.

### Global profile apply

`profile use` (and `profile switch`, `ht use`) applies merged profile plugin resources to **machine home** harness paths (e.g. `~/.claude/`, `~/.codex/`). Flow:

1. Resolve profile plugin by selector; require `tags` includes `profile` (or resolve from project config for `ht use`).
2. `mergeLayersForApply` for the profile plugin plus transitive `plugin` refs (auto-pull missing published refs unless `--no-pull`).
3. Resolve harness targets from global `harness_preferences` when `--harness` is omitted.
4. `resolveEnvironmentCascadeForApply` with `projectRoot: homedir()`, configured plugin IDs from the merged stack.
5. `preparePluginPinsForApply` at global/home scope.
6. `applyToGlobal` with conflict policy; record `global_apply_snapshots`. Claude `.claude/settings.json` is merged, not replaced: profile-managed `permissions` / `hooks` overlay, `env` keys merge, unrelated top-level settings stay. The file is never removed as a stale whole-file stack item. Skill `SKILL.md` writes merge extra live frontmatter keys and keep the live body when the generated snapshot is a subset of the live file.

Removals never delete user data implicitly. Apply and profile switch remove only files HarnessTap wrote, tracked by path and content hash. Ownership is only a materialization row whose `generated_hash` still matches the file on disk. Skipping a write (including a SKILL.md live merge that leaves user bytes in place) must not rewrite that hash, so a later apply cannot treat the edited file as owned. A file whose current hash does not match what HarnessTap last wrote is never owned again until an apply actually writes it. Switch-back preview, the confirm dialog, and apply all report that file as kept (`Kept. You changed it.`), not as a write, and do not cancel. A kept file does not by itself leave the active profile not fully applied or out of sync. A file that existed before HarnessTap wrote it is recorded as preexisting and is never removed or overwritten. User-modified managed files and unmanaged files are skipped with a warning unless `--force-remove` is passed. Directories are removed only when empty after managed files are unlinked. Shared configs (`config.toml`, `opencode.json`, `mcp.json`, `hooks.json`, `settings.json`) and instruction files (`CLAUDE.md`, `AGENTS.md`, and other registry instruction paths) are never deleted as a whole file; profile switch removes only HarnessTap-managed keys or servers and keeps user keys and text. Apply overlays owned JSON and TOML keys in place: indentation, key order, JSONC comments, inline TOML tables, and a trailing newline stay when those keys are unchanged, and a semantically unchanged file is not rewritten. Every removal is copied into `~/.harnesstap/trash/<apply-id>/` and into the apply snapshot so restore can put the bytes back. Dry runs, apply output, and `/v1/profiles/apply-preview` list each planned removal in three groups: owned and unchanged (`Will remove`), owned but user-modified (`Kept. You changed it.`), and unmanaged (`Kept. Not made by HarnessTap.`). File changes preview and the Desktop confirm dialog use that same classifier (no second implementation). Those group labels are visible in the preview, not hover-only. Desktop Apply, switch, Overwrite with current setup, and inventory Remove confirm before deleting the last two groups (default Keep these files; secondary Remove them too, which sends `forceRemove`). The result toast is `Wrote N, removed M, kept K` with View snapshot, including when N and M are 0 and files were kept. `Everything is up to date` is only for a result with no writes, no removals, and no keeps.

`profile switch` wraps the same path and restores the previous active profile if apply fails. `environment use` (optionally `--local` for session scope) remains valid for env-only switches; prefer `profile use` when changing both stack and default environment.

For `apply`, when no `--harness` list is passed, platforms are detected from the target directory. If none are detected, the command warns and does not write files.

### Project sync

`mirror` rematerializes other registered harness outputs from one on-disk harness (`--from`, default first registered), preferring symlinks and falling back to copies. `--force-shift-reference` is a deprecated alias of `--from`. `--reference auto|disk|plugin|agents|main` selects the on-disk source; `auto` merges repo-root plugin skills when the source harness has instructions but no on-disk skills, and falls back to plugin-source then `AGENTS.md` instructions when that tree is empty. `main` is a deprecated alias of `disk`.

### Project drift

`status --check` loads the latest snapshot and reports added, modified, or deleted generated files.

### `resource sync`

For `type=plugin_pin` resources (stored as `resources.type=plugin`):

1. Resolve marketplace or local install path (including git-SHA cache directories such as `~/.claude/plugins/cache/<marketplace>/<plugin>/<sha>`, and Copilot CLI trees at `~/.copilot/installed-plugins/<marketplace>/<plugin>`). Prefer the exact origin ref in `installed_plugins.json` over catalog aliases. When a cache parent has several version directories and no install pointer, pick the newest semver.
2. Fetch or re-scan via `plugin-source-import`.
3. Update plugin metadata (`resolved_version`, `manifests`, `sync_status`). When the install path is a cache version directory (semver or git SHA), `resolved_version` is that directory name even if `plugin.json` disagrees. When `plugin.json` has no version and the directory is not a version id, `resolved_version` is the cache directory git SHA so the install can participate in composition.
4. Diff and upsert child resources in the plugin namespace.
5. On conflict, prompt on TTY or honor `--on-conflict replace|skip|prompt|cancel` (default `cancel` when non-interactive). `overwrite`, `ignore`, and `fail` remain aliases for one release.

Library plugin resource detail includes `current_version`, `advertised_version` (the highest source version: catalog `marketplace.json`, checkout `plugin.json` for path sources such as `./`, and git tags **Pull** fetched), `available_versions` (host cache directories plus those source versions), and `pull_unavailable_reason` (null when Pull can run). Desktop **Pull** (`POST /v1/library/resources/:selector/pull`) refreshes the marketplace checkout and lists every semver git tag on the plugin source (and the advertised catalog version). When `pull_unavailable_reason` is set, Desktop disables Pull and tooltips that reason (marketplace not installed, pin has no marketplace, or another existing source-unavailable message). When the catalog `source` is a relative path such as `./` (the plugin *is* the marketplace git repo, as with `superpowers@superpowers-marketplace`), Pull lists tags on the marketplace remote. **cursor-public** is HarnessTap's first-class Cursor public marketplace at `https://github.com/cursor/plugins` (root `.cursor-plugin/marketplace.json`, per-plugin relative `source` paths). Pull clones or fetches that git remote even when Cursor has not installed the marketplace locally, writes the checkout under the Claude host marketplace root, records it in Claude `known_marketplaces.json` so Claude Code can use the same `plugin@cursor-public` refs, and reads Cursor cache dirs (`~/.cursor/plugins/cache/`) as available versions. Other harnesses consume those trees via `ht harness sync`. Selectors may be a resource ULID or the pin `origin_ref` (`name@marketplace`). Desktop shows Version as a filterable combobox; helper **Marketplace lists X** uses that highest source version. Closed field and option labels mark tagged/marketplace semver `(release)` and git commit hashes `(git)` (12-character prefix; full SHA on hover). Versions from a tracked git branch (local path or remote repository) include the branch name (`1.0.0 (release, main)`); matching tags such as `v2.0.0` stay kind-only. Each `available_versions` row may include `git_ref` from the pulled source snapshot. Marketplace URL is a text link. `POST /v1/library/resources/:selector/version` with `{ version }` downloads that version into the host cache when it is missing, retargets the Claude `installed_plugins.json` record for that origin ref, and runs `resource sync` with overwrite. Nested Content files are not required on the detail payload: `include_contained=0` skips the tree walk, and `GET /v1/library/resources/:selector/files` returns `{ files, has_more }` with `limit` / `offset` (Desktop default `limit=20`). Walks skip `.git` and `node_modules` directories. Harnesses inventory **Pull all** (Plugins type heading) runs that pull for every listed plugin pin, then switches each pin to its advertised latest when it differs, and opens a **Plugin updates** report of plugin version lines (`name` `from → to` only; no nested resources), already current, and failed rows. Pulls run with bounded concurrency; one plugin failure does not abort the rest.

Home scan persists each host plugin pin as `type=plugin` keyed by name plus marketplace namespace, so `superpowers@claude-plugins-official` and `superpowers@superpowers-dev` are separate library rows. Desktop Library and Harnesses labels use the plugin name, and `name@marketplace` only when more than one pin shares that name. Claude inventory lists pins whose source is under `~/.claude/plugins/`. Cursor inventory lists `~/.cursor/plugins/local/` (HarnessTap-managed copies included; `.harnesstap-plugin.json` keeps `name@marketplace`), the newest version directory under `~/.cursor/plugins/cache/<marketplace>/<plugin>/<sha>`, `marketplaces/` checkouts, and `plugin-*` MCP folders. A `plugin-*` MCP folder uses the plugin ref from that folder's manifest or from the cache layout, and it is not listed again when that plugin is already in the cache. A cached plugin counts as installed even when Cursor has it turned off. Status does not read `state.vscdb` or the Cursor logs folder. A status-relevant write to `harnesstap.db`, from the sidecar or another process, is included in the next status. Adding a library resource that no profile uses does not refresh status. File stats of `harnesstap.db`, `-wal`, and `-shm` are not compared, and files under `~/.harnesstap` are not watched. Global Cursor apply writes plugin pins into `~/.cursor/plugins/local/<name>/` (or `<name>--<marketplace>/` when names collide) and replaces that directory. It does not write `~/.cursor/plugins/cache/`. A Cursor marketplace install of the same name is left in place. Project apply does not write the user-wide local folder. HarnessTap `host-plugin` package cache and Claude plugin cache are not Cursor plugins. Opening a Cursor harness plugin uses that Cursor install path. When Cursor Settings disable third-party Plugins, Skills, and other configs, Harnesses does not attach `~/.claude/` or `~/.agents/` as Cursor locations.

Orphans are removed only with `--prune`.

## Transport formats

Every portable artifact is an Agent Plugins package: a directory with a root `plugin.json`, a `.zip` of that directory, or a single `.ap.json` envelope of the same content. TOML is for local files only — environment documents and `.harnesstap/local.toml`. There is no second transport format.

Toolkit config (`~/.harnesstap/config.jsonc`) remains JSONC. The project manifest is `apm.yml` (OpenAPM YAML with first-class HarnessTap fields at the document root: `default_profile`, `environments`, `profiles`, `plugins`, `executables`). `environments.default` is the default/active environment name; other `environments` keys are named environments. Lockfiles use `apm.lock.yaml` (`lockfile_version: "1"`, APM dependency/MCP/file-hash fields including git identity `repo_url` / `resolved_commit` / `resolved_ref` / `constraint` / `virtual_path`, per-dep `exec_status` when the executable trust gate is on, plus root-level HT replay metadata: `root`, `resource_map_hash`, `environment` as the bound environment name, `plugins`). Packed bundles embed an enriched copy of that lockfile with `pack.bundle_files` (SHA-256 per packed file). User executable grants live under `executables.{allow,deny}` in `~/.harnesstap/config.jsonc`, not `~/.apm/config.json`.

### Agent Plugins package

`migrate export --plugin` writes an Agent Plugins 1.0 package directory by default (`plugin.json`, optional `skills/` and `mcp.json`, plus `com.harnesstap/` for HarnessTap-only material). A path ending in `.zip`, or `--archive`, writes that same tree as a zip and refuses to replace an existing directory. `mcp.json` uses the Agent Plugins 1.0.0 shape: `$schema` `https://agent-plugins.org/schemas/1.0.0/mcp.schema.json` and an explicit `type` per server (`stdio` for command servers, `streamable-http` for HTTP servers, `sse` when the server's connection type is SSE). Server data that shape cannot carry (env on an HTTP server, the reserved `PLUGIN_ROOT` / `PLUGIN_DATA` env names, a harness connection type, a server with neither command nor URL) goes to `com.harnesstap/mcp.toml`, and import merges it back. `ht pack` converts a source `.mcp.json` / `mcp.json` that is not already in that shape in the packed copy only. Pass `--single-file` for a `plugin.ap.json` envelope (`schema = urn:harnesstap:ap-package:v1`) whose `files` map is the same content. `.ap.json` is the HarnessTap envelope for HarnessTap and Cloud, not a second portable spec. Dirty heads cannot be exported. Cut first. `--vendor-extensions` also writes `com.github.copilot/` agents, commands, and hooks, and Codex hook settings under `extensions["com.openai"]`. Codex does not document agent or command paths in that namespace, so those resources are not copied there. Existing vendor files are left in place. The flag is off by default. A hook command that points at a file outside the package is copied into the package and rewritten to a relative path. A hook whose script cannot be read is omitted, with a warning. Human `migrate export` prints a path under the home directory as `~/...`. JSON output keeps the absolute path.

`ht pack` is the APM-aligned producer for a project that has `apm.yml`. It writes the same Agent Plugins 1.0 layout (`plugin.json` synthesized from `apm.yml` identity fields, plus `agents/` / `skills/` / `commands/` / `hooks/`, and embedded `apm.lock.yaml`). Default output is `build/<name>/`; `--archive` writes `build/<name>-<version>.zip`. `.apm/` wins over root primitive dirs (root sources are skipped with a warning). Dependency files are packed only from lockfile-attested `deployed_files`, never from `apm_modules`. Symlinks fail the pack. Critical hidden-Unicode findings fail the pack. There is no `--format apm` legacy layout.

HarnessTap-specific composition (dependencies, overrides, profile flag, needs, non-AP component pointers) lives under `extensions["com.harnesstap"]` and the `com.harnesstap/` directory — never as invented top-level `plugin.json` fields. Non-HarnessTap clients load skills and MCP servers and ignore the namespace.

`migrate export --resource` wraps one resource in a single-resource package. Standalone `migrate export --environment` is removed — environments are machine-local secret references and travel only inside a workspace archive.

Legacy `*.harnesstap.toml` / `*.environment.toml` transport files are rejected with a message naming the package form.

Consumers install a packed directory or zip with `ht apply <path>` (or `migrate import`). When `pack.bundle_files` is present, every listed file is rehashed; mismatch, extra, missing, or symlink fails closed before import. `plugin.json` and `apm.lock.yaml` are bundle metadata and are never materialized as harness files. Apply of any project compiles local `.apm/` primitives into harness directories, scans generated files for hidden Unicode (critical findings block unless `--force`), and verifies `local_deployed_file_hashes` on subsequent apply (fail closed on mismatch, extra, or missing unless `--update`). `apm-policy.yml` is evaluated before write. The executable trust gate is opt-in (`executables:` on the project or a non-empty policy block). `ht audit` is the on-demand / CI scanner (Unicode, lock hashes, policy, and `required-executable-untrusted`).

### Machine transfer archives

`migrate export --workspace` writes Agent Plugins packages and environment definitions inside a tar.gz archive with JSON metadata. `migrate import` restores them into the local workspace. Archives include harness preferences, config, and `active-profile.json` when present. Environment secret refs are preserved; secret values are not embedded. They do not include tracked project records, project snapshots, or cloud accounts.

Use `migrate export` / `import` for workspace, plugin, or resource sharing.

## HarnessTap Cloud

HarnessTap Cloud is the multiplayer control plane for **published plugins**. An **organization** owns **catalogs**; each catalog holds versioned plugins teams can search, review, and install. Offline workspace sharing uses `migrate`; catalogs are the default multiplayer distribution surface.

**Wire format:** Cloud publish and download use the Agent Plugins package envelope exclusively (`urn:harnesstap:ap-package:v1`) — the same `{ schema, files }` document `migrate export --single-file` produces. Publish and related plugin routes live under `/api/plugins`; version bytes are served from catalog `…/versions/:version/package`. Every request carries `X-HarnessTap-CLI-Version` and `X-HarnessTap-API-Version`; every response returns `X-HarnessTap-API-Version` and `X-HarnessTap-Minimum-CLI-Version`. A CLI below the floor receives `426` with an upgrade instruction. `plugin.json` `$schema` is the Agent Plugins 1.0.0 identifier `https://agent-plugins.org/schemas/1.0.0/plugin.schema.json` (known versions live in `src/services/agent-plugins/schema-registry.ts`). Catalog download (`plugin pull`, bare-name `apply`) defaults a missing or empty `$schema` to it. The legacy identifiers earlier HarnessTap builds wrote (`https://agentplugins.org/schema/v1/plugin.schema.json`, `https://agentplugins.org/schemas/v1/plugin.json`) are read as that identifier in memory; files on disk are not rewritten until an export. Any other `agent-plugins.org` schema version is rejected as unsupported. Authoring, package export, `ht pack`, and `plugin publish` still require and always emit the canonical `$schema`. `plugin publish` blocks when that `$schema` is not the 1.0.0 identifier or when `mcp.json` would be disabled by the spec loader. Skill renames, secret moves, and skipped MCP servers are warnings and block only with `plugin publish --strict`. `--vendor-extensions` on publish writes the same opt-in Copilot and Codex files as export. The envelope JSON Schema lives at `schemas/ap-package.v1.json`. Hidden `ht plugin validate-package <file>` checks a package the same way catalog import does; `--strict` applies publish rules. `harnessSync.nativeAgentPlugins` (default false) registers Agent Plugins packages for Codex and Copilot instead of the portable extract. Desktop library rows show a format badge beside the plugin name (Agent Plugins 1.0, Claude plugin, Cursor plugin, Codex plugin, Copilot plugin, Goose plugin, HarnessTap, or HarnessTap legacy), and none when the format is not known. Import notes are a status list, not an error, when skills or servers were skipped.

Authentication stores named accounts in `~/.harnesstap/cloud-accounts.json`. There is no `cloud-profiles.json` and no `--profile` flag — use `--account` on catalog and auth commands. Re-run `auth login` after upgrading from pre-account CLI builds.

- `auth login [account]` performs device authentication and saves a named cloud account.
- `auth status`, `auth orgs`, and `auth logout` manage accounts and active org context.
- `plugin list --search --remote`, `plugin pull`, and `plugin publish` use the selected cloud account (`--account`).
- `profile list --search` and `profile pull` filter or validate profile-tagged plugins (`tag=profile`).

Private GitHub marketplaces and git plugin sources use `github login` (or `HARNESSTAP_GITHUB_TOKEN` / `GH_TOKEN` / `GITHUB_TOKEN` / `gh auth token`). That session is not a Cloud account.

### Catalog scope

The CLI builds a **catalog scope** from:

| Source | Contents |
| --- | --- |
| Default catalog | Public plugins in the `harnesstap-cloud` org (always included) |
| Connected org | `plugin catalog connect org <slug>` — public plugins from that org |
| Connected plugin | `plugin catalog connect plugin <org/name>` — opt-in to one published plugin |
| Authenticated | Private and shared plugins in orgs the user belongs to |
| Registered publish catalogs | `plugin catalog register org/catalog` — also included in `plugin list` / `profile list` remote discovery (supplemental queries per registered org/catalog) |

`plugin list --remote`, `profile list --remote`, and `plugin list --search --remote` / `profile list --search --remote` query the union of catalog scope and registered catalogs (best-effort per source). Without `--remote`, those list commands read local state only. Configuration persists under `catalog` in `~/.harnesstap/config.jsonc`.

### Publish registry and bindings

Publish scope is separate from pull scope:

| Source | Contents |
| --- | --- |
| Registered catalog | `plugin catalog register org/catalog` — machine may publish to this destination |
| Per-plugin allow list | SQLite `layer_publish_targets`; empty = all registered catalogs |
| Effective targets | Allow list when non-empty, else all registered; always intersected with registry |

Configure bindings interactively with `plugin catalog` or in scripts with `plugin catalog bindings <plugin> --add org/catalog` (replace semantics).

### Publish and install

| Action | Requires | Result |
| --- | --- | --- |
| `plugin publish` | Registered catalogs (or explicit one-off `org/catalog`) | New immutable version per target under `org/catalog/name` |
| `plugin pull` | Selector in catalog scope (or explicit `org/catalog/name@version`) | Local import of the published bundle |
| Solo local work | Neither org nor catalog | Plugins exist only in local SQLite until published |

**Selectors:** Published plugins address as `org/catalog/name[@version]` on `/api/plugins` and the catalog package download routes. See [harnesstap-cloud SPEC](../harnesstap-cloud/SPEC.md).

Local integration behavior:

- Token refresh before remote calls; re-login guidance on refresh failure.
- No silent account/org switching during other commands.
- `plugin pull` fails on local name conflict instead of overwriting.

## Terminal demos (VHS)

Executable terminal demos supplement written scenarios in `docs/scenarios/`. Sources live under `docs/scenarios/vhs/tapes/`; rendered GIFs under `docs/scenarios/vhs/output/`. Regenerate with `bun run docs:vhs` (`scripts/generate-vhs-scenarios.sh`). Demos run against isolated fixture workspaces — not contributor home directories. VHS is not part of `bun run preflight`.

The primary walkthrough is a single adoption story (`init` → `scan` → `resource list` → `plugin list` → `apply` → `status`) embedded from the root README.

## Build, test, and release workflow

The project uses Bun for local dependency management, CI, and builds. Distribution of the CLI is through the npm registry. An optional Tauri desktop app lives under `apps/desktop/` (`bun run desktop:dev` / `desktop:build` / `desktop:install`); it is not part of the published npm package. Tagged GitHub releases attach unsigned macOS, Windows, and Linux installers for x64 and arm where GitHub-hosted runners can build them. Linux AppImage, deb, and rpm artifacts are built on Ubuntu 22.04 so glibc stays compatible with Ubuntu 22.04 / Debian 12. Release packaging builds deb and rpm first, then AppImage. CI extracts linuxdeploy without FUSE and shelters `ht-agent` by sidecar name so linuxdeploy does not ldd or patchelf it. The Linux job fails if no AppImage is produced. macOS jobs ad-hoc reseal `HarnessTap.app` after the Tauri bundle so Sealed Resources / CodeResources exist (no Developer ID); the DMG is recreated from that sealed app.

```bash
bun install
bun run lint
bun run typecheck
bun run test:run
bun run build
```

`bun run build` (`scripts/build-cli.sh`) compiles the CLI from `rust/app` for the current machine into `dist/native/ht-<platform>-<arch>` and copies the npm launcher `npm/bin.js` to `dist/bin.js`. The launcher is the only JavaScript in the published package: it starts the binary for the current platform and passes on its exit code and signals. The published package holds the macOS, Linux and Windows binaries for x64 and arm64, has no runtime dependencies and runs no install script; `prepublishOnly` (`scripts/check-npm-package.sh`) refuses to publish when one is missing or reports another version. The Linux binaries are linked statically against musl, and the Windows binaries link the C runtime statically. The package `engines` field is `>=22.12.0`. The agent sidecar used by desktop is built from `rust/agent-server-rs` with `bun run build:sidecar`; both binaries take their version from the root `package.json` at build time, and `ht-agent --version` prints it. CI builds and runs the compiled sidecar on Linux, macOS and Windows (`bun run check:compiled-sidecar`: `--version` plus a `/v1/health` handshake) so a bug that exists only in the compiled binary cannot ship. The desktop shell captures sidecar stdout/stderr into `ht-agent.log` in the app log directory and shows the last lines on the connect splash when the sidecar exits early. The splash headline is a short sentence. Those lines stay under Show details. `/v1/health` includes `home` (the user home directory) so Desktop can shorten paths outside `/home` and `/Users`.

## Known gaps and non-goals

- Remaining registered harnesses (beyond the ten dedicated serializers) use path-driven generic serialization.
- `migrate export --plugin` / `migrate import` operate on plugin TOML bundles; full workspace handoff uses archive paths (`.tar.gz`).
- HarnessTap does not host a plugin marketplace. CLI `marketplace` / `plugin search|add` browse configured marketplace URLs and pin plugins onto plugins; host install/ensure runs through providers when the target profile is active (or on apply/use). Cursor marketplace ensure uses `agent plugin marketplace add`; Cursor plugin install remains IDE / `/plugin` (no `agent plugin install`). Uninstall/disable remains out of scope.
- Desktop (`apps/desktop`) and `agent serve` / `ui` are engineering/control-plane surfaces; the published npm package remains the CLI.
- `ht compile` does not implement Microsoft APM's distributed per-directory `AGENTS.md` placement, `--watch`, `--global` compile, experimental targets (`grok-cloud`, `hermes`, `intellij`, …), signing, or SLSA. HarnessTap does not ship or invoke Microsoft's `apm` binary.
- MCP Registry install does not add a runtime sandbox, GitHub PAT auto-header injection, LSP, signing/SLSA, or VS Code / JetBrains / Windsurf / Kiro adapters HT does not already serialize. It does not walk `dependencies.apm` of fetched packages.
- Project profile config (`ht use`) applies selected stacks to **home** harness paths today — it does not replace `apply` for repository working-tree baselines.
