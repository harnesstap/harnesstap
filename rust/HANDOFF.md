# Handoff

The CLI and the sidecar run on Rust only; the TypeScript CLI and sidecar are gone from
`main`. No version has been published from this state yet.

## Before the next published version

1. Port the crates to Windows: the Unix-only file calls (mostly `fs-layer-rs`), path
   handling, `.exe` in `scripts/build-cli.sh`, `scripts/build-sidecar.sh`, the Desktop
   sidecar step and the npm launcher, the release build matrix, and a Windows leg in CI.
   `prepublishOnly` refuses to publish until the Windows binaries are there (ADR-035).
2. Sidecar: some inputs still end in an error that says nothing was changed, and the apply
   preview does not list the resources of a project that is itself a plugin source.
3. Not checked yet: a walk through the native app, the 960x640 screens, an expired login.

## Before you run anything

- Never run a local build against your own HOME: use `rust/run-sandboxed.sh` or a temporary
  HOME.
- Pull requests do not run macOS jobs. Run the suites of the crates you change on a Mac.
- `rust-check` and `rust-replay` are required checks; the work runs in `rust-lint`, the
  `rust-test` shards and `rust-replay-run`.

See [MAP.md](MAP.md) for the crates and tests, [DECISIONS.md](DECISIONS.md) for the decisions.
