// Sotty.app 的入口。代码都在 SottyShell.framework 里，测试 bundle 直接链接它，不用启动 app
// （docs/design/macos-shell.md §4.2）。

import SottyShell

SottyMain.run()
