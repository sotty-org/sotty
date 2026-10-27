#!/bin/sh
# 生成发布包附带的第三方许可：crate 依赖由 cargo-about 收集，vendor 或移植进来的代码在下面的列表里手动登记。
# 用法：scripts/third-party-licenses.sh [输出文件]（-h 打印用法），默认 <target 目录>/THIRD_PARTY_LICENSES.html。
# 相对路径按调用时的当前目录算。
set -eu
set -o pipefail
usage() { echo "usage: $1 [output-file]"; }
# 以 - 开头的参数不当路径：`--help` 以前会被当成输出文件名写出来。真要用这种名字时写 ./-name。
case ${1:-} in
    -h | --help) usage "$0"; exit 0 ;;
    -*) echo "$0: unknown option: $1" >&2; usage "$0" >&2; exit 2 ;;
esac
[ $# -le 1 ] || { echo "$0: too many arguments" >&2; usage "$0" >&2; exit 2; }
out=${1:-}
case $out in
    "" | /*) ;;
    *) out="$PWD/$out" ;;
esac
cd "$(dirname "$0")/.."
# CARGO_TARGET_DIR、.cargo/config.toml 都可能改 target 目录，以 cargo 自己说的为准。
target=$(cargo metadata --format-version 1 --no-deps |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
[ -n "$target" ] || { echo "cargo metadata did not report a target directory" >&2; exit 1; }
out=${out:-$target/THIRD_PARTY_LICENSES.html}

# 每行：组件名|用在哪里|许可全文路径。新增 vendor 或移植代码时必须在这里登记（见 AGENTS.md「许可」）。
vendored='
alacritty_terminal 0.26.0 (tty, sync, event_loop)|kelp-term|crates/kelp-term/src/pty/LICENSE-APACHE
vte 0.15.0 (parser), used under MIT|kelp-vt|crates/kelp-vt/src/parser/LICENSE-MIT
Unicode Character Database 18.0 (generated tables)|kelp-vt|crates/kelp-vt/LICENSE-UNICODE
Ghostty sprite drawing (commit 765ea37)|kelp-render|crates/kelp-render/LICENSE-ghostty
Ghostty glyph constraints (commit 765ea37, Glyph.zig and renderer/cell.zig constraintWidth)|kelp-render|crates/kelp-render/LICENSE-ghostty
Primer Primitives 7.17.1 (Kelp Light theme colors)|kelp-render|crates/kelp-render/themes/LICENSE-primer
Catppuccin for Ghostty (commit b0b03cc, Catppuccin themes)|kelp-render|crates/kelp-render/themes/LICENSE-catppuccin
Dracula for Ghostty (commit b0e6459, Dracula theme)|kelp-render|crates/kelp-render/themes/LICENSE-dracula
Everforest (commit 85a86eb, Everforest themes)|kelp-render|crates/kelp-render/themes/LICENSE-everforest
gruvbox-community/gruvbox (commit 180ad85, Gruvbox themes)|kelp-render|crates/kelp-render/themes/LICENSE-gruvbox
kanagawa.nvim (commit bb85e4b, Kanagawa Wave theme)|kelp-render|crates/kelp-render/themes/LICENSE-kanagawa
Nord Alacritty (commit 9949642, Nord theme)|kelp-render|crates/kelp-render/themes/LICENSE-nord
onedark.vim (commit 47bec7a, One Dark theme)|kelp-render|crates/kelp-render/themes/LICENSE-one-dark
Rosé Pine for Ghostty (commit d8b4ec0, Rosé Pine themes)|kelp-render|crates/kelp-render/themes/LICENSE-rose-pine
Solarized (commit 62f656a, Solarized themes)|kelp-render|crates/kelp-render/themes/LICENSE-solarized
Ghostty kitty placeholder diacritics table (commit 765ea37)|kelp-vt|crates/kelp-vt/LICENSE-GHOSTTY
Ghostty character width rule (commit 765ea37, src/build/uucode_config.zig WidthComponent)|kelp-vt|crates/kelp-vt/LICENSE-GHOSTTY
Ghostty rectangle checksum (commit 765ea37, src/terminal/xt_checksum.zig)|kelp-vt|crates/kelp-vt/LICENSE-GHOSTTY
uucode 0.2.0 (commit 9d55524, character width rule)|kelp-vt|crates/kelp-vt/LICENSE-uucode
uucode 0.2.0 (commit 9d55524, grapheme break test cases)|kelp-vt|crates/kelp-vt/LICENSE-uucode
VS Code shell integration scripts (commit 74481a3, zsh)|kelp-appcore|crates/kelp-appcore/shell-integration/zsh/LICENSE-vscode.txt
VS Code shell integration scripts (commit 74481a3, bash)|kelp-appcore|crates/kelp-appcore/shell-integration/bash/LICENSE-vscode.txt
'

tmp=$(mktemp)
# 先写到旁边的临时文件，全部成功才换上：中途失败不留下半份许可。
partial="$out.partial.$$"
trap 'rm -f "$tmp" "$partial"' EXIT
cargo about generate about.hbs -o "$tmp"

escape() { sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' "$1"; }

{
    sed '/<\/body>/,$d' "$tmp"
    echo '<h1>Vendored and ported source code</h1>'
    echo "$vendored" | while IFS='|' read -r name used path; do
        [ -n "$name" ] || continue
        [ -f "$path" ] || { echo "missing license file: $path" >&2; exit 1; }
        echo "<h2>$name</h2>"
        echo "<p>Used by: $used</p>"
        echo '<pre>'; escape "$path"; echo '</pre>'
    done
    echo '</body>'
    echo '</html>'
} > "$partial"
mv "$partial" "$out"
echo "wrote $out"
