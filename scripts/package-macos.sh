#!/bin/sh
# 打包 Sotty.app：Swift 外壳（macos/Sotty.xcodeproj）的 Release 构建，链接 release 的 libsotty_ffi.a，
# 带 `sotty` 命令行、shell integration 脚本（这两样由工程的 Run Script 放进去）和第三方许可全文；
# 可执行文件都去掉符号表，dSYM 放在 Sotty.app 旁边。
# 默认 ad-hoc 签名；环境变量 SOTTY_SIGN_IDENTITY 给了证书时用它签（docs/design/macos-shell.md §4.4）：Apple Development
# 证书是本机自用，Developer ID Application 证书是对外分发，开 hardened runtime 以便公证。只打本机架构。
# 用法：scripts/package-macos.sh [输出目录]（-h 打印用法），默认 <target 目录>/release/bundle。相对路径按调用时的
# 当前目录算。
set -eu
set -o pipefail
usage() { echo "usage: $1 [output-directory]"; }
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
out=${out:-$target/release/bundle}
app="$out/Sotty.app"

# 最低支持的系统（用户定的）：取 Xcode 工程的值（macos/Config/Shared.xcconfig，Info.plist 的
# LSMinimumSystemVersion 也是它），Rust 一侧编译时用同一个值。只在打包时设，不放进
# .cargo/config.toml，日常构建不受影响。
min_macos=$(sed -n 's/^MACOSX_DEPLOYMENT_TARGET = *//p' macos/Config/Shared.xcconfig)
[ -n "$min_macos" ] || { echo "Shared.xcconfig does not set MACOSX_DEPLOYMENT_TARGET" >&2; exit 1; }

