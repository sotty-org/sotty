#!/bin/sh
# 编出模拟器用的演示 App：build.sh <输出目录> <demo.bin>
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=$1/Replica.app
target=$here/../../../target/remote-replica
(cd "$here/.." && cargo build -q --release --lib --features ios --target aarch64-apple-ios-sim --target-dir "$target")
rm -rf "$out" && mkdir -p "$out"
xcrun --sdk iphonesimulator swiftc -O -target arm64-apple-ios27.0-simulator -module-name Demo \
  "$here/main.swift" -L "$target/aarch64-apple-ios-sim/release" -lremote_replica \
  -framework Metal -framework QuartzCore -framework CoreText -framework CoreGraphics \
  -framework IOSurface -framework UIKit -lobjc -o "$out/Demo"
cp "$here/Info.plist" "$out/"
cp "$2" "$out/demo.bin"
codesign -s - "$out"
