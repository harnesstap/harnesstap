# Decisions

Architecture decision records for the Rust port of the HarnessTap CLI and the
Desktop sidecar agent. Numbered in order and never renumbered; a changed
decision gets a new ADR that supersedes the old one.

## ADR-001: Pure Rust core shared by CLI and Desktop
Status: accepted (2026-11-22)
Context: The CLI runs on Node (npm `dist/bin.js`) and the Desktop sidecar runs as a Bun-compiled binary (`ht-agent`). Two JS runtimes ship today.
Decision: Port the whole app to Rust: one Rust core used by the `ht` CLI and by the Desktop sidecar. No Bun or Node at runtime once the port is done.
Consequences: Every unit in `src/` moves to Rust. The original TypeScript stays in the repo as reference until the v2.0 switch (ADR-005).

## ADR-002: Keep the Desktop web UI, replace the sidecar
Status: accepted (2026-11-22)
Context: `analyze --whole-app` marks `apps/desktop/src/*` as keep units (UI code). The Tauri shell (`apps/desktop/src-tauri`) is already Rust.
Decision: The Desktop web UI stays in Tauri as it is. The background sidecar agent (`src/agent/`, served today by `Bun.serve`) is replaced with Rust.
Consequences: Decisions D2 to D16 of the plan are settled as keep. The UI's JS dependencies (react, radix-ui, lucide-react, @tauri-apps/*, and so on) need no Rust crate.

## ADR-003: Equivalence bar
Status: accepted (2026-11-22)
Context: Users commit generated harness files and `apm.lock.yaml`; scripts depend on flags and exit codes.
Decision: Harness config files and the lockfile are byte-identical to the original. CLI flags and exit codes are the same. CLI text (stdout, stderr) is equal after normalizing whitespace.
Consequences: `app record` cases compare written files byte for byte. Values that differ between two runs of the original (timestamps, ULIDs, temp paths) are wildcards in the cases, never in the port.

## ADR-004: Distribution unchanged
Status: accepted (2026-11-22)
Context: HarnessTap ships through npm (`harnesstap`), the Homebrew tap (formula and cask) and the Desktop installers from release.yml.
Decision: Keep every channel. Each one carries the Rust binary once it replaces the original.
Consequences: Packaging work is part of the cutover wave (ADR-013 lists the targets).

## ADR-005: Side-by-side front door, then one v2.0 switch
Status: accepted (2026-11-22)
Context: The port is long; the app must stay releasable at every step.
Decision: The Rust front door (`rust/app`) owns the entry point and falls back to the original for everything not ported yet. When every unit passes `gate` and `app replay` passes with fallback rate 0, the app switches to Rust in one v2.0 release, only on Christophe's go.
Consequences: Releases before v2.0 keep shipping the TypeScript CLI. The front door is not shipped until the switch.

## ADR-006: Blocked units (plan D17, D18)
Status: accepted (2026-11-22)
Context: `analyze` blocks `scripts/` and `src/bin.ts` for dynamic code (computed imports).
Decision: `scripts/` stays in TypeScript as dev tooling; it is not shipped. The dynamic command loaders behind `src/bin.ts` become a static clap command registry in Rust.
Consequences: No Rust port of `scripts/`. Lazy command loading has no Rust equivalent and is not needed.

## ADR-007: Tangled pieces are ported by command (plan D45, D46)
Status: accepted (2026-11-22)
Context: 27 directories under `src/` import each other (115,022 lines per `analyze`), and `src/agent/` with `parity-handlers/` form a second cycle (12,265 lines).
Decision: The one-piece label is used for planning only. The port moves by command through the front door (`app wire --command`), with `app replay` as the proof. The agent is its own wave, wired by route.
Consequences: Unit crates may cover part of a cycle. A command is wired only when everything it reaches is in Rust.

## ADR-008: YAML (plan D42)
Status: accepted (2026-11-22)
Context: `yaml` maps to saphyr and serde_yaml_ng only in part: no crate rewrites YAML while keeping comments and layout.
Decision: Parse with saphyr. Write a small layout-preserving emitter for `apm.yml` edits and `apm.lock.yaml`, pinned by recorded cases.
Consequences: The emitter is a foundation unit (wave 0). Every YAML-writing command needs recorded cases before it is wired.

## ADR-009: Dependencies with no crate in the plan
Status: accepted (2026-11-22)
Context: `gray-matter`, `ulid`, `@inquirer/core`, `@inquirer/search` and `cli-table3` have fit `unknown`.
Decision: Research each against primary sources into `rust/research/<topic>.md` before porting what uses it. Prompts and spinners are checked at the normalized-text level only.
Consequences: Units that use these wait for their research file.

