#!/bin/bash
# Swift 外壳的开发构建（docs/design/macos-shell.md §4.1）：先 cargo 出 libsotty_ffi.a 和 sotty 命令行，
# 再用 xcodebuild 编 macos/Sotty.xcodeproj 并链接。Xcode 工程自己不调 cargo。
# 用法：scripts/macos-dev.sh [debug|release] [--run | --test | --install] [--update-libs]
#   --run          构建后运行 Sotty.app
#   --test         跑 Swift 单元测试（只有 debug：测试要 @testable import）
#   --install      构建后装到 /Applications/Sotty.app（只有 release；SOTTY_INSTALL_DIR 换目录）
#   --update-libs  libsotty_ffi.a 依赖的系统库变了时，改写 macos/Config/RustLibs.xcconfig
# --test 时环境变量 SOTTY_XCTEST_ONLY 只跑这些测试（xcodebuild 的 -only-testing，空格分隔），例如
# SOTTY_XCTEST_ONLY=SottyShellTests/RuntimeTests/testKeyLatencyFromSendEventToTheTerminal。
# release 时环境变量 SOTTY_SIGN_IDENTITY 给了钥匙串里的代码签名证书（名字或 SHA-1）的话用它签，重编以后
# 系统给的权限不丢（docs/design/macos-shell.md §4.4）；不给是 ad-hoc。debug 不认它：bundle id 是
# .debug，权限本来就和 release 分开。一般不用给团队号；xcodebuild 要时再设 SOTTY_DEVELOPMENT_TEAM（证书的 OU）。
# 产物在 cargo 的 target 目录下：xcode/{Debug,Release}/Sotty.app，DerivedData（含模块缓存）在
# xcode/DerivedData，不写到 ~/Library/Developer/Xcode。
set -euo pipefail
usage() { echo "usage: $1 [debug|release] [--run | --test | --install] [--update-libs]"; }
profile=debug
action=build
update_libs=0
for arg in "$@"; do
    case $arg in
        debug | release) profile=$arg ;;
        --run) action=run ;;
        --test) action=test ;;
        --install) action=install ;;
        --update-libs) update_libs=1 ;;
        -h | --help) usage "$0"; exit 0 ;;
        *) echo "$0: unknown argument: $arg" >&2; usage "$0" >&2; exit 2 ;;
    esac
done
if [ "$action" = test ] && [ "$profile" = release ]; then
    echo "$0: --test needs a debug build" >&2
    exit 2
fi
if [ "$action" = install ] && [ "$profile" = debug ]; then
    echo "$0: --install needs a release build" >&2
    exit 2
fi
# 装到哪里，和装在那里的 Sotty 是不是正在运行：只看不动它。
install_dir=${SOTTY_INSTALL_DIR:-/Applications}
case $install_dir in
    /*) ;;
    *) install_dir="$PWD/$install_dir" ;;
esac
installed="$install_dir/Sotty.app"
# 比的是文件（-ef 比 inode），不是路径字符串：经 /tmp 和 /private/tmp、符号链接、多余的 / 启动的都认得出。
# ps 给的是相对路径（在可执行文件所在目录里用 ./Sotty 启动）时，按那个进程的 cwd 补全；这要跑 lsof，
# 所以只对名字是 Sotty 的这么做。lsof 取不到 cwd 时当作可能在跑、拒绝：误拒只要用户退出再跑一次，误放
# 会在运行中的 Sotty 底下换掉它的包。进程在这之间已经退出的不算。
refuse_if_running() {
    local exe="$installed/Contents/MacOS/Sotty" pid comm cwd running= unknown=
    [ -e "$exe" ] || return 0
    while read -r pid comm; do
        if [ "${comm#/}" = "$comm" ]; then
            [ "${comm##*/}" = Sotty ] || continue
            cwd=$(lsof -a -p "$pid" -d cwd -Fn 2>/dev/null | sed -n 's/^n//p') || true
            if [ -z "$cwd" ]; then
                ps -p "$pid" >/dev/null && unknown="$unknown $pid"
                continue
            fi
            comm="$cwd/$comm"
        fi
        if [ "$comm" -ef "$exe" ]; then running="$running $pid"; fi
    done < <(ps -axo pid=,comm=)
    if [ -n "$running" ]; then
        echo "$0: $installed is running (pid$running); quit it and run again" >&2
        exit 1
    fi
    if [ -n "$unknown" ]; then
        echo "$0: could not tell whether $installed is running (pid$unknown, started as ./Sotty); quit it and run again" >&2
        exit 1
    fi
}
[ "$action" != install ] || refuse_if_running
cd "$(dirname "$0")/.."

# 0. pbxproj 由 scripts/gen-xcodeproj.py 生成。加了 Swift 文件没重新生成的话，xcodebuild 不报错，只是
#    不编那个文件，所以先比对。
scripts/gen-xcodeproj.py --check

