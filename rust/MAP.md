# Rust code map

HarnessTap's CLI (`ht`) and the Desktop sidecar (`ht-agent`) are Rust. The Desktop web UI
(`apps/desktop/src/`) and the project scripts (`scripts/`) are TypeScript. Decisions and
their reasons are in [DECISIONS.md](DECISIONS.md), terms in [GLOSSARY.md](GLOSSARY.md).

The code was ported from a TypeScript CLI. Comments such as "port of `src/services/x.ts`"
name files of that CLI: read them in the git history, in tag `v1.6.3` or any commit before
the one that removed `src/`.

## Crates

There is no cargo workspace: each folder has its own `Cargo.lock`. Build and test with
`--locked` inside the crate.

| Layer | Crates |
| --- | --- |
| Binaries | `app` (`ht`), `agent-server-rs` (`ht-agent`) |
| Requests | `agent-commands-rs` (the sidecar's routes that write), `agent-rs` (its reads and shared services) |
| Commands | `cli-rs` (commands, help, prompts), `ui-rs` (tables, panels, colors) |
| Packages | `apm-bundle-rs`, `apm-import-rs`, `apm-rs`, `lockfile-rs`, `resolve-rs`, `plugin-model-rs`, `plugin-semver-rs`, `package-cache-paths-rs` |
| Harnesses | `platforms-rs` (registry), `serializers-rs` (scan and write, one file per harness), `serializer-services-rs` (MCP, agent and skill bridges), `host-plugins-rs`, `harness-rs`, `harness-scope-rs` |
| System | `os-rs` (what differs between Unix and Windows) |
| State | `db-rs`, `models-rs`, `settings-rs`, `fs-layer-rs` (writes, backups, revert) |
| Network | `cloud-rs`, `telemetry-rs`, `self-update-rs` |
| Formats | `yaml-rs`, `emit-rs`, `js-json-rs`, `frontmatter-rs`, `config-edit-rs`, `collate-rs`, `picomatch-rs`, `node-semver-rs`, `version-rs` |

## "Hands back" in comments

Where a comment says a run "hands back", the action returns `None` before it writes anything, and
`cli_rs::unanswered` ends the run with an error. Nothing else runs the command.

## Data edited by hand

- `cli-rs/data/tree.json`: every command, option and help text. `bun run
  snapshot:released-cli` compares it with a published package.
- `apps/desktop/src/shared/platforms/registry.ts`: the harness registry, shared with
  Desktop. After a change run `bun rust/platforms-rs/tests/make-fixtures.ts`, then
  `python3 rust/platforms-rs/tests/gen-data.py`, which write `platforms-rs/src/data.rs`.
  `test/platforms` fails when the two differ.
- `docs/scenarios/`: the sources of `cli-rs/data/scenarios.json`, written by
  `bun scripts/generate-scenarios.ts`.

## Tests

- `cargo test --locked` in a crate. CI runs them all in shards
  (`.github/scripts/rust-ci.sh`), with fmt and clippy on Rust 1.90.
- The files under `*/tests/fixtures` and `agent-rs/cases` were recorded from the
  TypeScript original. They are now plain expected results: change them by hand when a
  behavior changes on purpose.
- `cli-rs` fixture tests write to fixed `/tmp/ht-cli-*-rs` folders: run one suite at a time.

## Replay

`app-cases/` holds recorded command lines (trycmd files), and `run-sandboxed.sh` gives each
run a fresh temporary HOME, refuses the network and turns telemetry and colors off.
`rust-replay` runs them in CI. By hand:

```sh
bash .github/scripts/rust-ci.sh replay
```

Never replay a binary without `run-sandboxed.sh`: it would write to your own HOME.
`example-229-migrate` writes an archive whose bytes change on every run, so only its output
and exit code are compared.

## Known gaps

- Windows: CI builds `ht` and `ht-agent` and runs the command tests there; most crate tests
  assume Unix.
- `yaml-rs` reads `.inf` and `.nan` as `null`, because its value type has no such numbers;
  the other differences are in `KNOWN` in `yaml-rs/tests/fixtures.rs`.
- `self-update-rs` reads a date that is not ISO as invalid and looks the version up again.
- The differences from the original are listed in ADR-033 and ADR-034.