## ADR-010: Normalization and emit rules
Status: accepted (2026-11-22)
Context: ADR-003 needs stable cases while some values change on every run.
Decision: Timestamps, ULIDs, snapshot IDs and temp paths are normalized in the cases. JSON, YAML and TOML output match the original's formatting and key order exactly (insertion-ordered maps). `sha256:` hashes in manifests and the lockfile must round-trip identically.
Consequences: Use `indexmap` where order reaches output, and emitters written to match `JSON.stringify`, the `yaml` package and `smol-toml`.

## ADR-011: Sidecar protocol unchanged
Status: accepted (2026-11-22)
Context: The Desktop UI talks to the sidecar over HTTP.
Decision: The Rust sidecar keeps 127.0.0.1:7474 (`HARNESSTAP_AGENT_PORT` override), the token file, the port file and every `/v1/*` route with the same status codes and bodies. Embedding the core in the Tauri process is deferred.
Consequences: Desktop UI and Tauri shell need no change for the swap. Agent cases are recorded with `app record --http`.

## ADR-012: On-disk compatibility while both run
Status: accepted (2026-11-22)
Context: The original and the Rust build share one HOME during the side-by-side period.
Decision: Same SQLite file and schema, same WAL and locking behavior, same lockfile and `~/.harnesstap` layout.
Consequences: rusqlite (bundled) with the same pragmas; no schema change before v2.0.

## ADR-013: Targets and MSRV
Status: accepted (2026-11-22)
Context: release.yml builds Desktop for 6 targets: macos-aarch64, macos-x64, windows-x64, windows-arm64, linux-x64, linux-arm64.
Decision: The Rust CLI and sidecar build for the same 6 targets. The CLI ships through per-platform npm packages (optionalDependencies of `harnesstap`) with a thin launcher. MSRV is Rust 1.90, the highest minimum among the planned crates (tauri 2.12 needs 1.90, rusqlite 0.43 needs 1.89).
Consequences: Packaging is checked with `rust-anything package` in the cutover wave. Rust CI is proposed separately; no workflow change without approval.

## ADR-014: Tests
Status: accepted (2026-11-22)
Context: 782 test files run under `bun test`.
Decision: Black-box suites (`test/cli`, `test/agent`, scenarios) are run against the Rust binary. Ports get cargo tests and recorded cases. Unit tests of TypeScript internals are not translated.
Consequences: Black-box suites must be able to take the binary under test from the environment.

## ADR-015: Checkpoints
Status: accepted (2026-11-22)
Decision: Stop for Christophe's go after each wave. The v2.0 switch needs his explicit go.
Consequences: Each wave ends with `rust/HANDOFF.md` and an updated `rust/MAP.md`.

## ADR-016: Network effects
Status: accepted (2026-11-22)
Context: The CLI calls HarnessTap Cloud, the public catalog, the MCP Registry and GitHub (device flow).
Decision: Record these calls with `app record --effects http`. API shapes are coordinated with the Cloud owner through the Chief of staff.
Consequences: Wave 0 cases run with network calls refused; effect cases come with the units that make the calls.

## ADR-017: Scope
Status: accepted (2026-11-22)
Decision: Every one of the 44 registered harnesses is ported. No feature is dropped.
Consequences: The harness writers (`src/platforms/`) are ported whole.

## ADR-018: Invocation name and the front end's hand-back rules
Status: accepted (2026-11-27), partly superseded by ADR-019
Context: `resolveInvocationName` prints `ht` when the script is launched as `ht` and `harnesstap` otherwise. The cases were recorded through `node dist/bin.js`, so they show `harnesstap`, while the front door binary is named `ht`. The front end (`cli-rs`) also meets output it cannot reproduce yet: chalk colors, the telemetry notice and startup event, the CLI update check, and `--verbose` stacks.
Decision: The Rust front door reads its own argv[0] the same way (`ht` only when launched as `ht`), and replay runs it through a `harnesstap` hard link, which is the npm package's other bin name. `cli-rs` answers only when the original's output is plain text and has no side effect it does not reproduce: help when commander's or chalk's color rules give no color, any run only when `HARNESSTAP_TELEMETRY` is off, a command group's own help only when the update check is skipped, errors only without `-v`/`--verbose`. Everything else runs the original.
Consequences: Real interactive runs (TTY, telemetry not switched off) still reach the original until the theme, telemetry and self-update are ported; the recorded cases run in Rust. Porting those three units widens the front end without changing its parser.

