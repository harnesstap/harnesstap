# Handoff

The CLI and the sidecar run on Rust only, on macOS, Linux and Windows (ADR-037); the TypeScript CLI and sidecar are gone from
`main`. No version has been published from this state yet.

## Before the next published version

1. Sidecar: some inputs still end in an error that says nothing was changed, and the apply
   preview does not list the resources of a project that is itself a plugin source.
2. Not checked yet: a walk through the native app, the 960x640 screens, an expired login.

## Before you run anything

- Never run a local build against your own HOME: use `rust/run-sandboxed.sh` or a temporary
  HOME.
- On Windows, CI builds and runs both programs; the crate tests run on Linux only, apart from
  `os-rs`.
- Pull requests do not run macOS jobs. Run the suites of the crates you change on a Mac.
- `rust-check` and `rust-replay` are required checks; the work runs in `rust-lint`, the
  `rust-test` shards and `rust-replay-run`.

See [MAP.md](MAP.md) for the crates and tests, [DECISIONS.md](DECISIONS.md) for the decisions.
