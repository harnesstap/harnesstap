# Handoff

The CLI and the sidecar run on Rust only, on macOS, Linux and Windows (ADR-037); the TypeScript CLI and sidecar are gone from
`main`. No version has been published from this state yet.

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

See [MAP.md](MAP.md) for the crates and tests, [DECISIONS.md](DECISIONS.md) for the decisions.