# 依赖的 panic 位置会把源码的绝对路径编进二进制：$CARGO_HOME/registry/src/<镜像>-<哈希>/<crate>/…，
# 带着用户名和用的是哪个镜像。用 --remap-path-prefix 换成固定的前缀（cargo 1.98 的 trim-paths 还没
# 稳定）。它只改源码路径，改不了 env!("CARGO_MANIFEST_DIR") 这类字面量，所以后面还要用 strings 检查。
# 参数经 CARGO_ENCODED_RUSTFLAGS 传（\037 分隔，路径里有空格也不拆开）。它会盖掉 RUSTFLAGS 和
# config 里的 rustflags，所以这些设了就不打包，免得悄悄丢掉用户的设置。
# CARGO_HOME 是相对路径时 cargo 按自己的当前目录算，脚本已经 cd 到仓库根目录，照这个转成绝对路径。
cargo_home=${CARGO_HOME:-$HOME/.cargo}
case $cargo_home in
    /*) ;;
    *) cargo_home="$PWD/$cargo_home" ;;
esac
# cargo 读的配置：当前目录和每一级上级目录的 .cargo/config.toml，再加 $CARGO_HOME 下的。
rustflags_set_by() {
    dir=$PWD
    while :; do
        set -- "$@" "$dir/.cargo/config.toml" "$dir/.cargo/config"
        [ "$dir" != / ] || break
        dir=$(dirname "$dir")
    done
    for file in "$@" "$cargo_home/config.toml" "$cargo_home/config"; do
        [ -f "$file" ] && grep -q rustflags "$file" && echo "$file"
    done
    env | sed -n -E 's/^(RUSTFLAGS|CARGO_ENCODED_RUSTFLAGS|CARGO_BUILD_RUSTFLAGS|CARGO_TARGET_[A-Z0-9_]+_RUSTFLAGS)=.*/\1/p'
}
set_by=$(rustflags_set_by | sort -u)
[ -z "$set_by" ] || {
    echo "$0: rustflags are already set, and the path remapping below would override them:" >&2
    echo "$set_by" | sed 's/^/  /' >&2
    exit 2
}
# 有几条规则都匹配时 rustc 用最后一条，所以越具体的越往后放：工作区在最前面（CARGO_HOME 可能在
# 工作区里，工作区也可能就是 $HOME）。registry/src 先放一条兜底：全新安装或换了镜像以后，第一次
# 打包时下面的索引目录还没建出来，没有兜底的话依赖路径不会改写，strings 检查就会失败。兜底的结果里
# 留着 <镜像>-<哈希> 这一段，下次打包时才换成 index。
flags=
remap() { flags="$flags${flags:+$(printf '\037')}--remap-path-prefix=$1=$2"; }
remap "$PWD/" ""
# 标准库：装了 rust-src 组件时，rustc 把内联进来的标准库代码的源码路径从 /rustc/<哈希>/ 换回本机的
# <sysroot>/lib/rustlib/src/rust/（【实测】rustc 1.98.1，一个用 BTreeMap 的小程序，不 remap 时
# 3 条，remap 后 0 条）。换回原来的写法。
sysroot=$(rustc --print sysroot)
rustc_hash=$(rustc -vV | sed -n 's/^commit-hash: //p')
[ -n "$rustc_hash" ] || { echo "rustc -vV did not report a commit hash" >&2; exit 1; }
remap "$sysroot/lib/rustlib/src/rust/" "/rustc/$rustc_hash/"
remap "$cargo_home/registry/src/" /cargo/registry/src/
for index in "$cargo_home"/registry/src/*/; do
    [ -d "$index" ] && remap "$index" /cargo/registry/src/index/
done
remap "$cargo_home/git/checkouts/" /cargo/git/checkouts/

# pbxproj 由 scripts/gen-xcodeproj.py 生成，漏了重新生成的话 xcodebuild 不报错，只是少编文件。
scripts/gen-xcodeproj.py --check

# cargo 不把 MACOSX_DEPLOYMENT_TARGET 算进是否重编的判断，上次按别的值编过时不会重新编。只清掉
# 这两个 crate，依赖不用重编（rustflags 变了 cargo 自己会重编）。
# SOTTY_PACKAGED：sotty-appcore 不把开发时找 shell integration 脚本的 crate 目录编进去（paths.rs）。
# sotty-ffi 和 sotty-cli 分两次构建，和 scripts/macos-dev.sh 一样，免得 feature 统一把 sotty-ffi 的
# 依赖带进 sotty-cli。libsotty_ffi.a 要链的系统库（RustLibs.xcconfig）由 macos-dev.sh 核对，这里
# 不再比：少了的话下面链接时就会失败。
cargo clean --release -p sotty-ffi -p sotty-cli
packaged() { MACOSX_DEPLOYMENT_TARGET=$min_macos CARGO_ENCODED_RUSTFLAGS=$flags SOTTY_PACKAGED=1 "$@"; }
packaged cargo build --release -p sotty-ffi --lib
packaged cargo build --release -p sotty-cli
version=$(cargo pkgid -p sotty-ffi | sed 's/.*[#@]//')

# xcodebuild 每次从头编（只留模块缓存），产物不和 macos-dev.sh 的 target/xcode 混。
# DEPLOYMENT_POSTPROCESSING：Xcode 先生成 dSYM，再去掉 app 主程序的符号表，然后签名；framework
# 的在下面自己去。OBJROOT、SYMROOT 显式给的原因见 macos-dev.sh（脚本沙盒和 /private/tmp）。
xbuild="$target/xcode-package"
rm -rf "$xbuild/Products" "$xbuild/Intermediates"
xcodebuild -quiet \
    -project macos/Sotty.xcodeproj -scheme Sotty -configuration Release \
    -derivedDataPath "$xbuild/DerivedData" \
    -destination platform=macOS \
    SYMROOT="$xbuild/Products" \
    OBJROOT="$xbuild/Intermediates" \
    SOTTY_RUST_LIB_DIR="$target/release" \
    MARKETING_VERSION="$version" \
    DEPLOYMENT_POSTPROCESSING=YES \
    build
built="$xbuild/Products/Release"

# 先在 mktemp -d 建的临时目录里组装、签名、校验，全部成功才换掉旧的 Sotty.app：中途失败时旧的
# 还在，也不留半个包。这个目录在用户的临时目录（/var/folders/…/T）下；本机的 mktemp -d 不看
# TMPDIR。脚本被 SIGKILL 时 trap 不运行，组装到一半的包留在那里，不在输出目录里。
tmp=$(mktemp -d)
stage=
trap 'rm -rf "$tmp" ${stage:+"$stage"}' EXIT
final=$app
app="$tmp/Sotty.app"
ditto "$built/Sotty.app" "$app"
ditto "$built/Sotty.app.dSYM" "$tmp/Sotty.app.dSYM"
ditto "$built/SottyShell.framework.dSYM" "$tmp/SottyShell.framework.dSYM"
shell="$app/Contents/Frameworks/SottyShell.framework/Versions/A/SottyShell"
[ -f "$shell" ] || { echo "missing $shell" >&2; exit 1; }

# 命令行工具：Run Script 拷进来的是 cargo 编的原样。主程序叫 Sotty，命令行工具叫 sotty-cli（Otty
# 的做法，用户选的）。app 启动时在 $SOTTY_BIN_DIR 里建一个指向 sotty-cli 的 `sotty` 软链接，zsh 集成
# 把这个目录加进 PATH，用户自己配的 agent hook 调 `sotty`。
# 去掉符号表，包小约 1.9 MB。先用 dsymutil 把符号存成 dSYM，放在输出目录里、不进 .app，崩溃时
# 用它还原函数名（docs/design/sotty-shell.md §11）。release 没开调试信息，dSYM 里只有符号表、没有
# 行号，dsymutil 会警告 "no debug symbols"，这是预期的，只在失败时才打印它的输出。strip 会让
# 签名失效，后面重签。
cli="$app/Contents/MacOS/sotty-cli"
dsymutil "$cli" -o "$tmp/sotty-cli.dSYM" 2>"$tmp/dsymutil.log" ||
    { cat "$tmp/dsymutil.log" >&2; exit 1; }
strip "$cli"
# SottyShell.framework：Xcode 不去它的符号表（【推断】它设了 SKIP_INSTALL，不做安装后处理），
# 这里只去局部符号（-x），导出的符号 app 要用。dSYM 是 Xcode 在这之前生成的，UUID 不变。
strip -x "$shell"

# dSYM 要和包里的可执行文件对得上（UUID 一样），否则还原不了崩溃的函数名。
uuid() { dwarfdump --uuid "$1" | awk '{ print $2 }' | sort; }
for pair in "Contents/MacOS/Sotty|Sotty.app.dSYM" "Contents/MacOS/sotty-cli|sotty-cli.dSYM" \
    "Contents/Frameworks/SottyShell.framework/Versions/A/SottyShell|SottyShell.framework.dSYM"; do
    bin=${pair%%|*}
    dsym=${pair#*|}
    [ "$(uuid "$app/$bin")" = "$(uuid "$tmp/$dsym")" ] ||
        { echo "$dsym does not match $bin" >&2; exit 1; }
done

# 包里不能有本机的绝对路径（$HOME、工作区、CARGO_HOME）。strings 把相邻的字符串连成一行，所以按子串
# 找，报错时从路径开头打印一段。包里每个 Mach-O 都查。
find "$app" -type f | while read -r bin; do
    file -b "$bin" | grep -q Mach-O || continue
    leaks=$(strings -a "$bin" |
        HOME_DIR=$HOME WORKSPACE=$PWD CARGO_HOME_DIR=$cargo_home perl -ne '
        chomp;
        for my $dir ($ENV{HOME_DIR}, $ENV{WORKSPACE}, $ENV{CARGO_HOME_DIR}) {
            my $at = index($_, $dir);
            if ($at >= 0) { print substr($_, $at, 160), "\n"; last }
        }')
    [ -z "$leaks" ] || {
        echo "${bin#"$app/"} contains absolute paths from this machine:" >&2
        echo "$leaks" | head -20 >&2
        exit 1
    }
done

# Info.plist 由 Xcode 按 macos/App/Info.plist 和 xcconfig 生成，核对版本号和最低系统。
plist="$app/Contents/Info.plist"
plutil -lint -s "$plist"
[ "$(plutil -extract CFBundleShortVersionString raw -o - "$plist")" = "$version" ] ||
    { echo "Info.plist does not have version $version" >&2; exit 1; }
[ "$(plutil -extract LSMinimumSystemVersion raw -o - "$plist")" = "$min_macos" ] ||
    { echo "Info.plist does not have minimum system $min_macos" >&2; exit 1; }

# shell integration 脚本，app 在 Contents/Resources/shell-integration/<shell> 里找
# （docs/design/shell-integration.md §6）。少了哪个文件，app 只写一条 warn、那种 shell 的新 tab 不注入，
# 所以在这里检查，缺了就打包失败。
for file in zsh/.zshenv zsh/.zprofile zsh/.zshrc zsh/.zlogin bash/sotty.bash fish/sotty.fish; do
    [ -f "$app/Contents/Resources/shell-integration/$file" ] ||
        { echo "missing shell integration script: $file" >&2; exit 1; }
done

scripts/third-party-licenses.sh "$app/Contents/Resources/THIRD_PARTY_LICENSES.html"

# 签名。sotty-cli 和 framework 去了符号表、Resources 里加了许可，所以重签：由里到外，先签 sotty-cli
# （标识用固定的 bundle id 式名字）和 framework，再签整个包（不加 --deep）。工程不开 hardened
# runtime、没有 entitlements，重签和 Xcode 签的等价（【实测】两边 flags 都是 0x2(adhoc)，没有 runtime；
# Xcode 签的 app 带一个空的 entitlements 字典，重签后没有，效果一样）。公证不在这里做，由发布流水线
# （apple-developer 的 `asc notarize sotty`）调这个脚本打包后再做。
# 默认 ad-hoc（"-"）：系统给的权限（TCC）按 cdhash 认，每次重编都丢。SOTTY_SIGN_IDENTITY 给了钥匙串里
# 的代码签名证书（名字或 SHA-1）时用它签，权限按 bundle id 加证书认，重编不丢；签完核对 designated
# requirement 不是 cdhash，打印证书的 SHA-1；不连时间戳服务器（--timestamp=none）。
# Developer ID Application 证书是对外分发用的，公证要求每个可执行件都开 hardened runtime、带时间戳。
# hardened runtime 下，终端里跑的程序要麦克风、摄像头、Apple Events 等权限时算在 Sotty 头上，
# Sotty.entitlements 声明了这些，否则系统直接拒绝、不弹框。
identity=${SOTTY_SIGN_IDENTITY:--}
entitlements=
case $identity in
    -) signing= ;;
    "Developer ID Application"*)
        signing="--options runtime --timestamp"
        entitlements=macos/App/Sotty.entitlements
        ;;
    *) signing=--timestamp=none ;;
esac
# shellcheck disable=SC2086 # $signing 是要拆开的几个参数
sign() { codesign --force --sign "$identity" $signing "$@"; }
sign --identifier com.hjdmlabs.sotty.cli "$cli"
sign "$app/Contents/Frameworks/SottyShell.framework"
sign ${entitlements:+--entitlements "$entitlements"} "$app"
codesign --verify --deep --strict "$app"
[ "$identity" = - ] ||
    scripts/check-signature.sh "$app" "$app/Contents/Frameworks/SottyShell.framework" "$cli"

# 换上新包：先拷到输出目录里的隐藏目录（临时目录和输出目录可能不在同一个卷上），再改名。只有在
# 这次拷贝的几秒内被 SIGKILL，才会在输出目录里留下 .Sotty.app.XXXXXX，可以直接删掉。
# Sotty.dSYM 是 winit 前端时的旧名字，一起删掉。
dsyms="Sotty.app.dSYM SottyShell.framework.dSYM sotty-cli.dSYM"
mkdir -p "$out"
stage=$(mktemp -d "$out/.Sotty.app.XXXXXX")
ditto "$app" "$stage/Sotty.app"
for dsym in $dsyms; do ditto "$tmp/$dsym" "$stage/$dsym"; done
codesign --verify --deep --strict "$stage/Sotty.app"
rm -rf "$final" "$out/Sotty.dSYM"
for dsym in $dsyms; do rm -rf "${out:?}/$dsym"; done
mv "$stage/Sotty.app" "$final"
for dsym in $dsyms; do mv "$stage/$dsym" "$out/"; done
app=$final
# Finder 和 Dock 按修改时间刷新图标缓存。
touch "$app"
echo "wrote $app ($version) and its dSYMs in $out"
