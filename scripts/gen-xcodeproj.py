#!/usr/bin/env python3
# 生成 macos/Sotty.xcodeproj/project.pbxproj（docs/design/macos-shell.md §4.1）。pbxproj 不手改：加、删、
# 改名 Swift 文件以后跑一次，把生成的 pbxproj 一起提交；合并时冲突了，合完再跑一次。
#   scripts/gen-xcodeproj.py           重新生成
#   scripts/gen-xcodeproj.py --check   和提交的比对，不一致时退出码 1（scripts/macos-dev.sh 先跑这个）
# 文件列表都是扫描目录、排序得到的：macos/SottyShell/*.swift、macos/SottyShellTests/*.swift、
# macos/Config/*.xcconfig、crates/sotty-appcore/shell-integration/{zsh,bash,fish}/*。对象 ID 由名字的 md5 算出，
# 同一个文件在哪个分支生成 ID 都一样。只用 Python 标准库。
import hashlib
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MACOS = ROOT / "macos"
PBXPROJ = MACOS / "Sotty.xcodeproj/project.pbxproj"
SCRIPTS_DIR = ROOT / "crates/sotty-appcore/shell-integration"


def files(directory, pattern):
    return sorted(p.name for p in directory.glob(pattern) if p.is_file())


SHELL_SRC = files(MACOS / "SottyShell", "*.swift")
TEST_SRC = files(MACOS / "SottyShellTests", "*.swift")
CONFIGS = files(MACOS / "Config", "*.xcconfig")
# 每种 shell 的脚本，写成 <shell>/<文件>。pathlib 的 * 也匹配点文件。
SCRIPTS = [f"{shell}/{f}" for shell in ("zsh", "bash", "fish") for f in files(SCRIPTS_DIR / shell, "*")]

# Run Script 阶段的脚本正文。
SCRIPT = f"""# 命令行工具和 shell integration 脚本放进 app（docs/design/macos-shell.md §3.9、§4.1）。
# Copy Files 阶段不能改名，cargo 编出来的是 sotty，包里要叫 sotty-cli（主程序叫 Sotty，APFS 默认不分
# 大小写）。输入和输出逐个文件声明（脚本沙盒只让碰声明过的）；文件列表由 scripts/gen-xcodeproj.py
# 扫描 shell-integration 下的 zsh、bash、fish 生成，那里加了文件要重新生成，sotty-appcore 的测试会检查。
set -eu
cli="$TARGET_BUILD_DIR/$EXECUTABLE_FOLDER_PATH/sotty-cli"
# 要在 app 整体签名之前签好里面的可执行文件。codesign 会在文件旁边写临时文件，沙盒不让在包里写
# 没声明的文件，所以先在 TEMP_DIR 里签好再拷进去。先删再拷：沙盒里 ditto 不能覆盖已有的文件。
# 标识写死：不写时 codesign 按文件名加二进制的 UUID 取，每次重编都变；用证书签时它进 designated
# requirement，变了系统给的权限就对不上（docs/design/macos-shell.md §4.4）。
signed="$TEMP_DIR/sotty-cli"
rm -f "$signed" "$cli"
cp "$SOTTY_RUST_LIB_DIR/sotty" "$signed"
codesign --force --sign "${{EXPANDED_CODE_SIGN_IDENTITY:--}}" --timestamp=none \\
    --identifier com.hjdmlabs.sotty.cli "$signed"
cp "$signed" "$cli"
src="$SRCROOT/../crates/sotty-appcore/shell-integration"
dst="$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/shell-integration"
for file in {" ".join(SCRIPTS)}; do
    mkdir -p "$dst/${{file%/*}}"
    rm -f "$dst/$file"
    cp "$src/$file" "$dst/$file"
done
"""


def oid(name):
    return hashlib.md5(("sotty:" + name).encode()).hexdigest()[:24].upper()