# 最低系统和 Xcode 工程（macos/Config/Shared.xcconfig）一样。cargo 一侧也设，Rust 目标文件和 Swift 的
# 版本一致；由脚本 export，不用 .cargo/config.toml 的 [env]（shell 里设的值会盖掉它，§4.3）。
export MACOSX_DEPLOYMENT_TARGET=14.0
target=$(cargo metadata --format-version 1 --no-deps |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
[ -n "$target" ] || { echo "cargo metadata did not report a target directory" >&2; exit 1; }
case $profile in
    debug) cargo_flags=(); config=Debug ;;
    release) cargo_flags=(--release); config=Release ;;
esac
mkdir -p "$target/xcode"
log=$(mktemp)
trap 'rm -f "$log"' EXIT

# 1. sotty-ffi。用 cargo rustc 顺带打印 staticlib 依赖的系统库（产物和 cargo build 的一样）；sotty-ffi
#    没有重编时 cargo 回放缓存的输出，也会带上；万一没有，用上次记下的。sotty-ffi 和 sotty-cli 分两次构建，免得 feature 统一把
#    sotty-ffi 的依赖带进 sotty-cli。
libs_file="$target/xcode/native-static-libs-$profile.txt"
build_ffi() {
    # SOTTY_FFI_FEATURES：给 sotty-ffi 打开的 feature，例如 frame-stats（帧的统计）。
    cargo rustc ${cargo_flags[@]+"${cargo_flags[@]}"} -p sotty-ffi --lib \
        ${SOTTY_FFI_FEATURES:+--features "$SOTTY_FFI_FEATURES"} -- --print native-static-libs \
        2>"$log" || { cat "$log" >&2; exit 1; }
    grep -v -e 'native-static-libs' -e '^note: link against' -e '^$' "$log" >&2 || true
    sed -n 's/^note: native-static-libs: //p' "$log" | tail -1
}
libs=$(build_ffi)
if [ -z "$libs" ] && [ ! -s "$libs_file" ]; then
    # 没打印、也没有记录（第一次用这个脚本、或者 target 被清过一部分）：重编一次 sotty-ffi。
    cargo clean ${cargo_flags[@]+"${cargo_flags[@]}"} -p sotty-ffi
    libs=$(build_ffi)
fi
if [ -n "$libs" ]; then
    printf '%s\n' "$libs" >"$libs_file"
else
    libs=$(cat "$libs_file")
fi
cargo build ${cargo_flags[@]+"${cargo_flags[@]}"} -p sotty-cli

# 2. 系统库清单和 xcconfig 比对。不一致就报错，免得链接时才发现缺符号。
xcconfig=macos/Config/RustLibs.xcconfig
current=$(sed -n 's/^SOTTY_RUST_NATIVE_LIBS = *//p' "$xcconfig")
if [ "$current" != "$libs" ]; then
    if [ "$update_libs" = 1 ]; then
        sed -i '' "s|^SOTTY_RUST_NATIVE_LIBS =.*|SOTTY_RUST_NATIVE_LIBS = $libs|" "$xcconfig"
        [ "$(sed -n 's/^SOTTY_RUST_NATIVE_LIBS = *//p' "$xcconfig")" = "$libs" ] ||
            { echo "$0: could not update $xcconfig" >&2; exit 1; }
        echo "updated $xcconfig" >&2
    else
        echo "$0: the system libraries libsotty_ffi.a needs changed:" >&2
        echo "  $xcconfig: ${current:-(empty)}" >&2
        echo "  rustc:     $libs" >&2
        echo "run with --update-libs to update $xcconfig, then commit it" >&2
        exit 1
    fi
fi

# 3. xcodebuild。SOTTY_RUST_LIB_DIR 指向 cargo 的产物；版本号和 package-macos.sh 一样取自 sotty-ffi。
#    OBJROOT 也显式给：xcodebuild 会把 -derivedDataPath 里的 /private/tmp 规整成 /tmp，脚本沙盒按
#    /tmp 放行、内核看到的却是 /private/tmp，Run Script 连自己的脚本文件都读不了（target 在
#    /tmp 下时）。作为 build setting 传进去的路径保持原样。
version=$(cargo pkgid -p sotty-ffi | sed 's/.*[#@]//')
xcode=(
    xcodebuild -quiet
    -project macos/Sotty.xcodeproj -scheme Sotty -configuration "$config"
    -derivedDataPath "$target/xcode/DerivedData"
    -destination platform=macOS
    SYMROOT="$target/xcode"
    OBJROOT="$target/xcode/DerivedData/Build/Intermediates.noindex"
    SOTTY_RUST_LIB_DIR="$target/$profile"
    MARKETING_VERSION="$version"
)
sign_identity=
if [ -n "${SOTTY_SIGN_IDENTITY:-}" ] && [ "$SOTTY_SIGN_IDENTITY" != - ]; then
    if [ "$profile" = release ]; then
        sign_identity=$SOTTY_SIGN_IDENTITY
        xcode+=(CODE_SIGN_IDENTITY="$sign_identity" OTHER_CODE_SIGN_FLAGS=--timestamp=none)
        [ -z "${SOTTY_DEVELOPMENT_TEAM:-}" ] || xcode+=(DEVELOPMENT_TEAM="$SOTTY_DEVELOPMENT_TEAM")
    else
        echo "$0: SOTTY_SIGN_IDENTITY is only used for release builds" >&2
    fi
