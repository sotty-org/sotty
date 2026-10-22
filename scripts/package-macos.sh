#!/bin/sh
# 打包 Kelp.app：release 构建的 app 和 `kelp` 命令行（去掉符号表）、Info.plist、图标、shell
# integration 脚本、第三方许可全文；两个可执行文件的 dSYM 放在 Kelp.app 旁边。
# 只做 ad-hoc 签名（不用证书、不公证），只打本机架构。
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
app="$out/Kelp.app"

# 最低支持的系统（用户定的）。编译时的 deployment target 和 Info.plist 用同一个值；只在这里设，
# 不放进 .cargo/config.toml，日常构建不受影响。
min_macos=14.0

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

# cargo 不把 MACOSX_DEPLOYMENT_TARGET 算进是否重编的判断，上次按别的值编过时不会重新链接。
# 最低版本由最后的链接决定，所以只清掉这两个 crate，依赖不用重编（rustflags 变了 cargo 自己会重编）。
cargo clean --release -p kelp-app -p kelp-cli
# KELP_PACKAGED：kelp-appcore 不把开发时找 shell integration 脚本的 crate 目录编进去（paths.rs）。
MACOSX_DEPLOYMENT_TARGET=$min_macos CARGO_ENCODED_RUSTFLAGS=$flags KELP_PACKAGED=1 \
    cargo build --release -p kelp-app -p kelp-cli
version=$(cargo pkgid -p kelp-app | sed 's/.*[#@]//')

# 先在 mktemp -d 建的临时目录里组装、签名、校验，全部成功才换掉旧的 Kelp.app：中途失败时旧的
# 还在，也不留半个包。这个目录在用户的临时目录（/var/folders/…/T）下；本机的 mktemp -d 不看
# TMPDIR。脚本被 SIGKILL 时 trap 不运行，组装到一半的包留在那里，不在输出目录里。
tmp=$(mktemp -d)
stage=
trap 'rm -rf "$tmp" ${stage:+"$stage"}' EXIT
final=$app
app="$tmp/Kelp.app"

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# 两个可执行文件放在一起，打包时改名（cargo 的 bin 名还是 kelp-app、kelp）：主程序叫 Kelp，
# 命令行工具叫 kelp-cli（Otty 的做法，用户选的）。app 启动时在 $KELP_BIN_DIR 里建一个指向
# kelp-cli 的 `kelp` 软链接，zsh 集成把这个目录加进 PATH，用户自己配的 agent hook 调 `kelp`。
cp "$target/release/kelp-app" "$app/Contents/MacOS/Kelp"
cp "$target/release/kelp" "$app/Contents/MacOS/kelp-cli"

# 去掉符号表，包小约 1.9 MB。先用 dsymutil 把符号存成 dSYM，放在输出目录里、不进 .app，崩溃时
# 用它还原函数名（docs/design/kelp-shell.md §11）。release 没开调试信息，dSYM 里只有符号表、没有
# 行号，dsymutil 会警告 "no debug symbols"，这是预期的，只在失败时才打印它的输出。strip 会让
# 链接器的签名失效，所以放在 codesign 之前。
for bin in Kelp kelp-cli; do
    dsymutil "$app/Contents/MacOS/$bin" -o "$tmp/$bin.dSYM" 2>"$tmp/dsymutil.log" ||
        { cat "$tmp/dsymutil.log" >&2; exit 1; }
    strip "$app/Contents/MacOS/$bin"
done

# 包里不能有本机的绝对路径（$HOME、工作区、CARGO_HOME）。strings 把相邻的字符串连成一行，所以按子串
# 找，报错时从路径开头打印一段。
for bin in Kelp kelp-cli; do
    leaks=$(strings -a "$app/Contents/MacOS/$bin" |
        HOME_DIR=$HOME WORKSPACE=$PWD CARGO_HOME_DIR=$cargo_home perl -ne '
        chomp;
        for my $dir ($ENV{HOME_DIR}, $ENV{WORKSPACE}, $ENV{CARGO_HOME_DIR}) {
            my $at = index($_, $dir);
            if ($at >= 0) { print substr($_, $at, 160), "\n"; last }
        }')
    [ -z "$leaks" ] || {
        echo "$bin contains absolute paths from this machine:" >&2
        echo "$leaks" | head -20 >&2
        exit 1
    }
done

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>Kelp</string>
	<key>CFBundleExecutable</key>
	<string>Kelp</string>
	<key>CFBundleIconFile</key>
	<string>Kelp</string>
	<key>CFBundleIdentifier</key>
	<string>com.hjdmlabs.kelp</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>Kelp</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$version</string>
	<key>CFBundleVersion</key>
	<string>$version</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.developer-tools</string>
	<key>LSMinimumSystemVersion</key>
	<string>$min_macos</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
</dict>
</plist>
EOF
plutil -lint -s "$app/Contents/Info.plist"

# 图标：assets/icon 里提交好的 icns，由 scripts/make-icon.py 生成。
cp assets/icon/Kelp.icns "$app/Contents/Resources/Kelp.icns"

# zsh 的 shell integration 脚本，app 在 Contents/Resources/shell-integration/zsh 里找
# （docs/design/shell-integration.md §6）。cp -R 连同 .zshrc 这类点文件一起拷。少了哪个启动文件，
# app 只写一条 warn、新 tab 不注入，所以在这里检查，缺了就打包失败。
cp -R crates/kelp-appcore/shell-integration "$app/Contents/Resources/shell-integration"
for file in .zshenv .zprofile .zshrc .zlogin; do
    [ -f "$app/Contents/Resources/shell-integration/zsh/$file" ] ||
        { echo "missing shell integration script: zsh/$file" >&2; exit 1; }
done

scripts/third-party-licenses.sh "$app/Contents/Resources/THIRD_PARTY_LICENSES.html"

# ad-hoc 签名：链接器给可执行文件签的名不包括 Info.plist 和资源，`codesign -v` 校验整个包会
# 失败，标识也是每次构建都变的 kelp_app-<hash>。整个包重签一次，标识换成 bundle id。不用证书，
# 不是 Developer ID 签名，也不公证。
codesign --force --sign - --identifier com.hjdmlabs.kelp.cli "$app/Contents/MacOS/kelp-cli"
codesign --force --sign - "$app"
codesign --verify --strict "$app"

# 换上新包：先拷到输出目录里的隐藏目录（临时目录和输出目录可能不在同一个卷上），再改名。只有在
# 这次拷贝的几秒内被 SIGKILL，才会在输出目录里留下 .Kelp.app.XXXXXX，可以直接删掉。
mkdir -p "$out"
stage=$(mktemp -d "$out/.Kelp.app.XXXXXX")
ditto "$app" "$stage/Kelp.app"
ditto "$tmp/Kelp.dSYM" "$stage/Kelp.dSYM"
ditto "$tmp/kelp-cli.dSYM" "$stage/kelp-cli.dSYM"
codesign --verify --strict "$stage/Kelp.app"
rm -rf "$final" "$out/Kelp.dSYM" "$out/kelp-cli.dSYM"
mv "$stage/Kelp.app" "$final"
mv "$stage/Kelp.dSYM" "$stage/kelp-cli.dSYM" "$out/"
app=$final
# Finder 和 Dock 按修改时间刷新图标缓存。
touch "$app"
echo "wrote $app ($version) and its dSYMs in $out"
