#!/usr/bin/env bash
# Build libghostty-vt (static + shared) into ../.tools/ghostty-vt-out using a local Zig 0.16.0.
# Nothing is installed globally. Re-runnable.
#
# Why the fetch loop: behind an HTTP proxy, Zig 0.16's package fetcher failed with
# "invalid HTTP response: HttpConnectionClosing" for every dependency. Workaround:
# download each failing URL with curl and seed Zig's package cache via `zig fetch <file>`.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
T="$(cd "$HERE/.." && pwd)/.tools"
ZIG_VER=0.16.0
GHOSTTY_COMMIT="${GHOSTTY_COMMIT:-765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb}"
mkdir -p "$T"
ZIG="$T/zig-aarch64-macos-$ZIG_VER/zig"
if [ ! -x "$ZIG" ]; then
  curl -sSLf -o "$T/zig.tar.xz" "https://ziglang.org/download/$ZIG_VER/zig-aarch64-macos-$ZIG_VER.tar.xz"
  echo "b23d70deaa879b5c2d486ed3316f7eaa53e84acf6fc9cc747de152450d401489  $T/zig.tar.xz" | shasum -a 256 -c -
  tar -C "$T" -xf "$T/zig.tar.xz" && rm "$T/zig.tar.xz"
fi
if [ ! -d "$T/ghostty" ]; then
  git clone --depth 1 https://github.com/ghostty-org/ghostty.git "$T/ghostty"
fi
echo "ghostty commit: $(git -C "$T/ghostty" rev-parse HEAD) (report was produced at $GHOSTTY_COMMIT)"
export ZIG_GLOBAL_CACHE_DIR="$T/zig-cache"
DL="$T/deps-dl"; mkdir -p "$DL"
cd "$T/ghostty"
for i in $(seq 1 30); do
  set +e
  out=$("$ZIG" build -Demit-lib-vt -Doptimize=ReleaseFast -Demit-xcframework=false --prefix "$T/ghostty-vt-out" 2>&1)
  rc=$?
  set -e
  if [ $rc -eq 0 ]; then echo "libghostty-vt built: $T/ghostty-vt-out/lib"; exit 0; fi
  urls=$(echo "$out" | grep -o '"https\?://[^"]*"' | tr -d '"' | sort -u || true)
  if [ -z "$urls" ]; then echo "$out" | tail -40; echo "BUILD FAILED (not a fetch error)"; exit 1; fi
  for u in $urls; do
    f="$DL/$(echo "$u" | sed 's#[^A-Za-z0-9._-]#_#g')"
    case "$u" in *.tar.xz) f="$f.tar.xz";; *.tar.zst) f="$f.tar.zst";; *) f="$f.tar.gz";; esac
    [ -f "$f" ] || curl -sSLf -o "$f" "$u"
    echo "seeding zig cache: $u"; "$ZIG" fetch "$f" >/dev/null
  done
done
echo "gave up after 30 rounds"; exit 1
