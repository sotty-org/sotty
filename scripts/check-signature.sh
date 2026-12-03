#!/bin/sh
# 核对用证书签的包（SOTTY_SIGN_IDENTITY，docs/design/macos-shell.md §4.4）：每个签过名的路径，designated
# requirement 都不能是 cdhash 形式。cdhash 每次重编都变，系统给的权限（TCC）按它认的话，重编就丢。
# 再打印第一个路径的签名证书的 SHA-1，每次打包比一下，确认用的是同一张证书。
# 用法：scripts/check-signature.sh <app> [签过名的路径…]
set -eu
[ $# -ge 1 ] || { echo "usage: $0 app [signed-path...]" >&2; exit 2; }
for path in "$@"; do
    dr=$(codesign -d -r- "$path" 2>/dev/null | sed -n 's/^\(# \)\{0,1\}designated => //p')
    [ -n "$dr" ] || { echo "$path: no designated requirement" >&2; exit 1; }
    case $dr in
        *cdhash*)
            echo "$path: the designated requirement is a cdhash, granted permissions would not survive a rebuild:" >&2
            echo "  $dr" >&2
            exit 1
            ;;
    esac
    echo "${path##*/}: designated => $dr"
done
certs=$(mktemp -d)
trap 'rm -rf "$certs"' EXIT
codesign -d --extract-certificates="$certs/cert" "$1" 2>/dev/null
[ -f "$certs/cert0" ] || { echo "$1: no signing certificate" >&2; exit 1; }
echo "certificate SHA-1: $(shasum -a 1 "$certs/cert0" | cut -d' ' -f1 | tr a-f A-F)"
