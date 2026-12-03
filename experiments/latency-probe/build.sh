#!/bin/sh
# 编出 probe 和 LatencyCapture.app，放到 $1（默认 ./out）。capture 单独打成一个 .app、有自己的
# bundle id：录屏权限给它，不给终端（README）。ad-hoc 签名，每次重新签名以后系统可能要求重新授权。
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/out}
mkdir -p "$out"
cc -O2 -Wall -Wextra -o "$out/probe" "$here/probe.c"
app="$out/LatencyCapture.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
xcrun swiftc -swift-version 5 -O "$here/capture/main.swift" -o "$app/Contents/MacOS/LatencyCapture"
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>dev.sotty.latency-capture</string>
    <key>CFBundleName</key><string>LatencyCapture</string>
    <key>CFBundleExecutable</key><string>LatencyCapture</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1</string>
    <key>LSUIElement</key><true/>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
</dict>
</plist>
PLIST
codesign --force --sign - "$app"
echo "built $out/probe and $app"
