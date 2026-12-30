# Handoff

The CLI and the sidecar run on Rust only, on macOS, Linux and Windows (ADR-036, ADR-037); the TypeScript CLI and sidecar are gone from
`main`. v2.0.0 shipped on December 25, 2026. It is the first published version of this Rust-only CLI and sidecar.

`main` after that release also contains Desktop profile work from #965 (a new profile includes installed plugins, and missing plugins can be added in a batch) and CI and contributor-doc follow-ups (#966, #967, #968). Those changes are not in v2.0.0.

## Before the next published version

1. Not checked yet: the 960x640 screens, an expired login.

## Before you run anything

- Never run a local build against your own HOME: use `rust/run-sandboxed.sh` or a temporary
  HOME.
- On Windows, CI builds and runs both programs; the crate tests run on Linux only, apart from
  `os-rs`.
- Pull requests do not run macOS jobs. Run the suites of the crates you change on a Mac.
- `bun run desktop:e2e` on macOS needs its window on screen: in a hidden window WebKit stops
  CSS animations, so dialogs stay invisible and their tests fail.
- `rust-check` and `rust-replay` are required checks; the work runs in `rust-lint`, the
  `rust-test` and `rust-test-cli` shards and `rust-replay-run`.
- Catalog fresh apply is optional and manual: `gh workflow run catalog-fresh-apply.yml --ref <branch>`.
  Locally, build `ht` and run `bash scripts/check-catalog-fresh-apply.sh` with a temporary HOME.

See [MAP.md](MAP.md) for the crates and tests, [DECISIONS.md](DECISIONS.md) for the decisions.
