# Handoff

Start with `MAP.md` (goal, ADR index, units and their states, open questions), then
this file. Load the `rust-anything` skill and its `whole-app.md`
(https://github.com/erkamyaman/rust-anything, 5.0.1).

## Where the port stands (2026-12-15)

- Wave 0 and wave 1 (core engine) are merged, the harness serializers included. Tracking
  issue: #697.
- Wave 2 (CLI): `rust/cli-rs` answers the front end (parse, help, errors), the telemetry
  prologue and update notice, and these actions: `help`, `config`, `lock export`,
  `harness` (not `sync`), `targets`, `pack`, `approve`, `deny`, `policy explain`, `audit`,
  `resource list`/`show`/`delete`/`scope`, `scan`, `status` (untracked folders), `init`,
  the read-only `plugin` subcommands, `apply`/`install` up to plugin resolution, the local
  refusals of the writing subcommands, `compile`, `add` of a GitHub source (`--list`, clone
  failures, `--global`/`--project` installs with symlinks), the refusals of `migrate export`/`import`
  and `mirror`, `resource sync` on a library with no resources, `plugin create` (with
  `--from` a GitHub source: the clone, `--all`/`--skill`, `--dry-run`, the conflict policies and
  `--install` with symlinks), `profile create` without a source or `--use`, the refusals of `profile delete`,
  `history` (not the human table of a project with snapshots) and `plugin from-project` of a
  new plugin, and `apply`/`install`/`compile` from an `apm.yml` with `.apm/` primitives and
  inline MCP servers, `apply` of a published selector out of the catalog scope or of a
  plugin export path it cannot read, `pack --verbose`, the `profile stash` refusals before
  its capture and `environment show` of a name it does not find.
  `mcp` and `auth` network refusals (a bad port Node's fetch refuses, ADR-016), and on the same
  refusal `apply <name> --explain` and pulls of a published selector. `profile preview` of a
  missing or untagged profile and the workspace `migrate export` of an empty library.
  `mcp search`, `list` and `show` over real HTTP (#917): `cloud_rs::get_json` sends one GET and
  answers only a 2xx JSON body it can read; anything else goes back to the original, which sends
  the GET again (ADR-020, **proposed**, waiting for Christophe). No successful HTTPS request has
  been tested. The lookup of a bare plugin name in the catalog runs on it (#922): no match and
  ambiguous names are answered, one match goes back (the download is not wired).
  Projects whose folder has a git `origin` are answered, unless a path-keyed project is to be
  moved to it (#921, and `scan`, `status` and `mirror` in #923).
  Front-door replay on #917: 564/564, fallback 0.4% (2/564). This counts only the recorded, sandboxed
  runs: it does not cover real downloads and logins, prompts, most runs on a terminal, the
  preview of a tagged profile or the export of a library with content, which the original answers.
- Rust actions go in `cli-rs/src/actions/<group>.rs`. An action builds its whole output
  before any side effect; the front door then runs the ported telemetry prologue, prints
  and runs the ported update notice (ADR-019). Root help, commander help, `help` and the
  actions whose output is only `ui` status, kv and info lines (`config`, `pack`, `approve`,
  `deny`, `policy explain`, `audit`, the `apply`/`install` refusals) or tables (`targets`,
  the `config show` profile table, `resource list`, `harness list`, `init`, the read-only
  `plugin` subcommands, `resource show`, `delete` and `scope`, `environment` list, show and
  status, `profile list` and `show`, `marketplace list` and `show`) are answered in color on
  `ui-rs`, off a terminal, and so are `help scenario`, `harness set`, `status` and `project`,
  `status` and `scan`; the other colored action output still goes to the original.
- Wave 3 (sidecar): `rust/agent-rs` answers `OPTIONS`, health, environments, `GET` and
  `PUT /v1/harness`, harness inventory, `POST /v1/harness/sync` (partial), profiles (list,
  detail, `PATCH`, rename, composed create and preview, add, add-all and commit resource), stash, telemetry, marketplaces (`GET`; `POST`, detect, branches and plugins up to their
  local and network hand-backs), library plugins,
  resources (list and create), resource directories, resource detail, files and delete plan,
  `POST /v1/migrate/detect-import-scope`, `POST /v1/bootstrap`, `POST /v1/migrate/export`
  (partial), `GET /v1/status` (partial: a missing or untagged active profile) and the
  `POST /v1/open-path` refusals, `GET /v1/cloud/auth`, `GET /v1/github/auth` and their
  logouts, and the cloud profile browse and pull up to the 401 of a signed-out user. Of the 23
  parity groups (`src/agent/parity-handlers/*.ts`, tried when the main chain answers 404), 8 are
  ported: `notifications`, `settings-updates`, `profile-default-env`, `approve` (with `deny`),
  `marketplace-remove` and `profile-delete` (#919), `project-config`, and `project-history` in
  part (#920: the history and the reverts' refusals), plus `GET /v1/environments`. The rest of
  `src/agent/routes.ts` and the other 15 groups still go to the original. No Rust server binds yet.
- Global profile apply, not called yet: the removal of what a profile leaves behind (#924) and
  the dry run (#927), both in `rust/serializers-rs`.
- Package import, not called yet: `rust/apm-bundle-rs` reads a downloaded package (#925) and
  writes it to the library (#926). It is stricter than the original on purpose (ADR-021):
  a resource name that leaves its folder, an MCP server that does not validate or a link out of the
  package is refused. Never turn such a refusal into a hand-back, the original would
  accept the package.
- Wave 4 (cutover): not started; v2.0 only on Christophe's go.
  Gates: the switch registry (#846), a Rust pending device login store with cloud and
  GitHub login, poll and cancel ported, before the auth status and logout routes (#883) serve
  live traffic, and the status read cache. Two wait for Christophe: ADR-020, and whether
  `GET /v1/project/history` and `GET /v1/status` should ask for the token (the original does
  not, and Rust does the same for now).
- `PORT_MAP.md` lists only the units gated with `rust-anything` in wave 0. The plain
  crates (most of the port) are tracked in `MAP.md`, which is the source of truth.

## Before you run anything

- Replay: use the commands in `MAP.md` under "Record and replay". Build the front door
  with `HT_RELEASE=1`, hard-link it as `harnesstap` (ADR-018), and replay through
  `run-sandboxed.sh` with `SHELL` unset and `TMPDIR=/tmp`, or the `init` cases differ.
- `bun run build` regenerates `src/generated/scenarios.ts`; restore it afterwards.
  `cli-rs/tests/dump-tree.ts` takes the scenarios the way the build does.
- Re-run `env -u NO_COLOR FORCE_COLOR=3 bun rust/cli-rs/tests/dump-tree.ts` and
  `node rust/cli-rs/tests/make-fixtures.mjs` (and its `--colored-only` run, on Linux in
  Docker) whenever a command, option, help entry or
  scenario changes. Colored action output is recorded by `make-fixtures.mjs
  --colored-projects-only`, `--colored-scenarios-only` and `--colored-harness-only`, and
  by each other recorder's `--colored-only` mode (recipe in their headers).
- Some crate tests fail on macOS and pass on Linux CI: names that differ only by case
  (`apm-rs`, `lockfile-rs`, `harness-rs`), `/var` and `/tmp` resolving to `/private/...`
  (`agent-rs`, `fs-layer-rs`, `serializers-rs`), a non-UTF-8 file name (`host-plugins-rs`)
  and the `init` table width with a longer HOME (`cli-rs`). Use Linux CI as the gate.
- Rust CI (`.github/workflows/rust-ci.yml`) runs fmt, clippy on 1.90, the tests and the
  replay on every pull request that touches `rust/`. `rust-check` and `rust-replay` are
  required by `main-ci-required`; the work runs in `rust-lint`, the `rust-test` shards and `rust-replay-run`
  (`.github/scripts/rust-ci.sh` splits the tests).
- `cli-rs` fixture tests write to fixed `/tmp/ht-cli-*-rs` folders: run one `cli-rs` test
  suite at a time.

## Next

1. Colored action output on `ui-rs` (root, commander and `help` output, the `ui` line
   actions, the table actions, `help scenario`, `harness`, `status`, `scan`, `profile`,
   `marketplace` and human `resource delete` and `scope` are done), one slice per pull request:
   the `ui.danger` "Plugin not found" of `plugin publish`, `fork` and `rollback`
   (`Printed::ui` in `plugin.rs`) and the `→ project` line of `apply` (`apply.rs`).
   Text other than printable ASCII in a table could be answered once fixtures prove `ui-rs` measures it like cli-table3 (the
   `unicode` runs of `resource list` and `config show` are recorded plain and colored).
   `themed_output_is_plain` in `cli-rs/src/lib.rs` can go with the last of them. Then colored
   runs on a terminal (recorded through util-linux `script`, as `make-fixtures.mjs
   --colored-only` does). Record each like `make-plugin-fixtures.mjs --colored-only` (or
   `make-fixtures.mjs --colored-projects-only` for project runs).
2. The 2 cases still in the fallback: `apply` of a URL (refused through the sandbox proxy
   only: answer it once `apply` fetches URLs, not from the proxy setting, see #892) and
   `apply` of an `apm.yml` that is not valid YAML (the `yaml` package's message and code
   frame, which `yaml-rs` does not reproduce). Then the catalog package download (plugin and
   profile pull, `apply <name>`), on the package import above.
3. Then the hand-backs inside answered groups (`environment`, `profile`, `plugin` writes,
   `marketplace`, `harness sync`, `environment show --plugin`), one group per pull request.
4. The sidecar routes not ported at all: `POST /v1/switch` with its events and cancel,
   cloud profiles and pull for a signed-in user, the cloud and GitHub device logins (login, poll and cancel, with
   the pending login the sidecar keeps in memory). Then the 17 partial routes past their
   hand-backs (`POST /v1/recovery/run`, `POST /v1/open-path` past its refusals (it starts
   the OS opener), migrate import, `GET /v1/discover/search` and marketplace plugins past
   stored catalogs, marketplace reachability, add, add-all and commit resource on profiles that
   track an MCP server, home and project profile create past
   the name checks, marketplace adds, detect, branches and plugins, harness sync, migrate
   export of a plugin, a resource or a library with plugins or environments, file diff,
   restore file, stash writes, apply preview, `GET /v1/status`), then the 15 parity groups left,
   the local ones first (`resolve-order`), and the reverts that run. The
   stash 409 "switch in progress" and `GET /v1/status`'s `switching` (with its yellow
   `switching` panel) read the switch registry the sidecar keeps in memory (#846): Rust answers
   status as if no switch ran, so the Rust server needs its own registry before the cutover.
   Same kind of gate: the status read cache (`withStatusReadCache` in
   `status-read-cache.ts`) lives in the sidecar's memory. After a watched harness path
   changes, the original answers the cached payload with `refreshing: true` while it reads
   again; Rust always reads fresh and answers `refreshing: false`.
   Cutover gate, same kind: the cloud
   and GitHub device logins keep their pending login in the sidecar's memory, which
   `GET /v1/cloud/auth` and `GET /v1/github/auth` report as `pendingLogin` and both logouts
   clear (#883). Rust cannot see it, so before those four routes serve live traffic the Rust
   server needs its own pending store and login, poll and cancel must be ported to it (a hard wave 4 gate).
   Profiles that stack other plugins are answered by remove-resource and the library resource detail (`collect_profile_plugin_ids`);
   profile status (`detectGlobalProfileStatus`; `GET /v1/status` answers only a missing or
   untagged active profile) still needs the global apply dry run
   wired in (`dry_run_profile`, #927), then the live harness rows, the rest of the panel and
   host managed skills. The real apply comes after it, then `switch` on it.

## Decisions that matter now

- ADR-003: the equivalence bar.
- ADR-012: on-disk compatibility.
- ADR-016: network effects.
- ADR-018 and ADR-019: invocation name, hand-back rules, telemetry and update notice.
- ADR-020: one real GET; a request that fails is an error.
- ADR-033: rare cases get a correct answer, and the list of differences.
- ADR-021: package import refuses what the original accepts when it is unsafe.

All are in `DECISIONS.md`.