## ADR-019: The front end runs the telemetry prologue and the update notice itself
Status: accepted (2026-11-27)
Context: `telemetry-rs` and `self-update-rs` port what `runHarnesstapCli` runs before the parse (`maybeWarnCliTelemetry`, `trackCliStartup`) and after an action (`maybeNotifyCliUpdate`). Both write state files and may print to stderr, so running them and then falling back to the original could print twice.
Decision: `cli-rs` decides first (the parse and a ported action build their output in memory), and only when Rust answers does the front door run the telemetry prologue, print the answer, then run the update notice after an action. A fallback runs neither, so the original does them exactly once. Events go out on a detached thread with an 800 ms timeout, like the original's unref'd socket. The install channel and method are read from the Rust binary's path, where the original reads the script's. This replaces ADR-018's "telemetry not switched off" and "update check" hand-back rules; the color and `--verbose` rules stay.
Consequences: Interactive runs with telemetry on stay in Rust. Root help and the `uninstall`/`version` guards still come before the prologue, as in the original. Packaging (wave 4) decides what the binary's path looks like to the channel detection. Since `ui-rs` is wired into `cli-rs` (#839), root help, commander help and `help` are answered in color, and so are the actions whose output is only `ui` lines; the color rule now covers tables and the other themed action output, colored action output on a terminal, colored output on Windows, and any run where Node would warn that `NO_COLOR` is ignored because `FORCE_COLOR` is set.

## ADR-020: Real GETs are answered on a 2xx, everything else is handed back
Status: accepted (2026-12-24), without the hand-back: a request that fails is an error with its reason (ADR-033)
Context: Until now Rust answered only requests Node's fetch refuses before connecting, so with a working network every catalog command ran in the original. ADR-016 records effects but does not say what Rust does when a request fails, and the wording of failures comes from undici.
Decision: `cloud_rs::get_json` sends a GET that has no side effect and answers only a 2xx response whose body is JSON both sides read the same way. A transport error, a timeout, a redirect, any other status or any other body is handed back, and the original sends the same GET again. This is never used for a POST, a token refresh or any other request with a side effect. Nothing is sent when the environment may make Node connect another way (a proxy through `NODE_USE_ENV_PROXY`, Node options, TLS overrides) or print debug lines (`NODE_DEBUG`), or when the output would be handed back anyway.
Consequences: The server can get one more GET than before, and a failing run takes longer (up to 30 s more on a timeout). Error texts stay the original's until the fallback goes away, so they must be ported before v2.0. Tests use a mock on 127.0.0.1, never a real service.
Accepted differences, where Rust answers and Node 24's fetch fails:
- A `100 Continue` before the 200, and response lines that end with a bare LF: `ureq` reads both and does not show them.
- On a gzip body, `ureq` removes `content-encoding` and `content-length`, so a repeated `content-length`, a `content-length` next to `transfer-encoding`, or a second `content-encoding` is not seen. On any other body they are handed back.
- Root certificates: `webpki-roots` has 4 roots that Node 22.23 and 24.15 lack and Node 24.22 and later have (Telia EC v3 and RSA v3, SECOM RSA 2024 and ECC 2024). On an older Node, Rust trusts a server signed by one of them where the original does not.

