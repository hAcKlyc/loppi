#!/bin/sh
# Two independent offline model fixtures. Cargo may fetch public dependencies on first build.
set -eu
here=$(cd -P "$(dirname "$0")" && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/loppi-loop.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
for name in grain clark; do
  case "$name" in
    grain) dep='grain-agent-core = "=0.0.1-beta3"' ;;
    clark) dep='clark-agent = "=0.4.0"' ;;
  esac
  mkdir -p "$name/src"
  cp "$here/$name.rs" "$name/src/main.rs"
  if [ "$name" = grain ]; then cp "$here/end_tests.rs" "$name/src/"; fi
  cat > "$name/Cargo.toml" <<TOML
[workspace]
[package]
name = "test-$name"
version = "0.1.0"
edition = "2024"
[dependencies]
$dep
serde_json = "1"
tokio = { version = "1", features = ["macros", "rt", "sync", "time"] }
tokio-util = "0.7"
async-trait = "0.1"
futures = "0.3"
[profile.release]
strip = true
opt-level = "s"
codegen-units = 1
lto = "thin"
TOML
  cargo build --release --quiet --manifest-path "$name/Cargo.toml" --target-dir "$tmp/target"
  wc -c "target/release/test-$name"
done
for mode in continuous resume revoked; do
  env -i target/release/test-grain "$mode"
done
env -i target/release/test-clark
env -i target/release/test-clark --empty
cargo test --quiet --locked --release --manifest-path grain/Cargo.toml --target-dir "$tmp/target"