def quote(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


def generate():
    out = []
    w = out.append

    w("// !$*UTF8*$!")
    w("{")
    w("\tarchiveVersion = 1;")
    w("\tclasses = {")
    w("\t};")
    w("\tobjectVersion = 77;")
    w("\tobjects = {")
    w("")
    w("/* Begin PBXBuildFile section */")
    for f in SHELL_SRC + TEST_SRC + ["main.swift"]:
        w(f"\t\t{oid('bf:'+f)} /* {f} in Sources */ = {{isa = PBXBuildFile; fileRef = {oid('fr:'+f)} /* {f} */; }};")
    w(f"\t\t{oid('bf:Sotty.icns')} /* Sotty.icns in Resources */ = {{isa = PBXBuildFile; fileRef = {oid('fr:Sotty.icns')} /* Sotty.icns */; }};")
    w(f"\t\t{oid('bf:fw-app')} /* SottyShell.framework in Frameworks */ = {{isa = PBXBuildFile; fileRef = {oid('fr:SottyShell.framework')} /* SottyShell.framework */; }};")
    w(f"\t\t{oid('bf:fw-embed')} /* SottyShell.framework in Embed Frameworks */ = {{isa = PBXBuildFile; fileRef = {oid('fr:SottyShell.framework')} /* SottyShell.framework */; settings = {{ATTRIBUTES = (CodeSignOnCopy, RemoveHeadersOnCopy, ); }}; }};")
    w(f"\t\t{oid('bf:fw-tests')} /* SottyShell.framework in Frameworks */ = {{isa = PBXBuildFile; fileRef = {oid('fr:SottyShell.framework')} /* SottyShell.framework */; }};")
    w("/* End PBXBuildFile section */")
    w("")
    w("/* Begin PBXContainerItemProxy section */")
    for name, target in [("proxy-app", "SottyShell"), ("proxy-tests", "SottyShell"), ("proxy-tests-app", "Sotty")]:
        w(f"\t\t{oid(name)} /* PBXContainerItemProxy */ = {{")
        w("\t\t\tisa = PBXContainerItemProxy;")
        w(f"\t\t\tcontainerPortal = {oid('project')} /* Project object */;")
        w("\t\t\tproxyType = 1;")
        w(f"\t\t\tremoteGlobalIDString = {oid('target:'+target)};")
        w(f"\t\t\tremoteInfo = {target};")
        w("\t\t};")
    w("/* End PBXContainerItemProxy section */")
    w("")
    w("/* Begin PBXCopyFilesBuildPhase section */")
    w(f"\t\t{oid('phase:embed')} /* Embed Frameworks */ = {{")
    w("\t\t\tisa = PBXCopyFilesBuildPhase;")
    w("\t\t\tbuildActionMask = 2147483647;")
    w('\t\t\tdstPath = "";')
    w("\t\t\tdstSubfolderSpec = 10;")
    w("\t\t\tfiles = (")
    w(f"\t\t\t\t{oid('bf:fw-embed')} /* SottyShell.framework in Embed Frameworks */,")
    w("\t\t\t);")
    w('\t\t\tname = "Embed Frameworks";')
    w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
    w("\t\t};")
    w("/* End PBXCopyFilesBuildPhase section */")
    w("")
    w("/* Begin PBXFileReference section */")

    def file_ref(name, path, ftype, tree='"<group>"', extra=""):
        p = f'"{path}"' if any(c in path for c in " +-") or path.startswith(".") else path
        w(f"\t\t{oid('fr:'+name)} /* {name} */ = {{isa = PBXFileReference; lastKnownFileType = {ftype}; {extra}path = {p}; sourceTree = {tree}; }};")

    for f in SHELL_SRC + TEST_SRC + ["main.swift"]:
        file_ref(f, f, "sourcecode.swift")
    file_ref("Info.plist", "Info.plist", "text.plist.xml")
    file_ref("module.modulemap", "module.modulemap", '"sourcecode.module-map"')
    file_ref("CSotty.h", "CSotty.h", "sourcecode.c.h")
    for c in CONFIGS:
        file_ref(c, c, "text.xcconfig")
    file_ref("Sotty.icns", "../assets/icon/Sotty.icns", "image.icns", tree="SOURCE_ROOT", extra="name = Sotty.icns; ")
    w(f"\t\t{oid('fr:Sotty.app')} /* Sotty.app */ = {{isa = PBXFileReference; explicitFileType = wrapper.application; includeInIndex = 0; path = Sotty.app; sourceTree = BUILT_PRODUCTS_DIR; }};")
    w(f"\t\t{oid('fr:SottyShell.framework')} /* SottyShell.framework */ = {{isa = PBXFileReference; explicitFileType = wrapper.framework; includeInIndex = 0; path = SottyShell.framework; sourceTree = BUILT_PRODUCTS_DIR; }};")
    w(f"\t\t{oid('fr:SottyShellTests.xctest')} /* SottyShellTests.xctest */ = {{isa = PBXFileReference; explicitFileType = wrapper.cfbundle; includeInIndex = 0; path = SottyShellTests.xctest; sourceTree = BUILT_PRODUCTS_DIR; }};")
    w("/* End PBXFileReference section */")
    w("")
    w("/* Begin PBXFrameworksBuildPhase section */")
    for name, refs in [("app", [("fw-app", "SottyShell.framework in Frameworks")]), ("shell", []), ("tests", [("fw-tests", "SottyShell.framework in Frameworks")])]:
        w(f"\t\t{oid('phase:fw:'+name)} /* Frameworks */ = {{")
        w("\t\t\tisa = PBXFrameworksBuildPhase;")
        w("\t\t\tbuildActionMask = 2147483647;")
        w("\t\t\tfiles = (")
        for b, c in refs:
            w(f"\t\t\t\t{oid('bf:'+b)} /* {c} */,")
        w("\t\t\t);")
        w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
        w("\t\t};")
    w("/* End PBXFrameworksBuildPhase section */")
    w("")
    w("/* Begin PBXGroup section */")

    def group(name, children, path=None, gname=None):
        w(f"\t\t{oid('group:'+name)} /* {gname or name} */ = {{")
        w("\t\t\tisa = PBXGroup;")
        w("\t\t\tchildren = (")
        for cid, cname in children:
            w(f"\t\t\t\t{cid} /* {cname} */,")
        w("\t\t\t);")
        if path:
            w(f"\t\t\tpath = {path};")
        if gname:
            w(f"\t\t\tname = {gname};")
        w('\t\t\tsourceTree = "<group>";')
        w("\t\t};")

    group("root", [(oid("group:" + g), g) for g in ["App", "SottyShell", "SottyShellTests", "Config", "Resources", "Products"]])
    group("App", [(oid("fr:main.swift"), "main.swift"), (oid("fr:Info.plist"), "Info.plist")], path="App")
    group("SottyShell", [(oid("fr:" + f), f) for f in SHELL_SRC] + [(oid("group:CSotty"), "CSotty")], path="SottyShell")
    group("CSotty", [(oid("fr:module.modulemap"), "module.modulemap"), (oid("fr:CSotty.h"), "CSotty.h")], path="CSotty")
    group("SottyShellTests", [(oid("fr:" + f), f) for f in TEST_SRC], path="SottyShellTests")
    group("Config", [(oid("fr:" + c), c) for c in CONFIGS], path="Config")
    group("Resources", [(oid("fr:Sotty.icns"), "Sotty.icns")], gname="Resources")
    group("Products", [(oid("fr:" + p), p) for p in ["Sotty.app", "SottyShell.framework", "SottyShellTests.xctest"]], gname="Products")
    w("/* End PBXGroup section */")
    w("")
    w("/* Begin PBXNativeTarget section */")

    def target(name, phases, deps, product, ptype):
        w(f"\t\t{oid('target:'+name)} /* {name} */ = {{")
        w("\t\t\tisa = PBXNativeTarget;")
        w(f"\t\t\tbuildConfigurationList = {oid('cfglist:'+name)} /* Build configuration list for PBXNativeTarget \"{name}\" */;")
        w("\t\t\tbuildPhases = (")
        for pid, pname in phases:
            w(f"\t\t\t\t{oid(pid)} /* {pname} */,")
        w("\t\t\t);")
        w("\t\t\tbuildRules = (")
        w("\t\t\t);")
        w("\t\t\tdependencies = (")
        for d in deps:
            w(f"\t\t\t\t{oid('dep:'+d)} /* PBXTargetDependency */,")
        w("\t\t\t);")
        w(f"\t\t\tname = {name};")
        w(f"\t\t\tproductName = {name};")
        w(f"\t\t\tproductReference = {oid('fr:'+product)} /* {product} */;")
        w(f'\t\t\tproductType = "{ptype}";')
        w("\t\t};")

    target("Sotty", [("phase:src:app", "Sources"), ("phase:fw:app", "Frameworks"), ("phase:res:app", "Resources"), ("phase:embed", "Embed Frameworks"), ("phase:script:app", "Copy Command Line Tool and Shell Integration")], ["app"], "Sotty.app", "com.apple.product-type.application")
    target("SottyShell", [("phase:src:shell", "Sources"), ("phase:fw:shell", "Frameworks")], [], "SottyShell.framework", "com.apple.product-type.framework")
    target("SottyShellTests", [("phase:src:tests", "Sources"), ("phase:fw:tests", "Frameworks")], ["tests", "tests-app"], "SottyShellTests.xctest", "com.apple.product-type.bundle.unit-test")
    w("/* End PBXNativeTarget section */")
    w("")
    w("/* Begin PBXProject section */")
    w(f"\t\t{oid('project')} /* Project object */ = {{")
    w("\t\t\tisa = PBXProject;")
    w("\t\t\tattributes = {")
    w("\t\t\t\tBuildIndependentTargetsInParallel = 1;")
    w("\t\t\t\tLastSwiftUpdateCheck = 2710;")
    w("\t\t\t\tLastUpgradeCheck = 2710;")
    w("\t\t\t};")
    w(f"\t\t\tbuildConfigurationList = {oid('cfglist:project')} /* Build configuration list for PBXProject \"Sotty\" */;")
    w("\t\t\tdevelopmentRegion = en;")
    w("\t\t\thasScannedForEncodings = 0;")
    w("\t\t\tknownRegions = (")
    w("\t\t\t\ten,")
    w("\t\t\t\tBase,")
    w("\t\t\t);")
    w(f"\t\t\tmainGroup = {oid('group:root')};")
    w("\t\t\tminimizedProjectReferenceProxies = 1;")
    w("\t\t\tpreferredProjectObjectVersion = 77;")
    w(f"\t\t\tproductRefGroup = {oid('group:Products')} /* Products */;")
    w('\t\t\tprojectDirPath = "";')
    w('\t\t\tprojectRoot = "";')
    w("\t\t\ttargets = (")
    for t in ["Sotty", "SottyShell", "SottyShellTests"]:
        w(f"\t\t\t\t{oid('target:'+t)} /* {t} */,")
    w("\t\t\t);")
    w("\t\t};")
    w("/* End PBXProject section */")
    w("")
    w("/* Begin PBXResourcesBuildPhase section */")
    w(f"\t\t{oid('phase:res:app')} /* Resources */ = {{")
    w("\t\t\tisa = PBXResourcesBuildPhase;")
    w("\t\t\tbuildActionMask = 2147483647;")
    w("\t\t\tfiles = (")
    w(f"\t\t\t\t{oid('bf:Sotty.icns')} /* Sotty.icns in Resources */,")
    w("\t\t\t);")
    w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
    w("\t\t};")
    w("/* End PBXResourcesBuildPhase section */")
    w("")
    w("/* Begin PBXShellScriptBuildPhase section */")
    inputs = ["$(SOTTY_RUST_LIB_DIR)/sotty"] + [f"$(SRCROOT)/../crates/sotty-appcore/shell-integration/{z}" for z in SCRIPTS]
    outputs = ["$(TARGET_BUILD_DIR)/$(EXECUTABLE_FOLDER_PATH)/sotty-cli"] + [f"$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/shell-integration/{z}" for z in SCRIPTS]
    w(f"\t\t{oid('phase:script:app')} /* Copy Command Line Tool and Shell Integration */ = {{")
    w("\t\t\tisa = PBXShellScriptBuildPhase;")
    w("\t\t\tbuildActionMask = 2147483647;")
    w("\t\t\tfiles = (")
    w("\t\t\t);")
    w("\t\t\tinputFileListPaths = (")
    w("\t\t\t);")
    w("\t\t\tinputPaths = (")
    for i in inputs:
        w(f"\t\t\t\t{quote(i)},")
    w("\t\t\t);")
    w('\t\t\tname = "Copy Command Line Tool and Shell Integration";')
    w("\t\t\toutputFileListPaths = (")
    w("\t\t\t);")
    w("\t\t\toutputPaths = (")
    for o in outputs:
        w(f"\t\t\t\t{quote(o)},")
    w("\t\t\t);")
    w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
    w("\t\t\tshellPath = /bin/sh;")
    w(f"\t\t\tshellScript = {quote(SCRIPT)};")
    w("\t\t};")
    w("/* End PBXShellScriptBuildPhase section */")
    w("")
    w("/* Begin PBXSourcesBuildPhase section */")
    for name, srcs in [("app", ["main.swift"]), ("shell", SHELL_SRC), ("tests", TEST_SRC)]:
        w(f"\t\t{oid('phase:src:'+name)} /* Sources */ = {{")
        w("\t\t\tisa = PBXSourcesBuildPhase;")
        w("\t\t\tbuildActionMask = 2147483647;")
        w("\t\t\tfiles = (")
        for f in srcs:
            w(f"\t\t\t\t{oid('bf:'+f)} /* {f} in Sources */,")
        w("\t\t\t);")
        w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
        w("\t\t};")
    w("/* End PBXSourcesBuildPhase section */")
    w("")
    w("/* Begin PBXTargetDependency section */")
    for dep, tgt, proxy in [("app", "SottyShell", "proxy-app"), ("tests", "SottyShell", "proxy-tests"), ("tests-app", "Sotty", "proxy-tests-app")]:
        w(f"\t\t{oid('dep:'+dep)} /* PBXTargetDependency */ = {{")
        w("\t\t\tisa = PBXTargetDependency;")
        w(f"\t\t\ttarget = {oid('target:'+tgt)} /* {tgt} */;")
        w(f"\t\t\ttargetProxy = {oid(proxy)} /* PBXContainerItemProxy */;")
        w("\t\t};")
    w("/* End PBXTargetDependency section */")
    w("")
    w("/* Begin XCBuildConfiguration section */")
    for cfg in ["Debug", "Release"]:
        for key, base in [("project", cfg + ".xcconfig"), ("Sotty", "App.xcconfig"), ("SottyShell", "SottyShell.xcconfig"), ("SottyShellTests", "SottyShellTests.xcconfig")]:
            w(f"\t\t{oid('bc:'+key+':'+cfg)} /* {cfg} */ = {{")
            w("\t\t\tisa = XCBuildConfiguration;")
            w(f"\t\t\tbaseConfigurationReference = {oid('fr:'+base)} /* {base} */;")
            w("\t\t\tbuildSettings = {")
            w("\t\t\t};")
            w(f"\t\t\tname = {cfg};")
            w("\t\t};")
    w("/* End XCBuildConfiguration section */")
    w("")
    w("/* Begin XCConfigurationList section */")
    for key, label in [("project", 'PBXProject "Sotty"'), ("Sotty", 'PBXNativeTarget "Sotty"'), ("SottyShell", 'PBXNativeTarget "SottyShell"'), ("SottyShellTests", 'PBXNativeTarget "SottyShellTests"')]:
        w(f"\t\t{oid('cfglist:'+key)} /* Build configuration list for {label} */ = {{")
        w("\t\t\tisa = XCConfigurationList;")
        w("\t\t\tbuildConfigurations = (")
        for cfg in ["Debug", "Release"]:
            w(f"\t\t\t\t{oid('bc:'+key+':'+cfg)} /* {cfg} */,")
        w("\t\t\t);")
        w("\t\t\tdefaultConfigurationIsVisible = 0;")
        w("\t\t\tdefaultConfigurationName = Release;")
        w("\t\t};")
    w("/* End XCConfigurationList section */")
    w("\t};")
    w(f"\trootObject = {oid('project')} /* Project object */;")
    w("}")
    return "\n".join(out) + "\n"


def main(args):
    if args not in ([], ["--check"]):
        print("usage: scripts/gen-xcodeproj.py [--check]", file=sys.stderr)
        return 2
    text = generate()
    if args == ["--check"]:
        if PBXPROJ.read_text() != text:
            print(f"{PBXPROJ.relative_to(ROOT)} is out of date; run scripts/gen-xcodeproj.py and commit it", file=sys.stderr)
            return 1
        return 0
    PBXPROJ.write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
