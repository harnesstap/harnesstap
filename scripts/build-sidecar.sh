#!/usr/bin/env bash
# Builds the Desktop agent sidecar (rust/agent-server-rs) for this machine into
# dist/sidecar/ht-agent (ht-agent.exe on Windows).
#
#   HT_SIDECAR_PROFILE  cargo profile, `release` when not set (`dev` builds faster)
#   HT_RELEASE=1        report the plain package version, without `-dev+<sha>`
set -euo pipefail

cd "$(dirname "$0")/.."
profile="${HT_SIDECAR_PROFILE:-release}"
target_dir="${HT_SIDECAR_TARGET_DIR:-$PWD/rust/target}"
exe=""
case "$(rustc -vV | sed -n 's/^host: //p')" in
  *-windows-*)
    exe=.exe
    # No Visual C++ runtime to install beside the sidecar.
    export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"
    ;;
esac
CARGO_TARGET_DIR="$target_dir" cargo build --locked --profile "$profile" --manifest-path rust/agent-server-rs/Cargo.toml

built="$target_dir/$([ "$profile" = dev ] && echo debug || echo "$profile")/ht-agent$exe"
mkdir -p dist/sidecar
# A new file, not the old one rewritten: macOS kills a signed binary changed in place.
rm -f "dist/sidecar/ht-agent$exe"
install -m 755 "$built" "dist/sidecar/ht-agent$exe"
