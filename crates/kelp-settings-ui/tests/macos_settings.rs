//! 在进程内建设置窗口（不显示），交给它 kelp-appcore 生成的整窗状态，确认 Swift 解码出来的一致；
//! 每页都排一次版；调控件背后的方法，检查事件经回调回到 Rust；搜索和跳到搜索结果。
//!
//! 约束（和 kelp-platform 的 AppKit 测试相同）：拿到 NSApplication 后立刻把 activationPolicy
//! 设成 Prohibited；绝不显示窗口，并断言所有窗口始终不可见。不往系统里发事件。AppKit 要在主线程上用，所以自己写 main（harness = false）。
//!
//! 顺便打印第一次建窗口的耗时和内存增量（`--nocapture` 时可见），给选型文档用。

// 测试用的入口只在非 release 构建里有（build.rs 设 `kelp_settings_test_hooks`）。
#[cfg(all(target_os = "macos", kelp_settings_test_hooks))]
fn main() {
    macos::run();
}

#[cfg(not(all(target_os = "macos", kelp_settings_test_hooks)))]
fn main() {}

#[cfg(all(target_os = "macos", kelp_settings_test_hooks))]
mod macos {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;
    use std::time::Instant;

    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use serde_json::Value;

    /// 进程现在占的物理内存（phys_footprint，和活动监视器的"内存"一致）。
    fn footprint() -> u64 {
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        // SAFETY: 缓冲区是 V4 的结构体，proc_pid_rusage 只写它。
        let rc = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as i32,
                libc::RUSAGE_INFO_V4,
                (&raw mut info).cast(),
            )
        };
        assert_eq!(rc, 0);
        info.ri_phys_footprint
    }

    /// 进程里有没有这个 Objective-C 类。kelp-platform 判断能不能用玻璃也是这样查的。
    fn has_class(name: &str) -> bool {
        let name = std::ffi::CString::new(name).unwrap();
        objc2::runtime::AnyClass::get(&name).is_some()
    }

    /// 按 Pages.swift 的 `isDisabled` 的规则，这份状态里该灰掉的行（`页/节/项`）。
    fn disabled_rows(view: &Value) -> Vec<String> {
        let mut rows = Vec::new();
        for page in view["pages"].as_array().unwrap() {
            for section in page["sections"].as_array().unwrap() {
                for item in section["items"].as_array().unwrap() {
                    let off = (!view["problem"].is_null() && !item["key"].is_null())
                        || item["disabled"] == true
                        || item["requires_class"]
                            .as_str()
                            .is_some_and(|name| !has_class(name));
                    if off {
                        rows.push(format!(
                            "{}/{}/{}",
                            page["id"].as_str().unwrap(),
                            section["title"].as_str().unwrap(),
                            item["title"].as_str().unwrap()
                        ));
                    }
                }
            }
        }
        rows
    }

    /// kelp-appcore 的 `settings::fixture` 生成的整窗状态：全是默认值；侧栏、文件里不能用的值、
    /// 用户的主题、被拒绝的修改；语法错误；没有配置路径。
    const VIEWS: &str = include_str!("fixtures/settings-views.json");
    /// `settings::import::fixture` 生成的 Import 页状态：导入前、导入后、配置有语法错误、没找到
    /// 来源、没有配置目录。
    const IMPORTS: &str = include_str!("fixtures/import-views.json");

    /// 去掉值为 null 的字段（Swift 编码时省略空的可选字段，Rust 写的是 null），数都换成 f64
    /// （Rust 写 13.0，Swift 写 13）。
    fn normalized(value: Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| (k, normalized(v)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.into_iter().map(normalized).collect()),
            Value::Number(n) => serde_json::json!(n.as_f64().unwrap()),
            other => other,
        }
    }

    /// 把出现过的字段（`a.b`，数组不算一层）分成两份：所有的，和至少有一次值不是 null 的。
    fn fields(value: &Value, path: &str, all: &mut BTreeSet<String>, set: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    let path = format!("{path}.{k}");
                    all.insert(path.clone());
                    if !v.is_null() {
                        set.insert(path.clone());
                    }
                    fields(v, &path, all, set);
                }
            }
            Value::Array(items) => items.iter().for_each(|v| fields(v, path, all, set)),
            _ => {}
        }
    }

    /// 比较前去掉了 null，一直是 null 的字段改了名也比不出来：每个字段都要至少有一次值。
    fn assert_every_field_is_set(views: &Value, skip: &str) {
        let (mut all, mut set) = (BTreeSet::new(), BTreeSet::new());
        fields(views, "", &mut all, &mut set);
        let never: Vec<_> = all
            .difference(&set)
            .filter(|f| !f.starts_with(skip))
            .collect();
        assert!(never.is_empty(), "always null in the fixture: {never:?}");
    }

    /// 整窗状态换上一份 Import 页的状态。
    fn with_import(view: &Value, import: &Value) -> Value {
        let mut view = view.clone();
        view["import"] = import.clone();
        view
    }

    /// Swift 解码出来的状态，和交给它的 JSON 逐项相同。
    fn assert_swift_sees(view: &Value) {
        let state: Value = serde_json::from_str(&kelp_settings_ui::state_for_test()).unwrap();
        assert_eq!(normalized(state), normalized(view.clone()));
    }

    fn ui() -> Value {
        serde_json::from_str(&kelp_settings_ui::ui_for_test()).unwrap()
    }

    /// 每一页都排一次版。
    fn lay_out_every_page() {
        for page in ["general", "appearance", "controls", "import"] {
            assert!(kelp_settings_ui::perform_for_test("page", page).is_some());
            assert_eq!(ui()["page"], page);
        }
        kelp_settings_ui::perform_for_test("page", "general");
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let all_hidden = || app.windows().iter().all(|w| !w.isVisible());
        let views: Value = serde_json::from_str(VIEWS).unwrap();
        let imports: Value = serde_json::from_str(IMPORTS).unwrap();
        // Import 页的字段由它自己的 fixture 覆盖。
        assert_every_field_is_set(&views, ".import");
        assert_every_field_is_set(&imports, "");
        let views = views.as_array().unwrap();
        let imports = imports.as_array().unwrap();
        let before = with_import(&views[0], &imports[0]);
        let after = with_import(&views[0], &imports[1]);

        // 窗口还没建。
        assert!(kelp_settings_ui::perform_for_test("", "").is_none());
        let events = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = events.clone();
        let before_mb = footprint();
        let start = Instant::now();
        assert!(kelp_settings_ui::prepare_hidden(
            &before.to_string(),
            move |json| sink.borrow_mut().push(json.to_owned()),
        ));
        let built = start.elapsed();
        let (width, height) = kelp_settings_ui::perform_for_test("", "").expect("window was built");
        let laid_out = start.elapsed();
        let after_mb = footprint();
        eprintln!(
            "first window: built {built:?}, laid out {laid_out:?}, footprint +{:.1} MB, content {width}x{height}",
            (after_mb.saturating_sub(before_mb)) as f64 / 1e6
        );
        assert!(all_hidden(), "a window became visible");
        assert!(width >= 700.0 && height >= 480.0, "{width}x{height}");
        assert_swift_sees(&before);
        assert_eq!(ui()["page"], "general");
        // 全是默认值：背景不透明，模糊不起作用。
        assert!(
            ui()["disabled"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("appearance/Window/Blur Background")),
            "{}",
            ui()["disabled"]
        );
        let start = Instant::now();
        lay_out_every_page();
        eprintln!("every page laid out: {:?}", start.elapsed());

        // 每个控件背后的方法发出的事件。
        for (action, arg) in [
            ("select", "1"),
            ("choose_file", "/tmp/Some Preset.itermcolors"),
            ("import", ""),
            ("open_settings_file", ""),
            ("refresh", ""),
            ("set", r#"{"key":"font.size","value":14}"#),
            ("set", r#"{"key":"cursor.blink","value":false}"#),
            (
                "set",
                r#"{"key":"theme","value":{"light":"Kelp Light","dark":"Kelp Dark"}}"#,
            ),
            ("set", r#"{"key":"font.fallback","value":["Menlo"]}"#),
        ] {
            assert!(kelp_settings_ui::perform_for_test(action, arg).is_some());
        }
        assert_eq!(
            *events.borrow(),
            [
                r#"{"action":"select","index":1}"#,
                r#"{"action":"choose_file","path":"\/tmp\/Some Preset.itermcolors"}"#,
                r#"{"action":"import"}"#,
                r#"{"action":"open_settings_file"}"#,
                r#"{"action":"refresh"}"#,
                r#"{"action":"set","key":"font.size","value":14}"#,
                r#"{"action":"set","key":"cursor.blink","value":false}"#,
                r#"{"action":"set","key":"theme","value":{"dark":"Kelp Dark","light":"Kelp Light"}}"#,
                r#"{"action":"set","key":"font.fallback","value":["Menlo"]}"#,
            ]
        );
        events.borrow_mut().clear();

        // 搜索：设置项的名字、快捷键、页名都搜得到；点结果换页并高亮那一行。
        kelp_settings_ui::perform_for_test("search", "size");
        let results = ui()["results"].clone();
        assert_eq!(results[0], "appearance/Font/Size");
        assert!(
            results
                .as_array()
                .unwrap()
                .contains(&"controls/View/Increase Font Size".into()),
            "{results}"
        );
        kelp_settings_ui::perform_for_test("search", "⌘C");
        assert_eq!(ui()["results"], serde_json::json!(["controls/Edit/Copy"]));
        kelp_settings_ui::perform_for_test("search", "copy on");
        assert_eq!(
            ui()["results"],
            serde_json::json!(["controls/Selection/Copy on Select"])
        );
        kelp_settings_ui::perform_for_test("search", "IMPORT");
        assert_eq!(ui()["results"].as_array().unwrap()[0], "import");
        kelp_settings_ui::perform_for_test("search", "no such setting");
        assert_eq!(ui()["results"], serde_json::json!([]));
        kelp_settings_ui::perform_for_test("search", "contrast");
        assert!(
            kelp_settings_ui::perform_for_test("jump", "appearance/Text/Minimum Contrast")
                .is_some()
        );
        assert_eq!(ui()["page"], "appearance");
        assert_eq!(ui()["highlight"], "appearance/Text/Minimum Contrast");
        kelp_settings_ui::perform_for_test("search", "");
        assert!(
            events.borrow().is_empty(),
            "search sent {:?}",
            events.borrow()
        );

        // Rust 处理完以后换成新的状态：导入后有状态行，Import 灰掉。
        kelp_settings_ui::update(&after.to_string());
        assert_swift_sees(&after);
        assert!(kelp_settings_ui::perform_for_test("page", "import").is_some());

        // 在回调里同步更新（kelp-app 就是这么做的）：不能死锁，也不能重复借用。
        let sink = events.clone();
        let after_json = after.to_string();
        assert!(kelp_settings_ui::prepare_hidden(
            &before.to_string(),
            move |json| {
                sink.borrow_mut().push(json.to_owned());
                kelp_settings_ui::update(&after_json);
            }
        ));
        assert_swift_sees(&before);
        assert!(kelp_settings_ui::perform_for_test("import", "").is_some());
        assert_swift_sees(&after);

        // 再开一次：用已有的窗口，处理函数换成新的，状态也用新的。
        let second = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = second.clone();
        let start = Instant::now();
        assert!(kelp_settings_ui::prepare_hidden(
            &before.to_string(),
            move |json| { sink.borrow_mut().push(json.to_owned()) }
        ));
        assert_swift_sees(&before);
        assert!(kelp_settings_ui::perform_for_test("open_settings_file", "").is_some());
        eprintln!("second open and click: {:?}", start.elapsed());
        assert_eq!(*second.borrow(), [r#"{"action":"open_settings_file"}"#]);
        assert_eq!(events.borrow().len(), 1);

        // 其余几份状态，每一页都排一次。
        for (i, view) in views.iter().enumerate() {
            for (j, import) in imports.iter().enumerate() {
                let view = with_import(view, import);
                kelp_settings_ui::update(&view.to_string());
                assert_swift_sees(&view);
                assert_eq!(
                    ui()["disabled"],
                    serde_json::json!(disabled_rows(&view)),
                    "view {i} import {j}"
                );
            }
            lay_out_every_page();
        }

        // 按类名灰掉的两支：有这个类时可点，没有时灰掉。不依赖这台机器有没有 NSGlassEffectView。
        for (class, off) in [("NSObject", false), ("KelpNoSuchClass", true)] {
            let mut view = with_import(&views[0], &imports[0]);
            let glass = view["pages"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .flat_map(|p| p["sections"].as_array_mut().unwrap())
                .flat_map(|s| s["items"].as_array_mut().unwrap())
                .find(|i| i["key"] == "window.sidebar_glass")
                .unwrap();
            glass["requires_class"] = class.into();
            glass["disabled"] = Value::Null;
            kelp_settings_ui::update(&view.to_string());
            let rows = disabled_rows(&view);
            let row = "appearance/Window/Liquid Glass Sidebar".to_owned();
            assert_eq!(rows.contains(&row), off, "{class}: {rows:?}");
            assert_eq!(ui()["disabled"], serde_json::json!(rows), "{class}");
        }

        // 认不出的 JSON 不崩，当成空窗口（原因写进系统日志）。
        kelp_settings_ui::update("not json");
        let labels =
            "title intro choose_file no_source read_from files reveal open_settings_file import";
        let empty: Value = labels
            .split(' ')
            .map(|k| (k.to_owned(), Value::from("")))
            .collect::<serde_json::Map<_, _>>()
            .into();
        assert_eq!(
            serde_json::from_str::<Value>(&kelp_settings_ui::state_for_test()).unwrap(),
            serde_json::json!({
                "import": { "can_import": false, "labels": empty, "sources": [] },
                "pages": [],
            })
        );
        lay_out_every_page();
        assert!(all_hidden(), "a window became visible");
        eprintln!("macos_settings: ok");
    }
}
