//! 差异清单 divergences.toml 的格式检查：文件能解析，每条字段齐全、取值合法，id 不重复。
//! 别的测试只在注释里引用这个文件，它坏了不会有测试失败（复查发现过一次：字符串里的 ASCII
//! 双引号让后半个文件解析不了）。

use std::collections::BTreeSet;

const FIELDS: &[&str] = &[
    "id",
    "sequence",
    "ghostty",
    "alacritty",
    "sotty",
    "reason",
    "status",
    "found_by",
];

#[test]
fn divergences_toml_is_well_formed() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/divergences.toml");
    let text = std::fs::read_to_string(path).expect("读 divergences.toml");
    let doc: toml::Table =
        toml::from_str(&text).unwrap_or_else(|e| panic!("divergences.toml 不是合法的 TOML：{e}"));
    assert_eq!(
        doc.keys().collect::<Vec<_>>(),
        ["divergence"],
        "顶层只有 [[divergence]]"
    );
    let entries = doc["divergence"]
        .as_array()
        .expect("[[divergence]] 是表的数组");
    assert!(!entries.is_empty());
    let mut ids = BTreeSet::new();
    for (i, e) in entries.iter().enumerate() {
        let e = e.as_table().expect("每条是一个表");
        let mut keys: Vec<&str> = e.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut want = FIELDS.to_vec();
        want.sort_unstable();
        assert_eq!(keys, want, "第 {i} 条的字段");
        let field = |k: &str| {
            e[k].as_str()
                .unwrap_or_else(|| panic!("第 {i} 条的 {k} 不是字符串"))
        };
        let id = field("id");
        assert!(
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "id {id:?} 只能用小写字母、数字和连字符"
        );
        assert!(ids.insert(id), "id {id} 重复");
        for k in [
            "sequence", "ghostty", "sotty", "reason", "status", "found_by",
        ] {
            assert!(!field(k).is_empty(), "{id} 的 {k} 是空的");
        }
        assert!(
            ["ghostty", "alacritty", "own"].contains(&field("sotty")),
            "{id} 的 sotty 只能是 ghostty、alacritty 或 own"
        );
        assert!(
            ["decided", "open"].contains(&field("status")),
            "{id} 的 status 只能是 decided 或 open"
        );
    }
}
