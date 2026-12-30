# Contributing to harnesstap

Thank you for your interest in contributing to `harnesstap`! This document provides instructions for setting up your local development environment and the workflow for making changes.

## Development Requirements

- **Bun**: You need [Bun](https://bun.sh/) 1.3 or later to work on the repository (local development, CI, and builds).
- **Node.js**: The published CLI requires Node 22.12 or later (Node 24 is supported).

## Local Development

If you are developing the project locally, use Bun for package management and script execution.

```bash
# Install dependencies
bun install

# Run tests
bun run test:run

# Lint the codebase
bun run lint

# Type-check the codebase
bun run typecheck

# Build the project
bun run build
```

Common development commands:

| Command | Purpose |
| --- | --- |
| `bun run preflight` | CI-equivalent lint + typecheck + tests + build |
| `bun run desktop:check` | Desktop web-mode screenshots, visual compare, axe, reduced-motion, motion trace. CI (G8) runs this in `mcr.microsoft.com/playwright:v1.63.0-noble` on PRs that touch `apps/desktop/src/**` and nightly. Refresh baselines with `apps/desktop/scripts/update-visual-baselines.sh`. |
| `bun run test:run` | Run the full test suite with dot output |
| `bun run typecheck` | Type-check the Desktop UI |
| `bun run start -- <args>` | Build and run the Rust CLI from source |
| `bun run start:dist -- <args>` | Run the CLI built by `bun run build`, through its npm launcher |
| `bun run link` | Build and register global `ht` / `harnesstap` |
| `bun run unlink` | Remove the global link |
| `bun run lint:fix` | Apply Biome lint fixes |
| `bun run clean` | Remove the `dist/` build output |
| `bun run docs:vhs` | Rebuild recorded CLI VHS scenarios |

### Running the CLI Locally

The CLI is the Rust binary in `rust/app`. You need Rust 1.90 or later and a C compiler (SQLite is built from source). Either command compiles what changed, then runs it:

```bash
# Option 1: the start script defined in package.json
bun run start -- status .

# Option 2: cargo directly
cargo run --manifest-path rust/app/Cargo.toml -- apply <plugin-name> --project .
```

### Installing the current checkout globally

If you want to exercise the built CLI exactly as an installed global command,
build and link the current checkout:

```bash
bun install
bun run link
ht status .
```

Re-run `bun run link` after changes when you want the global `ht` /
`harnesstap` commands to pick up a fresh build. Bun installs global executables
in `~/.bun/bin`, so make sure that directory is on your `PATH` if the command
is still not found. Use `bun run unlink` to remove the global link.

### Catalog fresh apply

`scripts/check-catalog-fresh-apply.sh` applies every public catalog plugin in
its own temporary HOME. It needs the network and the live catalog. It is not a
required check.

Locally, from the repo root, after building `ht`:

```bash
cargo build --locked --manifest-path rust/app/Cargo.toml --target-dir rust/target
HOME="$(mktemp -d)" bash scripts/check-catalog-fresh-apply.sh "$PWD/rust/target/debug/ht"
```

To run the same check in GitHub Actions, dispatch the optional workflow
**Catalog fresh apply** (`.github/workflows/catalog-fresh-apply.yml`):

```bash
gh workflow run catalog-fresh-apply.yml --ref <branch>
```

GitHub only dispatches a workflow that already exists on the default branch.
After this workflow is on `main`, run it from Actions or with that command.

## Workflow

### Changelog entries

We use [Changie](https://changie.dev/) for semver and `CHANGELOG.md`. Do not edit `CHANGELOG.md` by hand; your changes will be overwritten on release.

Install Changie on your machine (see the [installation guide](https://changie.dev/guide/installation/)), then for each user-facing pull request:

```bash
changie new
git add .changes/unreleased/
```

Commit the generated fragment with your PR.

**Package version vs preset version:** `package.json` semver is the npm CLI release only. Preset, plugin, and bundle versions inside HarnessTap are unrelated.

**Pre-1.0 semver:** While the package is `0.x.y`, breaking changes bump the minor version and compatible changes bump the patch version, per [Semantic Versioning](https://semver.org/spec/v2.0.0.html) for initial development (`0.y.z`).

### README and published docs

`README.md` and `docs/cli/command-reference.md` (copied to the Cloud site by `scripts/sync-cloud-cli-docs.sh`) describe only the latest published release, in the present tense. Do not write version-gated notes ("Available from 1.3", "On 1.2, use ...", "coming in", "since 1.x", "new in"), and do not document a feature before it ships. If a PR changes what those files should say, put the text in `docs/unreleased-readme.md` instead. The format is at the top of that file: one `## <heading>` or `## <path>.md > <heading>` section per target, each starting with an `<!-- append -->`, `<!-- replace -->` or `<!-- insert-after -->` marker. The release flow folds it in.

The G7 guard (`bun run check:packaged-help`, plus the tests in `test/cli/packaged-help.test.ts`) fails on version-gated phrases in the README and `docs/`; on `ht` commands or flags in the README and the command reference that are missing from `scripts/released-cli-surface.json`, the checked-in snapshot of the published CLI; and on a malformed pending file (for example a section without a mode marker). Other `docs/` pages that render only on GitHub are not yet held to the command check.

### Harness docs sync (agent skills)

`.agents/skills/` holds agent skills that keep HarnessTap in step with the official docs of each supported harness. `.cursor/skills` and `.claude/skills` are symlinks to it, so Codex, Cursor, Claude Code, and other agents that read `.agents/skills/` all discover the same files. On Windows, clone with `git config core.symlinks true` (or use `.agents/skills/` directly).

- `harness-docs-<id>`: one per harness id in `apps/desktop/src/shared/platforms/registry.ts`. Lists the upstream docs, changelog, and schema URLs and the HarnessTap files that implement that harness.
- `harness-docs-sync`: runs all of them or a subset and merges the results into one gap report.

To run a sweep, ask your agent, for example: "Run the harness-docs-sync skill for all harnesses" or "Run harness-docs-sync for claude-code and cursor". The agent writes the report to `.harness-docs-sync/reports/` (gitignored) and updates `.agents/skills/harness-docs-sync/state.json` with the review date and the newest upstream version per harness, so the next run only looks at what changed. Commit the `state.json` update; do not commit reports. Backfill work goes in separate PRs.

When you add a harness to the registry, add a matching `harness-docs-<id>` skill (copy a sibling and update its sources and files) and a `state.json` entry.

### Release (maintainers)

1. Merge pending PRs that include `.changes/unreleased/` fragments.
2. Cut the release from the Actions tab: **Tag release** → **Run workflow** (branch `main`). Do not open a Release PR.
   - If `.changes/unreleased/` has fragments, Tag release runs `changie batch auto` (or `v0.1.0` for the first cut), `changie merge`, stamps CLI and Desktop together (root `package.json`, `apps/desktop/package.json`, `apps/desktop/src-tauri/tauri.conf.json`, `apps/desktop/src-tauri/Cargo.toml`, and `Cargo.lock` when needed), commits to `main` as github-actions[bot], then pushes `vX.Y.Z` if that tag is missing.
   - On the same cut, Tag release folds `docs/unreleased-readme.md` into `README.md` and any `docs/` page it targets, such as `docs/cli/command-reference.md` (`scripts/fold-unreleased-readme.ts`, which then empties the pending file) and regenerates `scripts/released-cli-surface.json` from the release commit (`scripts/snapshot-released-cli.ts --from-source`), and commits both with the version stamps. A pending section with no mode marker, or whose target does not match exactly one heading, fails the cut.
   - If the changelog is already batched and those versions already match, it only creates the missing tag.
   - If there is nothing to release, it skips (no empty tag). Dispatch is the explicit cut; merging feature work does not publish.
   - A rare manual `CHANGELOG.md` commit to `main` still runs Tag release and tags if needed.
3. **Release** (`release.yml`) runs after Tag release succeeds (`workflow_run`, because a `GITHUB_TOKEN` tag push does not trigger `on: push: tags`): lint/typecheck/sharded tests/build (same split as CI), `npm publish` via [trusted publishing](https://docs.npmjs.com/trusted-publishers/) (OIDC, no `NPM_TOKEN`), a GitHub release whose body comes from `.changes/vX.Y.Z.md`, and unsigned Desktop installers attached to that release (macOS DMG, Windows NSIS/MSI, Linux AppImage/deb/rpm built on Ubuntu 22.04, x64 and arm). macOS jobs reseal `HarnessTap.app` with an ad-hoc signature (`apps/desktop/scripts/reseal-macos-app.sh`) and recreate the DMG so Gatekeeper does not treat a quarantined unsigned bundle as damaged. Linux jobs build deb/rpm first, then AppImage (`APPIMAGE_EXTRACT_AND_RUN` / `NO_STRIP`; linuxdeploy is pre-extracted without FUSE and `ht-agent` is kept out of linuxdeploy's ldd scan by sidecar name). The Linux job fails if no `.AppImage` is produced. A human-pushed `v*` tag also triggers Release. Re-run **Release** from Actions (`workflow_dispatch`) to attach desktop assets to an existing tag.

After publish, the `verify-cli-surface` job in `release.yml` re-generates the snapshot from the package on npm (`bun scripts/snapshot-released-cli.ts --version vX.Y.Z --check`) and fails if it differs from the checked-in file. If it does, run `bun run snapshot:released-cli` (it reads the latest published version) and open a PR with the result.

After publish, the `homebrew-tap` job in `release.yml` (`.github/workflows/homebrew-tap.yml`) renders `Formula/harnesstap.rb` and `Casks/harnesstap-desktop.rb` for a stable `vX.Y.Z` release (`scripts/homebrew-tap.ts`) and pushes them to [harnesstap/homebrew-tap](https://github.com/harnesstap/homebrew-tap). It pushes with a short-lived token from the **HarnessTap Release Bot** GitHub App (repository variable `HOMEBREW_TAP_APP_CLIENT_ID`, secret `HOMEBREW_TAP_APP_PRIVATE_KEY`; the app is installed only on `homebrew-tap` with Contents read and write). Without them the job logs a notice and skips. It never downgrades the tap. To backfill or check the setup, run **Homebrew tap** from Actions (`gh workflow run homebrew-tap.yml -f tag=vX.Y.Z`).

To check that a release builds without publishing anything, run `gh workflow run release.yml --ref <branch> -f dry_run=true`. It builds the six `ht` binaries, installs the npm package, and builds the Desktop installers, which it keeps as workflow artifacts.

Desktop updates itself from `latest.json`, which `publish-release` writes and signs (`scripts/updater-manifest.ts`). The private key is the repository secret `TAURI_SIGNING_PRIVATE_KEY`, with `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` when the key has a password; its public half is `plugins.updater.pubkey` in `apps/desktop/src-tauri/tauri.conf.json`. A release fails before publishing anything when the two do not match. Create a pair with `cd apps/desktop && bun run tauri signer generate -w <path outside the repo>`, and keep a backup: installed apps accept only that key, so losing it means every user reinstalls by hand.

npm publish runs only in CI. The npm package's trusted publisher must point at workflow filename `release.yml` in `harnesstap/harnesstap`.

### Security

Report vulnerabilities privately — see [SECURITY.md](../SECURITY.md). Do not open public issues for security reports.

Local verification before a release:

```bash
bun run preflight
```

### Project Structure Notes

- The project uses Bun for local development, CI, and builds.
- The published package is intended for the npm registry.
- Contributor product spec: [`SPEC.md`](SPEC.md). User-facing docs: [`README.md`](README.md) and [`docs/`](docs/). Desktop UI language: [`apps/desktop/DESIGN.md`](apps/desktop/DESIGN.md).
