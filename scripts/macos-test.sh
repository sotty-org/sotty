#!/bin/sh
# Swift 外壳的单元测试（docs/design/macos-shell.md §4.2）：测试 bundle 不设 TEST_HOST，跑在 xctest 进程
# 里，不启动 Sotty.app、不开窗口。其余同 scripts/macos-dev.sh。
exec "$(dirname "$0")/macos-dev.sh" debug --test "$@"