fi
# 用证书签的：核对 designated requirement 不是 cdhash，打印证书的 SHA-1。
check_signature() {
    [ -z "$sign_identity" ] && return
    local app="$target/xcode/$config/Sotty.app"
    scripts/check-signature.sh "$app" "$app/Contents/Frameworks/SottyShell.framework" \
        "$app/Contents/MacOS/sotty-cli"
}
# 装：先拷到目标目录里的临时目录，校验签名，再把旧的挪开、新的挪进去；哪一步失败旧的都还在。
# 退出时（包括中途失败、Ctrl-C、kill）由 finish_install 收尾：旧的已经挪开、新的没挪进去时先挪回来；
# 挪不回来就留着临时目录，告诉用户旧的在哪里，不删。临时目录删不掉（例如里面有锁住的文件）不算失败：
# 新的已经装好时照常结束，只提示残留在哪里。只收一次尾。
stage=
finish_install() {
    [ -n "$stage" ] || return 0
    local dir=$stage
    stage=
    if [ -e "$dir/old.app" ] && [ ! -e "$installed" ]; then
        if ! mv "$dir/old.app" "$installed"; then
            echo "$0: the previous Sotty.app is at $dir/old.app; move it back to $installed" >&2
            return 0
        fi
    fi
    rm -rf "$dir" 2>/dev/null ||
        echo "$0: warning: could not remove $dir; delete it yourself" >&2
}
install_app() {
    local built="$target/xcode/$config/Sotty.app"
    mkdir -p "$install_dir"
    trap 'finish_install; rm -f "$log"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    stage=$(mktemp -d "$install_dir/.Sotty.app.XXXXXX")
    ditto "$built" "$stage/Sotty.app"
    codesign --verify --deep --strict "$stage/Sotty.app"
    # 编的时候可能有人打开了它。
    refuse_if_running
    if [ -e "$installed" ]; then
        mv "$installed" "$stage/old.app"
    fi
    if ! mv "$stage/Sotty.app" "$installed"; then
        echo "$0: could not move the new Sotty.app into $install_dir" >&2
        exit 1
    fi
    finish_install
    # Finder 和 Dock 按修改时间刷新图标缓存。
    touch "$installed"
    echo "installed $installed ($version)"
    if [ -n "$sign_identity" ]; then
        scripts/check-signature.sh "$installed"
    else
        echo "ad-hoc signature: permissions granted to Sotty are lost on every reinstall; set SOTTY_SIGN_IDENTITY to keep them"
    fi
}
case $action in
    build)
        "${xcode[@]}" build
        check_signature
        ;;
    install)
        "${xcode[@]}" build
        check_signature
        install_app
        ;;
    test)
        # -quiet 只打印失败，结束时从 result bundle 里取个数打印出来。
        results="$target/xcode/TestResults.xcresult"
        rm -rf "$results"
        status=0
        # xctest 跑过 SOTTY_XCTEST_LIMIT 秒（默认 10 分钟）就 sample 主线程再停掉（xctest-watchdog.sh）。
        only=()
        for t in ${SOTTY_XCTEST_ONLY:-}; do only+=("-only-testing:$t"); done
        "${xcode[@]}" -resultBundlePath "$results" ${only[@]+"${only[@]}"} test &
        tests=$!
        scripts/xctest-watchdog.sh "$tests" "${SOTTY_XCTEST_LIMIT:-600}" "$target/xcode/xctest-sample.txt" &
        watchdog=$!
        # 后台的命令在非交互的 shell 里忽略 SIGINT：Ctrl-C 时自己停掉它们。
        trap 'kill "$tests" "$watchdog" 2>/dev/null; exit 130' INT TERM
        wait "$tests" || status=$?
        kill "$watchdog" 2>/dev/null || true
        summary="$target/xcode/test-summary.json"
        if xcrun xcresulttool get test-results summary --path "$results" >"$summary" 2>/dev/null; then
            count() { plutil -extract "$1" raw -o - "$summary"; }
            echo "$(count passedTests) passed, $(count failedTests) failed, $(count skippedTests) skipped"
        fi
        exit "$status"
        ;;
    run)
        "${xcode[@]}" build
        check_signature
        exec "$target/xcode/$config/Sotty.app/Contents/MacOS/Sotty"
        ;;
esac
