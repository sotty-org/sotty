#!/bin/sh
# Builds the phone's Rust core (sotty's crates/sotty-mobile) into Frameworks/SottyMobile.xcframework,
# which the App target links. Run it before building the app and after the sotty checkout changes.
#   SOTTY_DIR=<sotty checkout> scripts/build-mobile.sh     default: ../sotty next to this repository
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
sotty=${SOTTY_DIR:-$here/../sotty}
target=${CARGO_TARGET_DIR:-$sotty/target}
out=$here/Frameworks/SottyMobile.xcframework
export IPHONEOS_DEPLOYMENT_TARGET=17.0
for triple in aarch64-apple-ios aarch64-apple-ios-sim; do
  cargo build --release --manifest-path "$sotty/Cargo.toml" -p sotty-mobile --target "$triple" --target-dir "$target"
done
rm -rf "$out"
xcodebuild -create-xcframework \
  -library "$target/aarch64-apple-ios/release/libsotty_mobile.a" -headers "$sotty/crates/sotty-mobile/include" \
  -library "$target/aarch64-apple-ios-sim/release/libsotty_mobile.a" -headers "$sotty/crates/sotty-mobile/include" \
  -output "$out"
