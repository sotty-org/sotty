//! 在进程内建设置窗口（不显示），交给它 kelp-appcore 生成的整页状态，确认 Swift 解码出来的一致；
//! 调按钮背后的方法，检查事件经回调回到 Rust。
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

    /// kelp-appcore 的 `settings::import::fixture` 生成的整页状态：导入前、导入后、配置有语法错误、没找到
    /// 来源、没有配置目录。
    const VIEWS: &str = include_str!("fixtures/import-views.json");

    /// 去掉值为 null 的字段：Swift 编码时省略空的可选字段，Rust 写的是 null。
    fn without_nulls(value: Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| (k, without_nulls(v)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.into_iter().map(without_nulls).collect()),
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

    /// Swift 解码出来的状态，和交给它的 JSON 逐项相同。
    fn assert_swift_sees(view: &Value) {
        let state: Value = serde_json::from_str(&kelp_settings_ui::state_for_test()).unwrap();
        assert_eq!(state, without_nulls(view.clone()));
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let all_hidden = || app.windows().iter().all(|w| !w.isVisible());
        let views: Value = serde_json::from_str(VIEWS).unwrap();
        let (before, after) = (&views[0], &views[1]);
        // 比较前去掉了 null，一直是 null 的字段改了名也比不出来：每个字段都要至少有一次值。
        let (mut all, mut set) = (BTreeSet::new(), BTreeSet::new());
        fields(&views, "", &mut all, &mut set);
        let never: Vec<_> = all.difference(&set).collect();
        assert!(never.is_empty(), "always null in the fixture: {never:?}");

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
        assert!(width >= 560.0 && height >= 460.0, "{width}x{height}");
        assert_swift_sees(before);

        // 每个按钮背后的方法发出的事件。
        for (action, arg) in [
            ("select", "1"),
            ("choose_file", "/tmp/Some Preset.itermcolors"),
            ("import", ""),
            ("open_settings_file", ""),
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
            ]
        );

        // Rust 处理完以后换成新的状态：导入后有状态行，Import 灰掉。
        kelp_settings_ui::update(&after.to_string());
        assert_swift_sees(after);
        assert!(kelp_settings_ui::perform_for_test("", "").is_some());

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
        assert_swift_sees(before);
        assert!(kelp_settings_ui::perform_for_test("import", "").is_some());
        assert_swift_sees(after);

        // 再开一次：用已有的窗口，处理函数换成新的，状态也用新的。
        let second = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = second.clone();
        let start = Instant::now();
        assert!(kelp_settings_ui::prepare_hidden(
            &before.to_string(),
            move |json| { sink.borrow_mut().push(json.to_owned()) }
        ));
        assert_swift_sees(before);
        assert!(kelp_settings_ui::perform_for_test("open_settings_file", "").is_some());
        eprintln!("second open and click: {:?}", start.elapsed());
        assert_eq!(*second.borrow(), [r#"{"action":"open_settings_file"}"#]);
        assert_eq!(events.borrow().len(), 5);

        // 其余几份状态。
        for view in views.as_array().unwrap() {
            kelp_settings_ui::update(&view.to_string());
            assert_swift_sees(view);
        }

        // 认不出的 JSON 不崩，当成空页面。
        kelp_settings_ui::update("not json");
        assert_eq!(
            serde_json::from_str::<Value>(&kelp_settings_ui::state_for_test()).unwrap(),
            serde_json::json!({ "can_import": false, "sources": [] })
        );
        assert!(all_hidden(), "a window became visible");
        eprintln!("macos_settings: ok");
    }
}