## ADR-021: A package import checks what the original lets through, and never hands back
Status: in force for #925 and #926 (2026-12-15)
Context: An Agent Plugins package is untrusted input. `importApPackageFiles` takes resource names from it as they are, and harness files are named after them. It checks MCP servers only when `mcp.json` has the current `$schema`, and not again once `com.harnesstap/mcp.toml` has put its fields over them. ADR-003 asks for the same behaviour, and a hold runs the original: a package could be written to make Rust hold, and so skip every check.
Decision: Rust is stricter than the original here, on purpose.
- Names: a skill, agent, command, rule or instruction name is one path segment. Any other resource name, and the plugin's `sourceName`, has no `.` or `..` segment and no leading slash. None is empty or holds a control character. One bad name refuses the whole package.
- MCP servers: every server gets the spec's checks on `command`, `args`, `cwd`, `env`, `url` and `headers`, after the merge, whatever the `$schema`. Where the spec's own check has not run, `env_file` must also stay inside the plugin, and a field HarnessTap does not export is refused. A `command` or `cwd` inside the plugin takes no backslash, which separates folders on Windows. A server that fails is skipped and named in the load report. A non-ASCII `url` is skipped too: its host depends on IDNA tables.
- No hand-back: a package this port cannot read as the original does (the list is at the top of `apm-bundle-rs/src/ap_package.rs`) is refused with `Package refused: <reason>`. Code that wires the import must not turn that error, or a package with `ParsedApPackage::stricter`, into a hand-back.
- The import itself (`ap_import.rs`): an embedded package that is refused, or embedded more than 8 deep, refuses the whole import. So does a symlink, or a file in the place of a folder, under the install root: the original writes through it, out of the root. The holds that remain (an owned install file to replace or remove, a library that fails) become refusals once a package of the import lost a server to the checks.
Consequences: Some packages the original imports are refused or lose a server: an `mcp.json` without `$schema` with an absolute `command` or `cwd` or a plain `http` URL, an `env_file` outside the plugin (`${workspaceFolder}/.env` included), an extension that sets `PLUGIN_ROOT` or `PLUGIN_DATA` (HarnessTap's own export moves those there), a command file named `.md`. The message says why. The copy in `cache/agent-plugins/` keeps the package's own `mcp.json`, skipped servers included, as the original's does: a harness that loads that folder itself makes its own checks. The original keeps its behaviour until v2.0. `tests/package_fixtures.rs` names each recorded package that differs.

## ADR-022: Names in suggested commands are quoted literally
Status: in force (2026-12-16)
Context: Messages suggest commands to paste (`Run ht profile use "<name>"`), and a name can hold any character.
Decision: `shell_quote` puts a name that holds `$`, a backtick or `!` in single quotes. Any other name keeps double quotes.
Consequences: Recordings with such a name are compared with the single quotes Rust prints.

## ADR-023: Human output writes special characters escaped
Status: in force (2026-12-23)
Context: Lockfiles, package names and snapshot labels can hold any character, and human output has to stay readable.
Decision: `status`, `lock export`, `history` and `revert` write a control, bidi or line-separator character as `\u{..}` in human output. JSON output is unchanged. The `ht apply <root>` hint is shown only for a root that needs no quoting. When a run cannot be answered and such a character is involved, or the lockfile cannot be read, the run ends with an error.
Consequences: Recordings with such characters are compared with what Rust prints.

## ADR-024: Revert stays inside its root
Status: in force (2026-12-23)
Context: A snapshot belongs to one folder.
Decision: A revert writes, links and removes only inside the snapshot's root, once links are followed. Any other path is skipped with a warning, and the check is repeated right before each write. When the check cannot be made, or the run cannot be answered, the revert ends with an error.
Consequences: Files outside the root are not reverted, and the warning names their paths.

## ADR-025: Completion offers bash plain words only
Status: proposed (2026-12-23)
Context: `ht __complete` prints names from the library and file names. zsh and fish quote the value they insert; bash takes it as it is.
Decision: For any shell but zsh and fish, `__complete` offers only values that read back as one plain word: ASCII letters and digits, `._-/@:+,=%` and non-ASCII characters other than spaces and controls, and no leading `-`. The others are left out, not quoted, because the user may already have typed a quote. Where zsh and fish are handed back (a library or accounts file Rust cannot read, catalog names of a signed-in account, a settings file Rust cannot read, a line that is not UTF-8, Windows), bash gets no candidate.
Consequences: In bash, any other name is typed by hand, and catalog names of a signed-in account are not completed until those lookups are ported, behind the same filter. The scripts are unchanged. On Windows, bash completes nothing for now.

## ADR-026: Plugin doctor only reads
Status: proposed (2026-12-23)
Context: `plugin doctor` is a check. For an upstream or catalog plugin without resources in the library, the original imports what a marketplace folder holds for it before it reports.
Decision: Rust's `plugin doctor` never writes to the library. It reports such a plugin as the library holds it: `Plugin has no resources`, and no resource counts.
Consequences: For such a plugin the two answers differ, and the exit code can too. The agent's plugin detail route is not covered here.

## ADR-027: Mirror stays inside the project and keeps its source
Status: in force (2026-12-23)
Context: `mirror` links or copies the files of one harness to the paths of the others, and any of these paths can already be a link.
Decision: When a path to write is not inside the project once links are followed, `mirror` ends with an error before it writes any file. A path that is the source file itself, or that the source goes through, is left as it is. A link that is already in the project and leads out may get aliases: each alias is a link to that path inside the project, never to the path outside, so it gives no access the project did not already have. The content behind it is not copied in: such a run ends with an error too, as does one that cannot be answered while a link leads out.
Consequences: After `mirror`, `mirror --from <other harness>` succeeds and keeps the files the links lead to. `cli-rs/tests/fixtures.rs` has a test for each rule.

## ADR-028: A plugin source is read inside its folder
Status: in force (2026-12-23)
Context: A plugin source is a folder with a plugin manifest, or a marketplace with several plugins. Its links and the paths its manifests name can lead anywhere.
Decision: `scan` and `plugin from-project` read a plugin source only inside its folder, once links are followed. A link or a manifest path that leads out ends the run with an error before anything is stored, also when the run could not be answered for another reason: it is not handed back. `serializers_rs::plugin_source` gives the error (`is_refused`), `refusal` for a run about to be handed back before it read the source, and `take_refusal` for the refusal any read met: every CLI action checks it before it hands a run back. A path in a manifest may start at any depth of the source, as given or once links are followed. `status` counts such a source as no plugin, and `init` skips the harness with a warning that names the path.
Consequences: A plugin that shares files through links to a folder next to it has to be scanned from the folder that holds both, or hold its own copy.

## ADR-029: An ordinary project scan follows the links of a harness folder
Status: proposed (2026-12-23)
Context: ADR-028 covers plugin sources. An ordinary project or home folder is the user's own, and dotfiles setups keep harness files in another folder and link to them.
Decision: By default, a scan of a project that is not a plugin source follows its harness links as the original does, also when they lead to another folder. ADR-028 does not apply to it.
Consequences: Dotfiles setups keep working unchanged. A later choice to limit such links would change this ADR and the scan only.

## ADR-030: `ht doctor` reports the Rust binary, not Node
Status: proposed (2026-12-23).
Context: `ht doctor` prints Node's version and whether the `better-sqlite3` module loads. The Rust CLI uses neither. The Node found on `PATH` would say nothing about it, and running it means executing a program for a diagnostic.
Decision: Same keys, order and layout, two values changed. `node` is always `null` (human: `(not used)`). `native_module` is `{ "ok": true, "engine": "rusqlite" }`, where `ok` comes from opening an in-memory SQLite database; when that fails, `ok` is false, `detail` has the reason and the exit code is 1.
Consequences: In JSON, `node` goes from a string to null, which can break users' own scripts that read it. Nothing in this repository reads it but `test/cli/help-vocabulary.test.ts:65-66`, which expects a version: that assertion changes at the cutover.

## ADR-031: A marketplace refresh stays inside its checkout and is put in place at the end
Status: proposed (2026-12-23)
Context: `plugin search --refresh` clones every marketplace and indexes its plugins. A marketplace repository is untrusted input.
Decision: Rust clones next to the cached copies, builds every catalog there and works out the whole answer before it replaces a cached copy. What a repository holds never leads to a hand-back: a marketplace whose content cannot be read or listed is refused, its cached copy stays and the others go on. The hand-backs that remain come from the settings or the machine, before the first replacement, and remove the clones. A link in a checkout is followed when it stays inside the checkout and counts as missing otherwise. `catalog.json` is always the one built here, written as a file of its own; one that a repository ships is not used. A marketplace name that is not one folder name is refused, and the other marketplaces go on. How much of one checkout is read is bounded.
Consequences: A plugin whose files are links out of its repository is listed without them. Until the end of the run the cache holds the earlier copies, and the disk holds both.

## ADR-032: One client for the network commands, which answers every status
Status: proposed (2026-12-23)
Context: ADR-020 covers GETs that Rust answers on a 2xx and leaves everything else to the original. `check`, `update`, `pull`, `publish` and `catalog connect` need other methods, other statuses, a token and larger downloads, and a run that has changed something on the server cannot be handed back.
Decision: `cloud_rs::client::send` sends any method and returns every status, with the original's error texts. ADR-020 still holds for `get_json`.
- Nothing is sent, and the caller may hand back, in the environments ADR-020 names. Any other failure is final: the run ends with its message.
- After a transport error only a GET, or a POST marked as only reading, is sent again (3 attempts, 250 and 500 ms apart). Any other request is sent once.
- A redirect is followed for a GET only, at most 5 times, on the same host and never from `https:` to `http:`. Any other redirect is refused.
- A token goes only to the origin of its account's base URL, over `https:` or to this machine. No message holds it.
- An answer has a size limit, 10 MB or 50 MB for a package. Its body has 5 minutes, apart from the 30 s for its headers. A body in an encoding other than gzip is refused.
- On a 426, the version the server names is shown only when it reads as a version, and the command to run is the one this CLI knows.
- `cloud_rs::account` renews an access token with one POST. It first checks the store, the server and that a new store can be written, and hands back only before the POST. The new store replaces the old one in one step, readable by its owner only. An answer without a token that can be sent counts as a failed renewal.
- `cloud_rs::catalog` looks up latest versions. `plugin check` decides whether it answers before the first request. After it, errors are rows or a message, server text is escaped, and a latest version that is not a semantic version is an error row.
- `plugin update` on a catalog origin takes the lock of the original before the first request and hands back when another run holds it. A package is read in full, with the checks of ADR-021, before the library changes, and each plugin changes in one savepoint. A server those checks leave out is named in the plugin's row.
- An update writes over a resource only when it comes from the plugin's origin, or when this plugin alone holds it. The package's resource goes under the plugin's name as namespace, and if that name is taken too, the update of this plugin fails and says which resource to rename.
Consequences: A catalog behind a redirect to another host, or an account whose server is plain `http:` on another machine, is refused with a message. A POST that changes something and fails on the way is reported and not repeated.

## ADR-033: Rare cases get a correct answer, not the original's odd one
Status: accepted (2026-12-23). Relaxes ADR-003 for the cases it names.
Context: The port has matched the original's output byte for byte, in every state recorded. The last commands meet rare states where the original prints something odd, and matching them delays the switch more than it helps anyone.
Decision: Files a user commits, the lockfile, exit codes, `--format json` keys and the refusals that protect files stay as in ADR-003. For a rare case where the original's human output is odd, Rust gives a correct answer or a clear error, writes nothing in case of doubt, and the difference is listed here.
Consequences: The differences decided before are in ADR-020 to ADR-032. The others:
- Live file routes (file diff, restore, commit of a whole file): a path that leaves the home or project folder, links followed, is refused. A restore writes the bytes of a file kept as base64.
- Profile stash: an entry is saved before any file is removed, and is dropped only once its files are back. The stash file is readable by its owner only, and a file comes back with the permissions it had. Shared configuration files, files that are not UTF-8 text and files outside the home folder stay in place. `--dry-run` writes nothing, `stash pop` included. A pop leaves the other entries as they are in the file. A stash file that does not parse is an error for the commands that would rewrite it; `stash list` shows nothing. `profile use --changes stash` gives each changed file the content of the last apply, shared configuration files excepted.
- Restoring a stashed file over a different one keeps a copy of the replaced file in the trash. `profile use --changes stash` also removes a file the user edited once its content is in the stash.
- `marketplace add` saves a marketplace only after its catalog was read, compares names without case and keeps the built-in name for one repository. A local folder with a bare `.git` is kept.
- `--verbose` shows no stack, and Node's warning on `NO_COLOR` with `FORCE_COLOR` is not printed. A settings file that does not parse is an error.
- On a terminal, `list` commands, `plugin search` and `marketplace show` print their table; there is no interactive browser.
- A command refused for its options creates no database.
- The apply lock of a process that is gone is taken over.
- `profile use --changes save` and `stash` stop before the switch when a changed file could not be saved or stashed. An option typed after `profile stash pop`, `apply` or `list` counts for that command.
- A command stops at the first plugin the catalog cannot give, and does not ask for the next ones.
- A failed lookup keeps its own reason, also when the reason or the name holds words such as `fatal:`.
- A base URL that no request can be sent to (not a URL, another scheme, credentials in it) is refused at once: "Not a URL a request can be sent to". There are no retries.
- A request to this machine never goes through a proxy.
- A catalog row whose organization, catalog, name or version is missing or is not a plain name is left out. An optional field of the wrong type is ignored. Rows with an unreadable date come last.
- Control and invisible characters in names and server text are shown escaped.
- Several plugins of the same name are an error that lists them, on a terminal too.
- `pull` stops at 200 dependencies and a catalog list at 100 pages. `--as` renames only the plugin asked for, and is refused when the name is taken.
- `apply` names the dependencies it fetched.
- `profile use` and `profile switch` of a profile they just pulled end with an error when Rust cannot apply it yet: the profile is in the library, and the next run applies it.
- `publish` checks the package before it cuts a version: a package that is refused leaves the plugin as it was. `publish plan` follows its own `--format` and `--account`. An empty slug is refused.
- `update` leaves a resource that another plugin holds as it is, and does not ask whether to keep plugins up to date.
- `plugin check` and `plugin update` fetch a git origin once for each version it pins, and a marketplace without a stored commit is fetched again. Their tables show text other than printable ASCII escaped.
- A checkout replaces the cached one as it is: a `catalog.json` left by an earlier version goes. Only the refresh of a marketplace keeps the catalog it had.
- `plugin update` waits up to 5 minutes for another update. A lock whose process is gone is cleared.
- An account store that cannot be read is a clear error. Server error text is cut at 500 characters.
- Network commands and `plugin show` send no telemetry event of their own.
- `apply` of a URL downloads only over https (or from this machine), follows no redirect to another host, and sends no account.
- `apply` of a package, from a URL or a file, checks its hashes first. A package that holds a part HarnessTap does not import is refused, and so is one whose name and version are in the library with other content.
- `plugin catalog` makes the HarnessTap folder on a first run, and says so when there is no plugin to publish. Settings that cannot be read or saved are an error.
- `plugin from-project` reports the file it could not read or import.
- `plugin publish --vendor-extensions` leaves out, with a warning, a hook whose command names a file outside the package.
- `auth login` checks the accounts file before it asks for a code. It signs in only over https, or to a server on this machine. `auth orgs --switch --format json` prints only the organization, and an organization without an id or a slug is refused.
- A stored marketplace catalog of an earlier index version is listed as it is and not rewritten. An entry that is no object is left out, and a field that is no text is printed as text. Attaching a plugin of such a catalog, or of one that cannot be read, asks for a refresh first.
- `marketplace show --refresh` and `plugin search --refresh` refuse a tracked branch whose name reads as a commit, and two marketplaces that share a cache folder.
- The MCP Registry's unreadable JSON is one clear error. A next page whose cursor a shell would read is left to `--format json`. `--limit` that is no whole number is refused.
- A refused URL is shown without its user and password.
- `add` and `plugin create --from` take a folder, a GitHub `owner/repo` or a git URL. A path that is not there is an invalid source. A repository of another host than GitHub is named after its host too, in the library and in the cache.
- A git source replaces its cached copy only when a run imports it, and it is found to hold skills that stay inside it: `--list`, `--dry-run` and a question left unanswered change nothing. The `.git` folder is not part of a source, and a checkout keeps no user or password of its URL. A skill with a link that leads out of its source is refused, before anything is written. Frontmatter is read as data only.
- Installing a skill never takes away a file or a folder that is where a link would go, and never writes through a project folder that leads out of the project: both are clear errors. When a link cannot be made, those made before it are undone.
- `--method copy` copies what a link inside the source leads to, not the link.
- `--create-plugin` with a name already taken is refused before the import.
- What `add` and `plugin create --from` still need is asked before anything is written.
- `plugin edit --sync` fetches what the edit needs before it writes. A plugin that cannot be fetched is attached as it is, with a warning.
- On a terminal, `plugin rollback` and `plugin update --all` ask first, and nothing changes without a yes. `plugin doctor` without a name asks which plugin.
- `plugin add <GitHub repository>` reads and checks the whole repository before it writes. A library error in any `plugin` command is printed as its message.
- An error of the library itself is reported and nothing is written. A lockfile that cannot be read is an error that names the file.
- Every command answers. One that cannot finish ends with the error behind it ("This cannot be done: ..."). An unknown `--format` is always refused.
- JSON and YAML errors name the file and use Rust's wording. A settings file with JSON HarnessTap cannot read stops a command before it writes anything in the project. A policy file that is not valid YAML stops the commands that depend on it.
- Lists are sorted without a locale. A completion that cannot look something up offers nothing. A snapshot date that cannot be read is shown as stored. A plugin source with text that is not Unicode shows none of its resources in `status`.
- The wizards ask fewer questions, one at a time, and there is one conflict question for all files. "Replace it" never covers a file HarnessTap did not write, nor one that was changed since.
- `scan` never installs into global harness folders: `scan --global` points to `apply <path> --global`. It asks what to do with resources the library holds with other content.
- `status` has no line on Cursor rule collisions. `profile preview` gives no tips on portable MCP servers.
- A pack replaces only an earlier pack's output: a folder that holds anything else is an error, and so is an archive path that is not a file. It stays inside the output folder. The bytes of an archive differ from Node's zlib.
- `approve` and `deny` keep the comments of `apm.yml`, or refuse to change the file.
- `mirror` prints its refusals after its progress line.
- `resource sync`: a selector that is unknown or not linked is an error. `--overwrite` alone overwrites. One plugin's failure does not stop the others. Authored plugins are skipped. The copy HarnessTap holds is used when no harness has the plugin. A marketplace that was not added is named with its declared source, never added.
- Pins: a held version that the constraint accepts stays. Consent is asked only when something is missing, and again for what those plugins need. Only the declared marketplace that is needed is registered. Pins are settled before unsaved changes. A failed install is an error. A dry run changes nothing in the library and refuses a version it does not know. HarnessTap does not run the `claude` or `agent` programs to add a marketplace. `--strict` and `--ignore-plugin-versions` have no further effect. The sidecar installs missing pins as part of the apply, without a question of its own.
- A git dependency whose plugin has another name is refused before anything is stored. A git package without a version is applied with its commit as its version, and a full commit is taken as declared. Other hosts' sources are cached under `@host/<path>`.
- A project apply writes nothing outside the project, and its dry run leaves nothing in the library. Resources of a scanned package are stored once. `--explain --format json` is one document. In a project that approves its executables, a dependency sets Claude settings only when it is approved for every executable type. Claude plugins and marketplaces that are not approved are left out with a warning.
- `apply --global` names a wrong argument before a missing library or harness. A dry run of a plugin that is not a profile does not say "Applied".
- Vendor hook scripts are copied from outside a package only when they are scripts, and each copy is named. A hook that names another outside file is left out. A package made to be shared, and `migrate export`, take no outside file: such a hook is left out.
- `migrate export` takes one plugin at a time, and its JSON holds the warnings. A workspace import keeps the other local settings and the plugins the library has, which it names. Workspace archives and exported state are readable by their owner only. Archive members are restricted to what an export writes. The sidecar's migrate paths are absolute.
- `use` pins the exact version, and imports only after the answer. `use --dry-run` plans inline profiles.
- `profile switch` applies the profile that was found, and a restore asks again. `profile use --changes stash` puts the generated content back in an edited file, whose edit is in the stash, so the switch may then remove the file.
- `profile delete` asks before it demotes a profile. `profile create --dry-run` without `--use` is a preview for library sources, and with `--from` and `--use` it stops after the dry run. Names, harnesses and `--on-conflict-use` are checked before anything is written. The plugin in its JSON has a name, a version and tags.
- `profile duplicate --to` is an error on a Cloud without that feature.
- `config init` makes a profile of a plugin already named `global default`.
- A plugin that exists already is pointed to `ht plugin edit`.
- Opt-in telemetry sends the start-up events only.
- The sidecar asks for its token on `GET /v1/status` and `GET /v1/project/history` too, and the Desktop app sends it.

## ADR-034: How the Rust sidecar serves requests (proposed)

Context: `ht-agent` listens in place of the original sidecar, with the same token, port
file and routes (ADR-011). Some choices concern only the listening process.

Decision:
- It listens on the loopback address only and refuses a `Host` that is not a loopback
  name. Every route but the health check needs the token, `GET /v1/status` and
  `GET /v1/project/history` included; the token is compared in constant time.
- `agent-token` and `agent-port` are readable by their owner only.
- A request body is at most 32 MiB.
- Reads run side by side. Changes run one at a time, a profile switch counting as one of
  them until its last step; cancel, events and device logins do not wait for it.
- The last finished switches are kept, not all of them. A device login that was cancelled
  or replaced drops a token that arrives late.
- The apply lock of a process that is gone is taken over.
- On SIGINT, SIGTERM or the end of the parent, a running switch stops after its current
  step and a change gets 5 seconds to finish.
- A request log line holds the method, path, status and time, never the query.
- A request no route can answer gets an error that says nothing was changed.

Differences from the original seen by `record/cross-check.ts` (all 149 routes, signed out
and signed in):
- A login whose server cannot be reached says so in other words, after one attempt.
- The profile stash file is readable by its owner only.
- Importing a plugin the library holds at that version says so.
- An update job's id is a UUID.
- Removing an organization that was not connected writes no settings.
- Two refusals are worded differently: a version download for a plugin with no
  marketplace, and an app update when the latest release cannot be read.

Other differences:
- The apply preview records a file the library does not know, as the original does. A status
  only counts such files and records nothing.
- In a project laid out as a plugin source, the preview lists the harness files, not the
  package's own resources.

Consequences: the Desktop app already sends the token on every call. Packaging and
launching `ht-agent` is a separate change.

## ADR-035: One npm package holds every native binary (proposed)

Context: users install the CLI with npm, Bun or Homebrew, all from the npm package
`harnesstap`. That package must now start a native binary.

Options:
- One package with every platform's binary and a small launcher.
- One optional package per platform. Smaller downloads, but several new npm names to own
  and to publish together.
- A script that downloads the binary at install time. Fails where install scripts or the
  network are off.

Decision: the first one.
- The package holds the macOS, Linux and Windows binaries for x64 and arm64, and `dist/bin.js`,
  which starts the right one and passes on its exit code and signals.
- No runtime dependency and no install script. The original compiled SQLite at install
  time on some machines; this one never does.
- The Linux binaries are static (musl), so one build serves every distribution.
- `prepublishOnly` refuses a package with a missing binary or another version. The release
  workflow builds each binary on its own runner and publishes only once it has them all.
- `ht-agent` is not in the npm package: the Desktop bundle carries it.
- The Windows binaries link the C runtime statically, so nothing has to be installed beside
  them.

Consequences: a download of about 40 MB for six platforms, instead of a small package and
its dependencies. The JavaScript library entry point is gone with the bundle; the package
only ever documented the commands. `bin`, `engines` and the package name do not change.

## ADR-036: The TypeScript CLI and sidecar are removed

Context: every command and sidecar route answers in Rust, and nothing starts the
TypeScript code any more.

Decision:
- `src/` goes, with its tests, its recorders and the CI jobs that only ran it. The recorded
  fixtures stay and are now edited by hand.
- The few files Desktop shares with the old code move to `apps/desktop/src/shared/`. The
  harness registry is one of them: it stays the source `platforms-rs/src/data.rs` is
  generated from, and a test compares the two.
- `cli-rs/data/tree.json` is the source of the commands, options and help texts.
- The remaining TypeScript tests run the built `ht` where they used to call the code: the
  documented scenarios, and the exports against the official Agent Plugins schemas.

Consequences: a comparison with the original needs an older tag. ADR-005 is done. The
dependency embedded in an export has no option to ask for it, so only the crate tests
cover its shape.

## ADR-037: Paths are written with `/` on every system

Context: the code builds, splits and compares paths as strings with `/`, as the original did
for the paths it stored as keys. Windows accepts `/` wherever it accepts `\`.

Options:
- Use the system separator, and `std::path` everywhere. Changes several hundred places and
  the bytes written on Unix.
- Keep `/` inside the program and convert where a path comes from the system or the user.

Decision: the second one (`os-rs`).
- The current folder, resolved links and link targets, and the folder variables (`HOME`,
  `USERPROFILE`, `HARNESSTAP_HOME`, `APPDATA`, `DSH_HOME`) are converted as they are read.
  The `\\?\` prefix goes away.
- A path is absolute when it starts with `/`, a drive (`C:/`) or a share (`//server`).
  `..` never removes that start.
- Unix behaviour is unchanged: there `\` is a character like any other.
- Lockfiles and the library written on Windows hold `/`. The original wrote `\` in some of
  them.
- What Windows does not have: the executable bit, so an imported script keeps none; POSIX
  file modes; signals other than Ctrl-C.
- Links are file or folder links, which need Developer Mode or an elevated prompt.

