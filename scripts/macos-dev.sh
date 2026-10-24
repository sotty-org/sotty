#!/bin/bash
# Swift 外壳的开发构建（docs/design/macos-shell.md §4.1）：先 cargo 出 libkelp_ffi.a 和 kelp 命令行，
# 再用 xcodebuild 编 macos/Kelp.xcodeproj 并链接。Xcode 工程自己不调 cargo。
# 用法：scripts/macos-dev.sh [debug|release] [--run | --test] [--update-libs]
#   --run          构建后运行 Kelp.app
#   --test         跑 Swift 单元测试（只有 debug：测试要 @testable import）
#   --update-libs  libkelp_ffi.a 依赖的系统库变了时，改写 macos/Config/RustLibs.xcconfig
# --test 时环境变量 KELP_XCTEST_ONLY 只跑这些测试（xcodebuild 的 -only-testing，空格分隔），例如
# KELP_XCTEST_ONLY=KelpShellTests/RuntimeTests/testKeyLatencyFromSendEventToTheTerminal。
# 产物在 cargo 的 target 目录下：xcode/{Debug,Release}/Kelp.app，DerivedData（含模块缓存）在
# xcode/DerivedData，不写到 ~/Library/Developer/Xcode。
set -euo pipefail
usage() { echo "usage: $1 [debug|release] [--run | --test] [--update-libs]"; }
profile=debug
action=build
update_libs=0
for arg in "$@"; do
    case $arg in
        debug | release) profile=$arg ;;
        --run) action=run ;;
        --test) action=test ;;
        --update-libs) update_libs=1 ;;
        -h | --help) usage "$0"; exit 0 ;;
        *) echo "$0: unknown argument: $arg" >&2; usage "$0" >&2; exit 2 ;;
    esac
done
if [ "$action" = test ] && [ "$profile" = release ]; then
    echo "$0: --test needs a debug build" >&2
    exit 2
fi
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

# 1. kelp-ffi。用 cargo rustc 顺带打印 staticlib 依赖的系统库（产物和 cargo build 的一样）；kelp-ffi
#    没有重编时 cargo 回放缓存的输出，也会带上；万一没有，用上次记下的。kelp-ffi 和 kelp-cli 分两次构建，免得 feature 统一把
#    kelp-ffi 的依赖带进 kelp-cli。
libs_file="$target/xcode/native-static-libs-$profile.txt"
build_ffi() {
    # KELP_FFI_FEATURES：给 kelp-ffi 打开的 feature，例如 frame-stats（帧的统计）。
    cargo rustc ${cargo_flags[@]+"${cargo_flags[@]}"} -p kelp-ffi --lib \
        ${KELP_FFI_FEATURES:+--features "$KELP_FFI_FEATURES"} -- --print native-static-libs \
        2>"$log" || { cat "$log" >&2; exit 1; }
    grep -v -e 'native-static-libs' -e '^note: link against' -e '^$' "$log" >&2 || true
    sed -n 's/^note: native-static-libs: //p' "$log" | tail -1
}
libs=$(build_ffi)
if [ -z "$libs" ] && [ ! -s "$libs_file" ]; then
    # 没打印、也没有记录（第一次用这个脚本、或者 target 被清过一部分）：重编一次 kelp-ffi。
    cargo clean ${cargo_flags[@]+"${cargo_flags[@]}"} -p kelp-ffi
    libs=$(build_ffi)
fi
if [ -n "$libs" ]; then
    printf '%s\n' "$libs" >"$libs_file"
else
    libs=$(cat "$libs_file")
fi
cargo build ${cargo_flags[@]+"${cargo_flags[@]}"} -p kelp-cli

# 2. 系统库清单和 xcconfig 比对。不一致就报错，免得链接时才发现缺符号。
xcconfig=macos/Config/RustLibs.xcconfig
current=$(sed -n 's/^KELP_RUST_NATIVE_LIBS = *//p' "$xcconfig")
if [ "$current" != "$libs" ]; then
    if [ "$update_libs" = 1 ]; then
        sed -i '' "s|^KELP_RUST_NATIVE_LIBS =.*|KELP_RUST_NATIVE_LIBS = $libs|" "$xcconfig"
        [ "$(sed -n 's/^KELP_RUST_NATIVE_LIBS = *//p' "$xcconfig")" = "$libs" ] ||
            { echo "$0: could not update $xcconfig" >&2; exit 1; }
        echo "updated $xcconfig" >&2
    else
        echo "$0: the system libraries libkelp_ffi.a needs changed:" >&2
        echo "  $xcconfig: ${current:-(empty)}" >&2
        echo "  rustc:     $libs" >&2
        echo "run with --update-libs to update $xcconfig, then commit it" >&2
        exit 1
    fi
fi

# 3. xcodebuild。KELP_RUST_LIB_DIR 指向 cargo 的产物；版本号和 package-macos.sh 一样取自 kelp-ffi。
#    OBJROOT 也显式给：xcodebuild 会把 -derivedDataPath 里的 /private/tmp 规整成 /tmp，脚本沙盒按
#    /tmp 放行、内核看到的却是 /private/tmp，Run Script 连自己的脚本文件都读不了（target 在
#    /tmp 下时）。作为 build setting 传进去的路径保持原样。
version=$(cargo pkgid -p kelp-ffi | sed 's/.*[#@]//')
xcode=(
    xcodebuild -quiet
    -project macos/Kelp.xcodeproj -scheme Kelp -configuration "$config"
    -derivedDataPath "$target/xcode/DerivedData"
    -destination platform=macOS
    SYMROOT="$target/xcode"
    OBJROOT="$target/xcode/DerivedData/Build/Intermediates.noindex"
    KELP_RUST_LIB_DIR="$target/$profile"
    MARKETING_VERSION="$version"
)
case $action in
    build) "${xcode[@]}" build ;;
    test)
        # -quiet 只打印失败，结束时从 result bundle 里取个数打印出来。
        results="$target/xcode/TestResults.xcresult"
        rm -rf "$results"
        status=0
        # xctest 跑过 KELP_XCTEST_LIMIT 秒（默认 10 分钟）就 sample 主线程再停掉（xctest-watchdog.sh）。
        only=()
        for t in ${KELP_XCTEST_ONLY:-}; do only+=("-only-testing:$t"); done
        "${xcode[@]}" -resultBundlePath "$results" ${only[@]+"${only[@]}"} test &
        tests=$!
        scripts/xctest-watchdog.sh "$tests" "${KELP_XCTEST_LIMIT:-600}" "$target/xcode/xctest-sample.txt" &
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
        exec "$target/xcode/$config/Kelp.app/Contents/MacOS/Kelp"
        ;;
esac
