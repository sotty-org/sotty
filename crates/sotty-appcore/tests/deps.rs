//! sotty-appcore 和 sotty-ffi 的依赖图里不能有 winit 和 objc2-app-kit（`docs/design/macos-shell.md`
//! §2.2）：它们要能链进 Swift 外壳，那边由 AppKit 自己管窗口和事件循环。
//!
//! 读 `cargo metadata` 的解析结果，从这两个 crate 出发，沿普通依赖和构建依赖走（dev 依赖不链进
//! 产物，不算），所有平台都算。所有 feature 都打开（`--all-features`），可选依赖也算进去，只会多报、
//! 不会漏报。`--locked`：manifest 和 Cargo.lock 对不上时直接失败，不去改写 Cargo.lock。

use std::collections::{HashMap, VecDeque};
use std::process::Command;

use serde_json::Value;

const FORBIDDEN: &[&str] = &["winit", "objc2-app-kit"];

/// 要检查的 crate。sotty-ffi 第 1 阶段才建，建了以后自动检查。
const CHECKED: &[&str] = &["sotty-appcore", "sotty-ffi"];

struct Graph {
    names: HashMap<String, String>,
    /// 包 id → 普通依赖和构建依赖的包 id。
    edges: HashMap<String, Vec<String>>,
}

impl Graph {
    fn load() -> Graph {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");
        let out = Command::new(cargo)
            .args([
                "metadata",
                "--format-version",
                "1",
                "--all-features",
                "--locked",
                "--manifest-path",
                manifest,
            ])
            .output()
            .expect("run cargo metadata");
        assert!(
            out.status.success(),
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Graph::parse(&serde_json::from_slice(&out.stdout).expect("metadata is JSON"))
    }

    fn parse(meta: &Value) -> Graph {
        let names = meta["packages"]
            .as_array()
            .expect("packages")
            .iter()
            .map(|p| (str_of(&p["id"]), str_of(&p["name"])))
            .collect();
        let edges = meta["resolve"]["nodes"]
            .as_array()
            .expect("resolve.nodes")
            .iter()
            .map(|node| {
                let deps = node["deps"]
                    .as_array()
                    .expect("deps")
                    .iter()
                    .filter(|dep| {
                        dep["dep_kinds"]
                            .as_array()
                            .expect("dep_kinds")
                            .iter()
                            .any(|k| k["kind"].as_str() != Some("dev"))
                    })
                    .map(|dep| str_of(&dep["pkg"]))
                    .collect();
                (str_of(&node["id"]), deps)
            })
            .collect();
        Graph { names, edges }
    }

    fn id_of(&self, name: &str) -> Option<&str> {
        self.names
            .iter()
            .find(|(_, n)| n.as_str() == name)
            .map(|(id, _)| id.as_str())
    }

    /// 从 `root` 能走到的禁用包，每个给出一条最短的依赖链（包名）。
    fn forbidden_from(&self, root: &str) -> Vec<Vec<String>> {
        let mut parent: HashMap<&str, &str> = HashMap::new();
        let mut queue = VecDeque::from([root]);
        let mut found = Vec::new();
        while let Some(id) = queue.pop_front() {
            if FORBIDDEN.contains(&self.names[id].as_str()) {
                let mut chain = vec![self.names[id].clone()];
                let mut at = id;
                while let Some(&p) = parent.get(at) {
                    chain.push(self.names[p].clone());
                    at = p;
                }
                chain.reverse();
                found.push(chain);
                continue;
            }
            for dep in self.edges.get(id).into_iter().flatten() {
                if dep != root && !parent.contains_key(dep.as_str()) {
                    parent.insert(dep, id);
                    queue.push_back(dep);
                }
            }
        }
        found
    }
}

fn str_of(v: &Value) -> String {
    v.as_str().expect("a string").to_owned()
}

#[test]
fn appcore_and_ffi_do_not_depend_on_winit_or_appkit() {
    let graph = Graph::load();
    assert!(
        graph.id_of("sotty-appcore").is_some(),
        "sotty-appcore is not in the workspace"
    );
    for name in CHECKED {
        let Some(id) = graph.id_of(name) else {
            continue;
        };
        let found = graph.forbidden_from(id);
        assert!(
            found.is_empty(),
            "{name} must not depend on {FORBIDDEN:?}:\n{}",
            found
                .iter()
                .map(|chain| chain.join(" -> "))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}

/// 检查本身要能抓到。工作区里已经没有正常依赖 winit 的 crate（winit 前端 sotty-app 已删），
/// 用一份手写的 metadata：间接的普通依赖、构建依赖都要报出来，dev 依赖不报。
#[test]
fn the_check_finds_normal_and_build_dependencies() {
    let graph = Graph::parse(&serde_json::json!({
        "packages": [
            {"id": "app", "name": "app"},
            {"id": "mid", "name": "mid"},
            {"id": "winit", "name": "winit"},
            {"id": "appkit", "name": "objc2-app-kit"},
        ],
        "resolve": {"nodes": [
            {"id": "app", "deps": [
                {"pkg": "mid", "dep_kinds": [{"kind": null}]},
                {"pkg": "appkit", "dep_kinds": [{"kind": "build"}]},
            ]},
            {"id": "mid", "deps": [
                {"pkg": "winit", "dep_kinds": [{"kind": null}]},
            ]},
            {"id": "winit", "deps": []},
            {"id": "appkit", "deps": []},
        ]},
    }));
    let mut found = graph.forbidden_from("app");
    found.sort();
    assert_eq!(
        found,
        [vec!["app", "mid", "winit"], vec!["app", "objc2-app-kit"]]
    );
    let only_dev = Graph::parse(&serde_json::json!({
        "packages": [{"id": "app", "name": "app"}, {"id": "winit", "name": "winit"}],
        "resolve": {"nodes": [
            {"id": "app", "deps": [{"pkg": "winit", "dep_kinds": [{"kind": "dev"}]}]},
            {"id": "winit", "deps": []},
        ]},
    }));
    assert!(only_dev.forbidden_from("app").is_empty());
}

/// dev 依赖不算：sotty-render 的测试用 winit 和 objc2-app-kit 开窗口、建 NSView，产物里没有它们。
#[test]
fn dev_dependencies_do_not_count() {
    let graph = Graph::load();
    let found = graph.forbidden_from(graph.id_of("sotty-render").expect("sotty-render"));
    assert!(found.is_empty(), "{found:?}");
}
