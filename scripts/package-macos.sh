#!/bin/sh
# 打包 Kelp.app：release 构建的 app 和 `kelp` 命令行、Info.plist、占位图标、shell integration 脚本、
# 第三方许可全文。
# 只做 ad-hoc 签名（不用证书、不公证），只打本机架构。
# 用法：scripts/package-macos.sh [输出目录]，默认 <target 目录>/release/bundle。相对路径按调用时的
# 当前目录算。
set -eu
set -o pipefail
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

# cargo 不把 MACOSX_DEPLOYMENT_TARGET 算进是否重编的判断，上次按别的值编过时不会重新链接。
# 最低版本由最后的链接决定，所以只清掉这两个 crate，依赖不用重编。
cargo clean --release -p kelp-app -p kelp-cli
MACOSX_DEPLOYMENT_TARGET=$min_macos cargo build --release -p kelp-app -p kelp-cli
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

# 图标：现画 1024 的 PNG，缩成 iconset 要的各个尺寸，再合成 icns。
python3 scripts/make-icon.py "$tmp/icon.png"
iconset="$tmp/Kelp.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$tmp/icon.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" "$tmp/icon.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns -o "$app/Contents/Resources/Kelp.icns" "$iconset"

# zsh 的 shell integration 脚本，app 在 Contents/Resources/shell-integration/zsh 里找
# （docs/design/shell-integration.md §6）。cp -R 连同 .zshrc 这类点文件一起拷。
cp -R crates/kelp-app/shell-integration "$app/Contents/Resources/shell-integration"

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
codesign --verify --strict "$stage/Kelp.app"
rm -rf "$final"
mv "$stage/Kelp.app" "$final"
app=$final
# Finder 和 Dock 按修改时间刷新图标缓存。
touch "$app"
echo "wrote $app ($version)"
