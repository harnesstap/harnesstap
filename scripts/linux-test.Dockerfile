# The Linux image for running the Rust tests on another system: the Rust the crates declare
# (1.90), with the tools the tests and scripts use. Build it once, from the repository root:
#
#   docker build -t harnesstap-linux-test - < scripts/linux-test.Dockerfile
#
# Then run a crate's tests. The sources stay read-only, the build is kept in volumes, and /tmp is
# in memory, as the fixture tests write a database there for every run. The second mount is for
# git, in a worktree.
#
#   git_dir="$(git rev-parse --path-format=absolute --git-common-dir)"
#   docker run --rm --tmpfs /tmp:exec -v "${PWD}:/src:ro" -v "${git_dir}:${git_dir}:ro" \
#     -v harnesstap-linux-target:/target -v harnesstap-linux-cargo:/usr/local/cargo/registry \
#     harnesstap-linux-test cargo test --locked --manifest-path rust/cli-rs/Cargo.toml

FROM oven/bun:1.3.14 AS bun

FROM rust:1.90
RUN rustup component add rustfmt clippy \
  && apt-get update \
  && apt-get install -y --no-install-recommends jq python3 sqlite3 unzip \
  && rm -rf /var/lib/apt/lists/*
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
# LIBSQLITE3_FLAGS: as in .github/scripts/rust-ci.sh.
ENV CARGO_TARGET_DIR=/target LIBSQLITE3_FLAGS=-DSQLITE_DEFAULT_MEMSTATUS=0
WORKDIR /src
