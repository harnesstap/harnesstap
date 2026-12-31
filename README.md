<div align="center">

<h1>
  <img src="docs/assets/harnesstap-lockup.svg" alt="HarnessTap" width="320" />
</h1>

**One setup. Every coding agent.**

Scan existing setup → store canonical resources → compose **plugins** → share offline or via catalog → materialize into any supported harness.

Use the **CLI** (`ht`) or **Desktop**. Both talk to the same local library at `~/.harnesstap`.

<br />

[![CI](https://github.com/harnesstap/harnesstap/actions/workflows/ci.yml/badge.svg)](https://github.com/harnesstap/harnesstap/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-harnesstap.com-0ea5e9)](https://harnesstap.com/docs)
[![License](https://img.shields.io/github/license/harnesstap/harnesstap)](LICENSE)
[![npm](https://img.shields.io/npm/v/harnesstap?color=cb3837&logo=npm&logoColor=white)](https://www.npmjs.com/package/harnesstap)
[![Node](https://img.shields.io/badge/node-%3E%3D22.12-339933?logo=node.js&logoColor=white)](https://nodejs.org)

<br />

[Docs](https://harnesstap.com/docs) · [Install](#install) · [Quick start](#quick-start) · [Desktop](#desktop) · [Demo](#demo) · [Supported harnesses](docs/supported-harnesses.md) · [CLI reference](docs/cli/command-reference.md)

<br />

![HarnessTap feature map](docs/assets/harnesstap-features.svg)

</div>

---

## Table of contents

- [Features](#features)
- [Install](#install)
- [Quick start](#quick-start)
- [Desktop](#desktop)
- [Demo](#demo)
- [Concept model](#concept-model)
- [Catalog and Cloud](#catalog-and-cloud)
- [Supported harnesses](#supported-harnesses)
- [Where data lives](#where-data-lives)
- [Next steps](#next-steps)

---

## Features

`harnesstap` keeps assistant configuration in one place and writes the files each harness expects.

| Capability | What it does |
| --- | --- |
| **Scan & import** | Detect Claude Code, Codex, Cursor, Copilot, Goose, and other project or home layouts |
| **Canonical library** | Store imported configuration as resources in local SQLite |
| **Plugins** | Group resources into versioned plugins with dependencies and environments |
| **Profiles** | Switch a machine-wide setup (`ht profile use work` or `ht work`) |
| **Multi-harness apply** | Materialize a plugin to a project or to home paths, with environment cascade |
| **Snapshots & drift** | Snapshot tracked projects before apply, inspect drift, revert when needed |
| **Cloud catalog** | Search, pull, and publish shared plugins through HarnessTap Cloud |
| **Machine transfer** | Export the local library and harness preferences for another machine |
| **Desktop** | Browse plugins, profiles, and apply from a local app that shares the CLI library |

**45 harnesses** are registered today. Native serializers: Claude Code, Cursor, Codex, Goose, OpenCode, GitHub Copilot, Copilot CLI, Gemini CLI, Grok Build, DeepSeek Harness, Muse Code, MiniMax Code, Hermes Agent. The rest use a path-driven serializer. Full matrix: [Supported harnesses](docs/supported-harnesses.md).

---

## Install

**Requirements:** Node.js 22.12+ or 24 to run the published CLI.

### Recommended: npx (no global install)

```bash
npx harnesstap@latest init
```

### Homebrew (macOS and Linux)

```bash
brew install harnesstap/tap/harnesstap
ht init
```

The formula installs the npm package on Homebrew's `node@24`, so you do not need your own Node.js. Upgrade with `brew upgrade harnesstap`; the CLI update notice suggests that command for Homebrew installs.

### npm global

```bash
npm install -g harnesstap
ht init
```

`ht` is shorthand for `harnesstap`.

<details>
<summary><strong>Bun</strong> (alternative)</summary>

```bash
bun install -g harnesstap
ht init
```

Or without a global install: `bun x harnesstap@latest init`.

</details>

<details>
<summary><strong>Install from source</strong></summary>

You need Bun and a Rust toolchain.

```bash
git clone https://github.com/harnesstap/harnesstap.git
cd harnesstap
bun install
bun run link
ht init
```

`bun run link` builds the CLI and registers `harnesstap` and `ht`. If your shell cannot find them, add Bun's global bin directory to `PATH`:

```bash
export PATH="$HOME/.bun/bin:$PATH"
```

</details>

`ht` is a native binary for macOS, Linux and Windows, on x64 and arm64. The npm package starts it with Node.js 22.12 or newer.

---

## Quick start

Two common paths: adopt an existing repo, or switch your **home** harness setup with a profile.

### Project: onboard from `apm.yml`

```bash
ht install
```

Default onboarding in a repo that already has `apm.yml`. Same loop as `ht apply` with no plugin selector. Registry identities in `dependencies.mcp` (for example `io.github.github/github-mcp-server`) resolve from the official MCP Registry into the same native MCP files HT already emits. Pin `targets:` so install/compile do not follow whichever tool folders exist on the current machine. Preview with `ht targets`; `ht compile` is the same apply-from-manifest loop under a named entry. Commit `apm.lock.yaml` plus the generated harness output (`.claude/`, `.cursor/`, `AGENTS.md`, and so on). See [Install a project](docs/cli/use/install.md).

### Project: scan and apply

```bash
ht init --harnesses codex,claude-code,cursor
ht scan .
ht resource list
ht apply engineering-foundation --project .
ht status .
```

`ht apply engineering-foundation` resolves the public catalog when the plugin is not already local. Apply stores a snapshot first, in a git repository or any other folder (no remote needed); restore with `ht revert`.

### Machine: profile switch

```bash
ht init --harnesses claude-code,cursor,codex
ht profile use "global default"
# after you compose a `work` profile:
ht work
```

`init` seeds a `global default` profile plugin. It does **not** write home harness files until you run `profile use` (or the `ht <name>` shorthand; `ht default` still resolves to `global default`).

More install and follow-up recipes: [Getting started](docs/cli/getting-started.md).

---

## Desktop

HarnessTap Desktop is a local app for the same library the CLI uses. Browse plugins and profiles, preview conflicts, and apply without leaving the GUI.

It is **not** in the npm package. Download installers from [GitHub Releases](https://github.com/harnesstap/harnesstap/releases):

- **macOS:** `.dmg` for Apple Silicon (`aarch64`) and Intel (`x64`)
- **Windows:** NSIS (`.exe`) and MSI for x64 and arm64
- **Linux:** `.AppImage`, `.deb`, and `.rpm` for x64 and arm64 (built on Ubuntu 22.04 so glibc stays compatible with Ubuntu 22.04 / Debian 12). GitHub Releases attach all three; the Linux job fails if AppImage is missing.

Builds are unsigned (no Apple notarization, Windows Authenticode, or Linux package signing). macOS DMGs are ad-hoc resealed so Gatekeeper does not treat a quarantined app as damaged; you may still need **Open Anyway** under System Settings → Privacy & Security. Windows SmartScreen may warn on first launch.

The CLI prints a one-time notice when a newer published version exists (cached daily in `~/.harnesstap/update-check.json`). npm installs follow npm `harnesstap`; other installs follow GitHub Releases. Desktop shows an update icon and can download the matching GitHub installer for your OS/arch.

To build from this repo:

```bash
bun run desktop:dev      # development
bun run desktop:build    # packaged app under apps/desktop/src-tauri/target/release/bundle/
bun run desktop:install  # build + install HarnessTap.app into /Applications
```

Details, sidecar notes, and e2e: [apps/desktop/README.md](apps/desktop/README.md).

The apply footer counts files that will be written or removed. Kept rows are not included.

On macOS you can also install Desktop with Homebrew:

```bash
brew install --cask harnesstap/tap/harnesstap-desktop
```

The cask installs the same unsigned DMG, so the first launch still needs **Open Anyway** under System Settings > Privacy & Security.

Each GitHub Release includes a `SHA256SUMS` file for the Desktop installers. Each installer and that checksums file has a build provenance attestation. After you download an installer and `SHA256SUMS`, verify the digest and the attestation:

```bash
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify <file> -R harnesstap/harnesstap
```

Library lists skills found in Codync, labelled Codync. Add to profile copies the skill into the library and onto the profile you pick. HarnessTap reads Codync's skill folder and does not write it.

On macOS, Windows and the Linux AppImage, Desktop updates itself: open **Update available** and choose **Update and restart**. It installs only updates signed with the HarnessTap updater key. `.deb` and `.rpm` installs take the new package from GitHub Releases. The `ht` CLI upgrades separately, with `brew upgrade harnesstap` or npm.

---

## Demo

Initialise HarnessTap, scan an existing repository, browse catalog plugins, apply one, and confirm the final state, all in about a minute.

[![Existing repo adoption walkthrough](docs/scenarios/vhs/output/01-existing-repo-adoption.gif)](docs/scenarios/vhs/walkthroughs/01-existing-repo-adoption.md)

[Full walkthrough →](docs/scenarios/vhs/walkthroughs/01-existing-repo-adoption.md)

```bash
ht init --harnesses codex,claude-code,cursor
ht scan .                    # detect existing resources
ht resource list             # review discovered resources
ht plugin list --search foundation --remote-only
ht apply engineering-foundation --project .
ht status .                  # confirm the final state
```

---

## Concept model

HarnessTap keeps one library of **resources**: skills, rules, MCP servers, hooks, agents, commands. You group them into **plugins**. `ht apply <plugin>` (project) or `ht profile use <plugin>` (home) resolves the dependency graph and writes harness files. When two plugins disagree, the one closest to what you applied wins; genuine ambiguity is an error you fix with an override. An **environment** fills in the values a plugin needs: model, permissions, tokens by reference. Secrets are never stored in a plugin.

| Concept | Role |
| --- | --- |
| **Resource** | Atomic instruction, skill, rule, MCP, hook, etc. |
| **Plugin** | Versioned package of resources, optional dependencies, and a `needs` contract |
| **Environment** | Named *how* values (and secret refs): prod, staging, personal |
| **Profile** | A plugin tagged for machine-wide switching (`ht work`, `profile use`) |
| **Workspace** | Local library at `~/.harnesstap` |

**Cascade (last wins):** nearer plugins override farther ones; `home env ◂ plugin default env` for environment values.

```mermaid
flowchart TB
  subgraph Sources[Configuration sources]
    Home[Home defaults]
    Repo[Existing project files]
    Cloud[HarnessTap Cloud plugins]
  end

  subgraph Library[Local HarnessTap library]
    Resources[Canonical resources in SQLite]
    Plugins[Plugins]
    Envs[Environments]
    Profiles[Profiles]
  end

  subgraph Surfaces[How you work]
    CLI[ht CLI]
    Desktop[Desktop app]
  end

  subgraph Targets[Materialized harnesses]
    Project[Project files]
    Global[Home harness paths]
  end

  Home --> Resources
  Repo --> Resources
  Cloud --> Plugins
  Resources --> Plugins
  Envs --> Plugins
  Plugins --> Profiles
  CLI --> Plugins
  Desktop --> Plugins
  Plugins --> Project
  Profiles --> Global
```

---

## Catalog and Cloud

Starter plugins such as `engineering-foundation` live in the **HarnessTap Cloud** public catalog: not inside the npm package. Bare names on `ht apply` resolve against that catalog (and any orgs you have connected).

```bash
ht plugin list --search foundation --remote-only
ht apply engineering-foundation
ht auth login
ht plugin pull acme/library
ht plugin catalog register acme/default
ht plugin publish my-setup
```

To opt out of anonymous public catalog lookups, set `catalog.publicCatalog: false` in `~/.harnesstap/config.jsonc` or export `HARNESSTAP_PUBLIC_CATALOG=0`.

CLI and Desktop can send anonymous product analytics (install, Cloud connect, plugin apply) to the HarnessTap EU PostHog project after you opt in. Desktop asks on first start. CLI prints a one-time warning with `HARNESSTAP_TELEMETRY=0` / `"telemetry": { "enabled": false }` disable instructions (and how to enable). Details: [Telemetry](docs/telemetry.md).

Auth, orgs, pull, and publish: [HarnessTap Cloud](docs/cli/cloud.md).

Private GitHub marketplaces: `ht github login`.

---

## Supported harnesses

```bash
ht harness list
ht harness list --supported    # native serializers only
ht harness set --harnesses claude-code,cursor,codex
```

See the full matrix (resource types, skill emission, plugin support, and paths) in **[Supported harnesses](docs/supported-harnesses.md)**.

Warp and Jules share the generic `.agents/skills/` / `AGENTS.md` layout with many other harnesses. A plain `~/.agents` directory is not evidence that either is installed.

| Harness | Distinctive markers |
| ------- | ------------------- |
| **warp** | `~/.warp` (home), `.warp/` (project) |
| **jules** | `~/.jules` or `~/JULES.md` (home), `JULES.md` (project) |

Skills and instructions still emit to the shared `.agents` paths when those harnesses are registered. Detection and apply targeting stay separate: global apply uses the registered set, not filesystem guesses.

---

## Where data lives

Operational state lives in `~/.harnesstap/harnesstap.db` (resources, plugins, environments, profiles, tracked projects, snapshots, harness preferences). Optional settings live in `~/.harnesstap/config.jsonc`. Cloud accounts: `~/.harnesstap/cloud-accounts.json`.

Override the base directory with `HARNESSTAP_HOME`.

Anonymous telemetry state (distinct id and first-run stamps) lives in `~/.harnesstap/telemetry-state.json`. See [Telemetry](docs/telemetry.md).

`ht init` also checks registered home folders (e.g. `~/.claude/`, `~/.codex/`) and imports supported resources it finds.

Move a library between machines with `ht migrate export` / `import`. Older databases that cannot upgrade in place still open read-only for export: see [machine migration](docs/scenarios/details/28-machine-migration.md).

GitHub session: `~/.harnesstap/github-session.json`.

---

## Next steps

| I want to... | Start here |
| --- | --- |
| Learn every command | [CLI reference](docs/cli/command-reference.md) |
| Compose, doctor, or diff plugins | [Plugin concepts](docs/cli/concepts/plugins.md) · `ht plugin doctor` · `ht plugin from-project` |
| Sync marketplace pins | `ht plugin edit my-setup --add plugin:formatter@my-marketplace --version "^2.1.0"` |
| Add a scanned skill | `ht plugin edit my-setup --add research-helper --type skill` |
| Check project drift | `ht status . --check` · `ht mirror .` |
| Contribute | [CONTRIBUTING.md](CONTRIBUTING.md) |
