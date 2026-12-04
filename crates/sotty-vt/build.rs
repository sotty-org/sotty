//! 副本的版本（`REPLICA_VERSION`）：这个 crate 和 sotty-core 的源码、workspace 的 Cargo.lock 的哈希。手机上的
//! 副本和 Mac 用同一套解析，才能逐字节重放出同样的状态；两边只要有一处源码或依赖不同，版本就不同，手机
//! 不订阅副本流。不靠人记得改版本号。

use std::path::{Path, PathBuf};

fn unreadable<T>(path: &Path, e: std::io::Error) -> T {
    panic!("cannot read {}: {e}", path.display())
}

/// 目录里的 .rs 文件：只有它们编进解析。Finder 的 .DS_Store、编辑器的临时文件不算，不然两边哈希对不上。
fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| unreadable(dir, e)) {
        let path = entry.unwrap_or_else(|e| unreadable(dir, e)).path();
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn main() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = here.join("../..").canonicalize().unwrap();
    let roots = [
        "crates/sotty-vt/src",
        "crates/sotty-vt/Cargo.toml",
        "crates/sotty-core/src",
        "crates/sotty-core/Cargo.toml",
        "Cargo.lock",
    ]
    .map(|r| workspace.join(r));
    let mut paths = Vec::new();
    for root in &roots {
        println!("cargo:rerun-if-changed={}", root.display());
        if root.is_dir() {
            files(root, &mut paths);
        } else {
            paths.push(root.clone());
        }
    }
    // 按相对 workspace 的路径排序，换了检出位置也一样。
    let mut named: Vec<_> = paths
        .iter()
        .map(|p| {
            (
                p.strip_prefix(&workspace)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                p,
            )
        })
        .collect();
    named.sort();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, path) in named {
        let data = std::fs::read(path).unwrap_or_else(|e| unreadable(path, e));
        for b in name.bytes().chain([0]).chain(data) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    println!("cargo:rustc-env=SOTTY_REPLICA_VERSION={hash:016x}");
}
